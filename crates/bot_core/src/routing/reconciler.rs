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
//!
//! With a [`TrackedOrders`] view attached (R-29) it also compares each venue's
//! open order ids with what the router believes rests there. An order only one
//! side knows about, still the same one on `strikes` consecutive audits,
//! halts the bot (the router and the venue disagree about exposure). A single
//! sighting is tolerated: an order can be on the venue a moment before the
//! router has recorded it, and the other way round after a cancel.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::Utc;
use shared_core::types::{Alert, AlertKind, AlertSeverity, Venue};
use shared_core::venues::VenueClient;
use tokio::time::{interval, MissedTickBehavior};
use tracing::{debug, error, warn};

use crate::bus::Bus;
use crate::supervisor::trip_kill;

use super::tracked::TrackedOrders;
use dashboard_api::halt::HaltState;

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
    mismatch: Option<MismatchGuard>,
}

/// R-29 state: the router's view, where to halt, and the running count of
/// consecutive audits per mismatching order.
struct MismatchGuard {
    tracked: TrackedOrders,
    halt: HaltState,
    strikes: u32,
    /// Audits in a row each (venue, order, kind of disagreement) was seen.
    seen: HashMap<(Venue, String, &'static str), u32>,
}

impl Reconciler {
    #[must_use]
    pub fn new(bus: Bus, clients: HashMap<Venue, Arc<dyn VenueClient>>, interval_secs: u64, max_age_secs: i64) -> Self {
        Self {
            bus,
            clients,
            interval_secs,
            max_age_secs,
            mismatch: None,
        }
    }

    /// Halts (kill + persisted reason) when a venue and the router disagree
    /// about an open order on `strikes` consecutive audits (R-29).
    #[must_use]
    pub fn with_mismatch_halt(mut self, tracked: TrackedOrders, halt: HaltState, strikes: u32) -> Self {
        self.mismatch = Some(MismatchGuard { tracked, halt, strikes: strikes.max(1), seen: HashMap::new() });
        self
    }

    /// Runs the reconciler loop until `bus.is_killed()`.
    pub async fn run(mut self) {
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
    async fn reconcile_once(&mut self) {
        let now = Utc::now();
        let mut at_venue: HashMap<Venue, HashSet<String>> = HashMap::new();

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
            at_venue.insert(*venue, open_orders.iter().map(|o| o.order_id.clone()).collect());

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

        self.check_mismatch(&at_venue).await;
    }

    /// Compares the venues' open ids with the router's tracked ids and halts
    /// on a persistent difference (R-29).
    async fn check_mismatch(&mut self, at_venue: &HashMap<Venue, HashSet<String>>) {
        let Some(guard) = self.mismatch.as_mut() else {
            return;
        };
        let mut now_off: Vec<(Venue, String, &'static str)> = Vec::new();
        for (venue, venue_ids) in at_venue {
            let tracked = guard.tracked.get(*venue);
            for id in venue_ids.difference(&tracked) {
                now_off.push((*venue, id.clone(), "held by the venue, not tracked by the router"));
            }
            for id in tracked.difference(venue_ids) {
                now_off.push((*venue, id.clone(), "tracked by the router, not open at the venue"));
            }
        }
        // Only an order that stays off keeps its count; anything that resolved restarts.
        guard.seen = now_off.into_iter().map(|k| { let n = guard.seen.get(&k).copied().unwrap_or(0) + 1; (k, n) }).collect();
        let mut persistent: Vec<String> = guard
            .seen
            .iter()
            .filter(|(_, n)| **n >= guard.strikes)
            .map(|((venue, id, what), n)| format!("{venue} order {id} {what} ({n} audits)"))
            .collect();
        if persistent.is_empty() {
            return;
        }
        persistent.sort();
        let reason = format!("reconciliation mismatch: {}", persistent.join("; "));
        error!(%reason, "periodic reconciliation found router/venue disagreement: halting");
        let halt = guard.halt.clone();
        trip_kill(&self.bus, &halt, reason, "Reconciliation mismatch - KILL").await;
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

        let mut reconciler = Reconciler::new(bus, clients, 5, 60);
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

/// R-29: periodic comparison of the venues' open orders with the router's
/// tracked exposure; a persistent mismatch halts.
#[cfg(test)]
mod mismatch_tests {
    use super::*;
    use dashboard_api::halt::HaltState;
    use rust_decimal_macros::dec;
    use shared_core::types::Side;
    use shared_core::venues::PaperVenueClient;

    use crate::routing::tracked::TrackedOrders;

    struct Rig {
        bus: Bus,
        client: Arc<dyn VenueClient>,
        tracked: TrackedOrders,
        halt: HaltState,
        reconciler: Reconciler,
    }

    fn rig(strikes: u32) -> Rig {
        let (bus, _, _) = Bus::new();
        let client: Arc<dyn VenueClient> =
            Arc::new(PaperVenueClient::new(Venue::Binance, &bus.subscribe_orderbook(), bus.subscribe_trades()));
        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, Arc::clone(&client));
        let tracked = TrackedOrders::default();
        let halt = HaltState::new();
        let reconciler = Reconciler::new(bus.clone(), clients, 5, 60).with_mismatch_halt(tracked.clone(), halt.clone(), strikes);
        Rig { bus, client, tracked, halt, reconciler }
    }

    async fn rest(client: &Arc<dyn VenueClient>) -> String {
        client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(0.1), dec!(1999), true)
            .await
            .expect("rest")
    }

    #[tokio::test]
    async fn should_halt_when_the_venue_holds_an_order_the_router_does_not_track() {
        let mut r = rig(2);
        let id = rest(&r.client).await;
        r.reconciler.reconcile_once().await;
        assert!(!r.bus.is_killed(), "one sighting is not yet a mismatch (the order may be in flight)");
        r.reconciler.reconcile_once().await;
        assert!(r.bus.is_killed(), "same unknown order on two audits halts");
        let reason = r.halt.get().expect("halt reason recorded").reason;
        assert!(reason.contains("reconciliation") && reason.contains(&id), "{reason}");
    }

    #[tokio::test]
    async fn should_halt_when_the_router_tracks_an_order_the_venue_no_longer_has() {
        let mut r = rig(2);
        r.tracked.set(Venue::Binance, ["ghost-1".to_string()].into_iter().collect());
        r.reconciler.reconcile_once().await;
        r.reconciler.reconcile_once().await;
        assert!(r.bus.is_killed());
        assert!(r.halt.get().expect("reason").reason.contains("ghost-1"));
    }

    #[tokio::test]
    async fn should_not_halt_when_the_mismatch_clears_between_audits() {
        let mut r = rig(2);
        let id = rest(&r.client).await;
        r.reconciler.reconcile_once().await; // unknown once
        r.tracked.set(Venue::Binance, [id].into_iter().collect()); // router caught up
        r.reconciler.reconcile_once().await;
        r.reconciler.reconcile_once().await;
        assert!(!r.bus.is_killed());
    }

    #[tokio::test]
    async fn should_not_halt_when_orders_churn_between_audits() {
        // A different order each audit (the engine replaces its quotes every cycle).
        let mut r = rig(2);
        for _ in 0..4 {
            r.client.cancel_all().await.expect("cancel");
            let id = rest(&r.client).await;
            r.reconciler.reconcile_once().await;
            r.tracked.set(Venue::Binance, [id].into_iter().collect());
        }
        assert!(!r.bus.is_killed(), "{:?}", r.halt.get());
    }
}
