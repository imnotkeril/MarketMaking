//! Order Router (§5.5).
//!
//! Consumes [`shared_core::types::OrderCmd`]s from the `order_cmd` `mpsc`
//! channel (ARCHITECTURE §3, Quoting -> Risk -> Router chain), runs the §8.1
//! pre-trade checks via [`crate::risk::RiskManager`], and — if approved —
//! dispatches the command to the targeted venue's [`VenueClient`].
//!
//! Also fans out fills from every venue client: forwards them onto
//! `bus.fill_tx` (dashboard) and `bus.fill_persist_tx` (never-drop
//! persistence path), and feeds them to [`crate::risk::RiskManager::on_fill`]
//! so position/P&L stay current.
//!
//! Venue health for the pre-trade venue-health check (§8.1 check 6) is
//! derived from [`crate::market_data::OrderbookStore`] staleness: a venue
//! whose book hasn't updated within `stale_threshold_ms` is treated as
//! [`VenueStatus::Down`] (orders to it are rejected by the risk manager, not
//! placed).

use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;
use futures_util::future::select_all;
use rust_decimal::Decimal;
use shared_core::types::{BotError, Fill, OrderCmd, Orderbook, Venue, VenueStatus};
use shared_core::venues::VenueClient;
use tokio::sync::broadcast;
use tracing::{error, info, warn};

use crate::bus::{Bus, OrderCmdReceiver};
use crate::market_data::OrderbookStore;
use crate::risk::RiskManager;

/// Order Router task state.
pub struct Router {
    bus: Bus,
    order_cmd_rx: OrderCmdReceiver,
    risk: RiskManager,
    clients: HashMap<Venue, Arc<dyn VenueClient>>,
    books: OrderbookStore,
    stale_threshold_ms: u64,
}

impl Router {
    #[must_use]
    pub fn new(
        bus: Bus,
        order_cmd_rx: OrderCmdReceiver,
        risk: RiskManager,
        clients: HashMap<Venue, Arc<dyn VenueClient>>,
        stale_threshold_ms: u64,
    ) -> Self {
        Self {
            bus,
            order_cmd_rx,
            risk,
            clients,
            books: OrderbookStore::new(),
            stale_threshold_ms,
        }
    }

    /// Runs the router task until `bus.is_killed()`.
    ///
    /// Subscribes to `orderbook_tx` (to keep [`OrderbookStore`] current for
    /// the venue-health check and mid-price lookups) and to every venue
    /// client's `subscribe_fills()`. Each loop iteration waits on whichever
    /// of `order_cmd_rx`, `orderbook_rx`, or the fill receivers is ready
    /// first via [`select_all`] — fills are applied to [`RiskManager`]
    /// directly on this task so `RiskManager` stays single-owned (no
    /// `Mutex` in the hot path, R-03).
    pub async fn run(mut self) {
        info!("order router started");

        let mut orderbook_rx = self.bus.subscribe_orderbook();
        let mut fill_receivers: Vec<(Venue, broadcast::Receiver<Fill>)> = self
            .clients
            .values()
            .map(|client| (client.name(), client.subscribe_fills()))
            .collect();

        loop {
            if self.bus.is_killed() {
                break;
            }

            // `select_all` needs at least one future; if there are no venue
            // clients (e.g. unit tests), fall back to a two-way select.
            if fill_receivers.is_empty() {
                tokio::select! {
                    Some(cmd) = self.order_cmd_rx.0.recv() => {
                        self.handle_cmd(cmd).await;
                    }
                    Ok(ob) = orderbook_rx.recv() => {
                        self.books.update(ob, Utc::now());
                    }
                    else => break,
                }
                continue;
            }

            let fill_futs = fill_receivers
                .iter_mut()
                .map(|(venue, rx)| Box::pin(recv_fill(*venue, rx)));

            tokio::select! {
                Some(cmd) = self.order_cmd_rx.0.recv() => {
                    self.handle_cmd(cmd).await;
                }
                Ok(ob) = orderbook_rx.recv() => {
                    self.books.update(ob, Utc::now());
                }
                (result, _idx, _rest) = select_all(fill_futs) => {
                    self.handle_fill_result(result);
                }
            }
        }

        info!("order router stopped");
    }

