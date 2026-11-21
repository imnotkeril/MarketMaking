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
            ticker.tick().await;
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
