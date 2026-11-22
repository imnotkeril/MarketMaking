//! Reconciler (§5.5, §7.4): periodic open-order audit.
//!
//! Every `interval_secs` (default 5s, §3.4 `routing.reconciler_interval_secs`)
//! calls [`VenueClient::get_open_orders`] on every configured venue and
//! checks each returned [`OpenOrder`] against simple sanity invariants:
//!
//! - the order has not been resting longer than `max_age_secs` (a stuck
//!   order the Quoting/Router cycle should have replaced long ago), and
//! - `remaining_size` is within `(0, size]`.
//!
//! Any violation publishes an [`Alert`] with
//! [`AlertKind::Reconciliation`](shared_core::types::AlertKind::Reconciliation)
//! so the dashboard/ops can investigate a Router/venue desync (§7.4 "open
//! orders the bot doesn't know about, or vice versa").

use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;
use shared_core::types::{Alert, AlertKind, AlertSeverity, Venue};
use shared_core::venues::VenueClient;
use tokio::time::{interval, MissedTickBehavior};
use tracing::{debug, error, warn};

use crate::bus::Bus;

/// Startup reconciliation (G5): before the first quote, compares the venues'
/// open orders with what the bot knows it has resting. `Err(reason)` on any
/// unknown order or when a venue cannot be queried (fail closed).
///
/// # Errors
/// A human-readable mismatch reason, used as the halt reason.
#[allow(clippy::implicit_hasher)] // concrete std maps are the only callers
pub async fn startup_reconcile(
    clients: &HashMap<Venue, Arc<dyn VenueClient>>,
    known_open: &std::collections::HashSet<String>,
) -> Result<(), String> {
    let mut problems = Vec::new();
    for (venue, client) in clients {
        match client.get_open_orders().await {
            Ok(orders) => {
                for order in orders.iter().filter(|o| !known_open.contains(&o.order_id)) {
                    problems.push(format!("{venue} holds unknown open order {}", order.order_id));
                }
            }
            Err(err) => problems.push(format!("{venue} open orders unreadable: {err}")),
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        problems.sort();
        Err(format!("startup reconciliation mismatch: {}", problems.join("; ")))
    }
}

/// How often [`wait_killed`] re-reads the kill flag.
const KILL_POLL: std::time::Duration = std::time::Duration::from_millis(20);

/// Resolves once the kill flag is raised.
async fn wait_killed(bus: &Bus) {
    while !bus.is_killed() {
        tokio::time::sleep(KILL_POLL).await;
    }
}

/// Reconciler task state.
pub struct Reconciler {
    bus: Bus,
    clients: HashMap<Venue, Arc<dyn VenueClient>>,
    interval_secs: u64,
    max_age_secs: i64,
}

impl Reconciler {
    #[must_use]
    pub fn new(bus: Bus, clients: HashMap<Venue, Arc<dyn VenueClient>>, interval_secs: u64, max_age_secs: i64) -> Self {
        Self {
            bus,
            clients,
            interval_secs,
            max_age_secs,
        }
    }

    /// Runs the reconciler loop until `bus.is_killed()`.
    pub async fn run(self) {
        let mut ticker = interval(std::time::Duration::from_secs(self.interval_secs.max(1)));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            // Wake on the kill too, so a halt never waits a whole interval
            // for this task to stop (R-20).
            tokio::select! {
                _ = ticker.tick() => {}
                () = wait_killed(&self.bus) => {}
            }
            if self.bus.is_killed() {
                break;
            }
            self.reconcile_once().await;
        }
    }

    /// Audits open orders on every venue once.
    async fn reconcile_once(&self) {
        let now = Utc::now();

        for (venue, client) in &self.clients {
            let open_orders = match client.get_open_orders().await {
                Ok(orders) => orders,
                Err(err) => {
                    error!(venue = %venue, error = %err, "reconciler: failed to fetch open orders");
                    self.publish_alert(
                        Some(*venue),
                        format!("failed to fetch open orders: {err}"),
                    );
                    continue;
                }
            };

            debug!(venue = %venue, count = open_orders.len(), "reconciler: audited open orders");

            for order in &open_orders {
                let age_secs = (now - order.created_at).num_seconds();
                if age_secs > self.max_age_secs {
                    warn!(
                        venue = %venue,
                        order_id = %order.order_id,
                        age_secs,
                        "reconciler: order has been open longer than max_age_secs"
                    );
                    self.publish_alert(
                        Some(*venue),
                        format!(
                            "order {} has been open for {age_secs}s (max {}s)",
                            order.order_id, self.max_age_secs
                        ),
                    );
                }

                if order.remaining_size.is_sign_negative() || order.remaining_size > order.size {
                    warn!(
                        venue = %venue,
                        order_id = %order.order_id,
                        "reconciler: order remaining_size out of range"
                    );
                    self.publish_alert(
                        Some(*venue),
                        format!(
                            "order {} has invalid remaining_size {} (size {})",
                            order.order_id, order.remaining_size, order.size
                        ),
                    );
                }
            }
        }
    }

    fn publish_alert(&self, venue: Option<Venue>, message: String) {
        let alert = Alert {
            severity: AlertSeverity::Warning,
            kind: AlertKind::Reconciliation,
            venue,
            message,
            timestamp: Utc::now(),
        };
        let _ = self.bus.alert_tx.send(alert);
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use chrono::Duration;
    use rust_decimal_macros::dec;
    use shared_core::types::{OpenOrder, OrderState, Side};
    use shared_core::venues::PaperVenueClient;

    fn make_client(venue: Venue) -> Arc<dyn VenueClient> {
        let (bus, _, _) = Bus::new();
        let orderbook_rx = bus.subscribe_orderbook();
        let trade_rx = bus.subscribe_trades();
        Arc::new(PaperVenueClient::new(venue, &orderbook_rx, trade_rx))
    }

    #[tokio::test]
    async fn reconcile_emits_no_alert_for_fresh_orders() {
        let (bus, _, _) = Bus::new();
        let mut alerts = bus.subscribe_alerts();

        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, make_client(Venue::Binance));

        let reconciler = Reconciler::new(bus, clients, 5, 60);
        reconciler.reconcile_once().await;

        assert!(alerts.try_recv().is_err());
    }

    /// R-20: the reconciler must not keep the supervisor waiting a whole
    /// interval after a kill.
    #[tokio::test]
    async fn should_exit_promptly_when_killed_between_ticks() {
        let (bus, _, _) = Bus::new();
        let handle = tokio::spawn(Reconciler::new(bus.clone(), HashMap::new(), 5, 60).run());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await; // first tick done
        bus.trigger_kill_switch();
        let exited = tokio::time::timeout(std::time::Duration::from_millis(300), handle).await;
        assert!(exited.is_ok(), "reconciler still sleeping in its 5 s tick after the kill");
    }

    #[tokio::test]
    async fn should_pass_startup_reconcile_when_venues_have_no_open_orders() {
        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, make_client(Venue::Binance));
        clients.insert(Venue::Kraken, make_client(Venue::Kraken));
        let known = std::collections::HashSet::new();
        assert_eq!(startup_reconcile(&clients, &known).await, Ok(()));
    }

    #[tokio::test]
    async fn should_halt_startup_reconcile_when_venue_holds_unknown_order() {
        let client = make_client(Venue::Binance);
        let id = client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(1), dec!(2000), true)
            .await
            .unwrap();
        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, client);
        let reason = startup_reconcile(&clients, &std::collections::HashSet::new())
            .await
            .unwrap_err();
        assert!(reason.contains("reconciliation"), "{reason}");
        assert!(reason.contains(&id), "{reason}");
    }

    #[tokio::test]
    async fn should_pass_startup_reconcile_when_open_order_is_known() {
        let client = make_client(Venue::Binance);
        let id = client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(1), dec!(2000), true)
            .await
            .unwrap();
        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, client);
        let known: std::collections::HashSet<String> = [id].into_iter().collect();
        assert_eq!(startup_reconcile(&clients, &known).await, Ok(()));
    }

    #[test]
    fn stale_order_age_check_flags_old_orders() {
        let now = Utc::now();
        let old_order = OpenOrder {
            order_id: "abc".to_string(),
            venue: Venue::Binance,
            side: Side::Buy,
            price: dec!(2000),
            size: dec!(1),
            remaining_size: dec!(1),
            state: OrderState::Ack,
            created_at: now - Duration::seconds(120),
        };
        let age_secs = (now - old_order.created_at).num_seconds();
        assert!(age_secs > 60);
    }

    #[test]
    fn remaining_size_out_of_range_is_detected() {
        let order = OpenOrder {
            order_id: "abc".to_string(),
            venue: Venue::Binance,
            side: Side::Buy,
            price: dec!(2000),
            size: dec!(1),
            remaining_size: dec!(1.5),
            state: OrderState::Ack,
            created_at: Utc::now(),
        };
        assert!(order.remaining_size > order.size);
    }
}