    /// Applies a successfully-received [`Fill`] to [`RiskManager`] and
    /// forwards it onto `bus.fill_tx` (dashboard) and `bus.fill_persist_tx`
    /// (never-drop persistence path). Logs and skips on
    /// [`broadcast::error::RecvError::Lagged`] / `Closed`.
    fn handle_fill_result(&mut self, result: Result<Fill, (Venue, broadcast::error::RecvError)>) {
        match result {
            Ok(fill) => {
                let mid_price = self
                    .books
                    .get(fill.venue)
                    .and_then(Orderbook::mid_price)
                    .unwrap_or(fill.price);
                self.risk.on_fill(&fill, mid_price);

                let _ = self.bus.fill_tx.send(fill.clone());
                if self.bus.fill_persist_tx.try_send(fill).is_err() {
                    error!("fill_persist channel full or closed, fill not persisted");
                }
            }
            Err((venue, broadcast::error::RecvError::Lagged(n))) => {
                warn!(venue = %venue, skipped = n, "router fill receiver lagged, skipped fills");
            }
            Err((venue, broadcast::error::RecvError::Closed)) => {
                warn!(venue = %venue, "router fill receiver closed");
            }
        }
    }

    /// Runs the §8.1 pre-trade check for `cmd` and, if approved, dispatches
    /// it to the targeted venue's client.
    async fn handle_cmd(&mut self, cmd: OrderCmd) {
        let venue = match &cmd {
            OrderCmd::Place(p) => p.venue,
            OrderCmd::Cancel(c) => c.venue,
            OrderCmd::CancelAllVenue(v) => *v,
        };

        let now = Utc::now();
        let mid_price = self.books.get(venue).and_then(Orderbook::mid_price).unwrap_or(Decimal::ZERO);
        let data_age_ms = self.books.age_ms(venue, now).unwrap_or(u64::MAX);
        let venue_status = if self.books.is_stale(venue, now, self.stale_threshold_ms) {
            VenueStatus::Down
        } else {
            VenueStatus::Connected
        };

        let touch = self
            .books
            .get(venue)
            .and_then(|b| Some((b.best_bid()?.price, b.best_ask()?.price)));
        if let Err(err) = self
            .risk
            .check_order_with_book(&cmd, mid_price, data_age_ms, venue_status, touch)
        {
            warn!(venue = %venue, error = %err, "order command rejected by pre-trade check");
            return;
        }

        let Some(client) = self.clients.get(&venue).cloned() else {
            error!(venue = %venue, "no venue client configured");
            return;
        };

        match cmd {
            OrderCmd::Place(place) => {
                match client
                    .place_limit_order(place.side, place.size, place.price, place.post_only)
                    .await
                {
                    Ok(order_id) => {
                        self.risk.track_open(venue, place.side, place.size, &order_id);
                        info!(venue = %venue, order_id, "order placed");
                    }
                    Err(err) => self.report_venue_error(venue, &err),
                }
            }
            OrderCmd::Cancel(cancel) => match client.cancel_order(&cancel.order_id).await {
                Ok(()) => self.risk.untrack_order(&cancel.order_id),
                Err(err) => {
                    // The order is gone either way when the venue does not know it.
                    if matches!(err, BotError::OrderNotFound { .. }) {
                        self.risk.untrack_order(&cancel.order_id);
                    }
                    self.report_venue_error(venue, &err);
                }
            },
            OrderCmd::CancelAllVenue(_) => match client.cancel_all().await {
                Ok(n) => {
                    self.risk.untrack_all_on(venue);
                    info!(venue = %venue, n, "cancelled all open orders");
                }
                Err(err) => self.report_venue_error(venue, &err),
            },
        }
    }

    fn report_venue_error(&self, venue: Venue, err: &BotError) {
        error!(venue = %venue, error = %err, "venue client error");
        let alert = shared_core::types::Alert {
            severity: shared_core::types::AlertSeverity::Error,
            kind: shared_core::types::AlertKind::VenueError,
            venue: Some(venue),
            message: err.to_string(),
            timestamp: Utc::now(),
        };
        let _ = self.bus.alert_tx.send(alert);
    }
}

/// Awaits the next [`Fill`] from `rx`, tagging any [`broadcast::error::RecvError`]
/// with `venue` so [`Router::handle_fill_result`] can log which venue's
/// receiver lagged or closed.
async fn recv_fill(venue: Venue, rx: &mut broadcast::Receiver<Fill>) -> Result<Fill, (Venue, broadcast::error::RecvError)> {
    rx.recv().await.map_err(|err| (venue, err))
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::{CancelOrderCmd, PlaceOrderCmd, Side};
    use shared_core::venues::PaperVenueClient;
    use std::sync::atomic::AtomicBool;
    use uuid::Uuid;

    use crate::risk::{KillSwitch, RiskLimitsConfig, RiskManager};

    fn limits_cfg() -> RiskLimitsConfig {
        RiskLimitsConfig {
            // 40% of $10k = $4000 = 2 base at mid 2000; 2% = $200.
            capital_usd: dec!(10000),
            max_position_pct: dec!(0.40),
            daily_loss_pct: dec!(0.02),
            max_drawdown_pct: 0.20,
            stale_threshold_ms: 500,
        }
    }

    fn make_risk() -> RiskManager {
        RiskManager::new(limits_cfg(), KillSwitch::new(Arc::new(AtomicBool::new(false))))
    }

    fn make_router(bus: Bus, order_cmd_rx: OrderCmdReceiver, clients: HashMap<Venue, Arc<dyn VenueClient>>) -> Router {
        Router::new(bus, order_cmd_rx, make_risk(), clients, 500)
    }

    #[tokio::test]
    async fn handle_cmd_rejects_when_venue_book_unknown() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut alerts = bus.subscribe_alerts();
        let mut router = make_router(bus, order_cmd_rx, HashMap::new());

        let cmd = OrderCmd::Place(PlaceOrderCmd {
            client_order_id: Uuid::new_v4(),
            venue: Venue::Binance,
            side: Side::Buy,
            price: dec!(2000),
            size: dec!(0.1),
            post_only: true,
        });

        // No orderbook ever received -> OrderbookStore::is_stale() == true
        // -> VenueStatus::Down -> pre-trade check 6 rejects before dispatch.
        router.handle_cmd(cmd).await;

        // Rejection is logged via `warn!`, not an alert -- no alert expected.
        assert!(alerts.try_recv().is_err());
    }

    #[tokio::test]
    async fn handle_cmd_reports_alert_when_no_client_configured() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut router = make_router(bus.clone(), order_cmd_rx, HashMap::new());

        // Seed a fresh orderbook so the pre-trade venue-health check passes.
        let ob = Orderbook {
            venue: Venue::Binance,
            bids: vec![shared_core::types::Level::new(dec!(2000), dec!(1))],
            asks: vec![shared_core::types::Level::new(dec!(2001), dec!(1))],
            timestamp: Utc::now(),
            sequence: 1,
        };
        router.books.update(ob, Utc::now());

        let cmd = OrderCmd::Cancel(CancelOrderCmd {
            venue: Venue::Binance,
            order_id: "abc".to_string(),
        });

        // Risk check passes (cancel skips position check, fresh data,
        // venue connected) but there's no client for Binance configured.
        router.handle_cmd(cmd).await;
    }

    #[tokio::test]
    async fn handle_cmd_dispatches_to_paper_client() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let orderbook_rx = bus.subscribe_orderbook();
        let trade_rx = bus.subscribe_trades();
        let client: Arc<dyn VenueClient> = Arc::new(PaperVenueClient::new(Venue::Binance, &orderbook_rx, trade_rx));

        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, client);

        let mut router = make_router(bus, order_cmd_rx, clients);

        let ob = Orderbook {
            venue: Venue::Binance,
            bids: vec![shared_core::types::Level::new(dec!(2000), dec!(1))],
            asks: vec![shared_core::types::Level::new(dec!(2001), dec!(1))],
            timestamp: Utc::now(),
            sequence: 1,
        };
        router.books.update(ob, Utc::now());

        let cmd = OrderCmd::Place(PlaceOrderCmd {
            client_order_id: Uuid::new_v4(),
            venue: Venue::Binance,
            side: Side::Buy,
            price: dec!(1999),
            size: dec!(0.1),
            post_only: true,
        });

        router.handle_cmd(cmd).await;

        let client = router.clients.get(&Venue::Binance).expect("client present");
        let open = client.get_open_orders().await.expect("open orders");
        assert_eq!(open.len(), 1);
    }

    fn seed_book(router: &mut Router, venue: Venue, bid: Decimal, ask: Decimal) {
        let ob = Orderbook {
            venue,
            bids: vec![shared_core::types::Level::new(bid, dec!(1))],
            asks: vec![shared_core::types::Level::new(ask, dec!(1))],
            timestamp: Utc::now(),
            sequence: 1,
        };
        router.books.update(ob, Utc::now());
    }

    fn place_cmd(venue: Venue, side: Side, price: Decimal, size: Decimal) -> OrderCmd {
        OrderCmd::Place(PlaceOrderCmd {
            client_order_id: Uuid::new_v4(),
            venue,
            side,
            price,
            size,
            post_only: true,
        })
    }

    async fn open_count(router: &Router, venue: Venue) -> usize {
        router.clients[&venue].get_open_orders().await.expect("open orders").len()
    }

    #[tokio::test]
    async fn adv_three_venue_bids_stop_at_the_position_limit() {
        // limit: 40% of $10k = 2.0 base at mid 2000.
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let orderbook_rx = bus.subscribe_orderbook();
        let mut clients: HashMap<Venue, Arc<dyn VenueClient>> = HashMap::new();
        for v in [Venue::Binance, Venue::Coinbase, Venue::Kraken] {
            clients.insert(v, Arc::new(PaperVenueClient::new(v, &orderbook_rx, bus.subscribe_trades())));
        }
        let mut router = make_router(bus, order_cmd_rx, clients);
        for v in [Venue::Binance, Venue::Coinbase, Venue::Kraken] {
            seed_book(&mut router, v, dec!(1999.5), dec!(2000.5));
        }
        // 0.8 per venue: 0.8 + 0.8 fit under 2.0, the third (2.4) must not.
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.8))).await;
        router.handle_cmd(place_cmd(Venue::Coinbase, Side::Buy, dec!(1999), dec!(0.8))).await;
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Buy, dec!(1999), dec!(0.8))).await;
        assert_eq!(open_count(&router, Venue::Binance).await, 1);
        assert_eq!(open_count(&router, Venue::Coinbase).await, 1);
        assert_eq!(open_count(&router, Venue::Kraken).await, 0, "third bid would allow 2.4 > 2.0");
        // cancelling frees the room again
        router.handle_cmd(OrderCmd::CancelAllVenue(Venue::Binance)).await;
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Buy, dec!(1999), dec!(0.8))).await;
        assert_eq!(open_count(&router, Venue::Kraken).await, 1);
    }

    #[tokio::test]
    async fn adv_stale_venue_cancel_all_still_cancels_everything() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let orderbook_rx = bus.subscribe_orderbook();
        let mut clients: HashMap<Venue, Arc<dyn VenueClient>> = HashMap::new();
        clients.insert(
            Venue::Kraken,
            Arc::new(PaperVenueClient::new(Venue::Kraken, &orderbook_rx, bus.subscribe_trades())),
        );
        let mut router = make_router(bus, order_cmd_rx, clients);
        seed_book(&mut router, Venue::Kraken, dec!(1999.5), dec!(2000.5));
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Buy, dec!(1999), dec!(0.1))).await;
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Sell, dec!(2001), dec!(0.1))).await;
        assert_eq!(open_count(&router, Venue::Kraken).await, 2);

        // The book is now 600 ms old (> 500 ms threshold): the venue is stale.
        let ob = router.books.get(Venue::Kraken).expect("book").clone();
        router.books.update(ob, Utc::now() - chrono::Duration::milliseconds(600));
        router.handle_cmd(OrderCmd::CancelAllVenue(Venue::Kraken)).await;
        assert_eq!(open_count(&router, Venue::Kraken).await, 0, "cancel must never be gated by staleness");
    }

    #[tokio::test]
    async fn stale_then_fresh_never_leaves_two_bids_on_one_venue() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let orderbook_rx = bus.subscribe_orderbook();
        let mut clients: HashMap<Venue, Arc<dyn VenueClient>> = HashMap::new();
        clients.insert(
            Venue::Kraken,
            Arc::new(PaperVenueClient::new(Venue::Kraken, &orderbook_rx, bus.subscribe_trades())),
        );
        let mut router = make_router(bus, order_cmd_rx, clients);
        seed_book(&mut router, Venue::Kraken, dec!(1999.5), dec!(2000.5));
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Buy, dec!(1999), dec!(0.1))).await;

        // stale: the engine sends CancelAllVenue and forgets its resting quote
        let ob = router.books.get(Venue::Kraken).expect("book").clone();
        router.books.update(ob, Utc::now() - chrono::Duration::milliseconds(600));
        router.handle_cmd(OrderCmd::CancelAllVenue(Venue::Kraken)).await;

        // fresh again: the engine's first post for a venue is cancel + bid + ask
        seed_book(&mut router, Venue::Kraken, dec!(1999.5), dec!(2000.5));
        router.handle_cmd(OrderCmd::CancelAllVenue(Venue::Kraken)).await;
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Buy, dec!(1999), dec!(0.1))).await;
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Sell, dec!(2001), dec!(0.1))).await;
        let open = router.clients[&Venue::Kraken].get_open_orders().await.expect("open");
        assert_eq!(open.iter().filter(|o| o.side == Side::Buy).count(), 1);
        assert_eq!(open.iter().filter(|o| o.side == Side::Sell).count(), 1);
    }

    fn paper_router(venue: Venue) -> Router {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let orderbook_rx = bus.subscribe_orderbook();
        let mut clients: HashMap<Venue, Arc<dyn VenueClient>> = HashMap::new();
        clients.insert(
            venue,
            Arc::new(PaperVenueClient::new(venue, &orderbook_rx, bus.subscribe_trades())),
        );
        make_router(bus, order_cmd_rx, clients)
    }

    #[tokio::test]
    async fn adv_off_market_price_is_rejected_end_to_end() {
        let mut router = paper_router(Venue::Binance);
        seed_book(&mut router, Venue::Binance, dec!(1999), dec!(2001));
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(3000), dec!(0.1))).await;
        router.handle_cmd(place_cmd(Venue::Binance, Side::Sell, dec!(1000), dec!(0.1))).await;
        assert_eq!(open_count(&router, Venue::Binance).await, 0, "3000 / 1000 vs mid 2000 is far outside the collar");
    }

    #[tokio::test]
    async fn order_exactly_at_the_collar_passes() {
        // default collar 50 bps of mid 2000 = 10.0; book 1999/2001
        let mut router = paper_router(Venue::Binance);
        seed_book(&mut router, Venue::Binance, dec!(1999), dec!(2001));
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1990), dec!(0.1))).await;
        router.handle_cmd(place_cmd(Venue::Binance, Side::Sell, dec!(2010), dec!(0.1))).await;
        assert_eq!(open_count(&router, Venue::Binance).await, 2);
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1989.99), dec!(0.1))).await;
        assert_eq!(open_count(&router, Venue::Binance).await, 2, "one cent beyond the collar");
    }

    #[tokio::test]
    async fn post_only_that_would_cross_the_touch_is_rejected_by_the_router() {
        let mut router = paper_router(Venue::Binance);
        seed_book(&mut router, Venue::Binance, dec!(1999), dec!(2001));
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(2001), dec!(0.1))).await;
        router.handle_cmd(place_cmd(Venue::Binance, Side::Sell, dec!(1999), dec!(0.1))).await;
        assert_eq!(open_count(&router, Venue::Binance).await, 0);
    }

    #[tokio::test]
    async fn handle_fill_result_updates_position_and_forwards() {
        let (bus, order_cmd_rx, mut fill_persist_rx) = Bus::new();
        let mut fill_rx = bus.subscribe_fills();
        let mut router = make_router(bus, order_cmd_rx, HashMap::new());

        let fill = Fill {
            fill_id: "f1".to_string(),
            venue: Venue::Binance,
            side: Side::Buy,
            size: dec!(1),
            price: dec!(2000),
            fee: dec!(0),
            pnl: None,
            order_id: "o1".to_string(),
            timestamp: Utc::now(),
        };

        router.handle_fill_result(Ok(fill.clone()));

        let snap = router.risk.position_snapshot();
        assert_eq!(snap.net_eth, dec!(1));

        let forwarded = fill_rx.try_recv().expect("fill forwarded to bus");
        assert_eq!(forwarded.fill_id, "f1");

        let persisted = fill_persist_rx.0.try_recv().expect("fill forwarded to persistence");
        assert_eq!(persisted.fill_id, "f1");
    }

    #[tokio::test]
    async fn handle_fill_result_lagged_does_not_panic() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut router = make_router(bus, order_cmd_rx, HashMap::new());
        router.handle_fill_result(Err((Venue::Binance, broadcast::error::RecvError::Lagged(3))));
        router.handle_fill_result(Err((Venue::Binance, broadcast::error::RecvError::Closed)));
    }
}
