//! Channel bus: one `tokio::broadcast` sender per domain stream, plus the
//! `mpsc` order-command pipe and shared atomic run-state (ARCHITECTURE §3,
//! ADR-003).
//!
//! `Bus::new()` constructs every channel with the capacities from §3. Tasks
//! call `bus.subscribe_*()` to get a fresh `broadcast::Receiver` or clone a
//! `Sender`/`mpsc::Sender` to produce. `kill_switch` and `mode_state` are
//! lock-free/`RwLock`-based shared state (R-03: no `Mutex` in the hot path).

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use shared_core::types::{
    Alert, Fill, HealthSnapshot, OrderCmd, Orderbook, PnLState, PositionState, Quote,
    RegimeState, RunMode, Side, SignalState, Trade, Venue,
};
use tokio::sync::{broadcast, mpsc, RwLock};

use crate::markout::{AggMid, OrderMids};

/// Capacity of the `orderbook_tx` broadcast channel (per ARCHITECTURE §3).
const ORDERBOOK_CAP: usize = 1024;
/// Capacity of the `trade_tx` broadcast channel.
const TRADE_CAP: usize = 4096;
/// Capacity of the `signal_tx` broadcast channel.
const SIGNAL_CAP: usize = 256;
/// Capacity of the `regime_tx` broadcast channel.
const REGIME_CAP: usize = 64;
/// Capacity of the `quote_tx` broadcast channel.
const QUOTE_CAP: usize = 256;
/// Capacity of the `order_cmd` mpsc pipe (Quoting -> Risk -> Router).
const ORDER_CMD_CAP: usize = 512;
/// Capacity of the `fill_tx` broadcast channel.
const FILL_CAP: usize = 1024;
/// Capacity of the `fill_persist` mpsc pipe (never-drop persistence path).
const FILL_PERSIST_CAP: usize = 65536;
/// Capacity of the `position_tx` broadcast channel.
const POSITION_CAP: usize = 64;
/// Capacity of the `pnl_tx` broadcast channel.
const PNL_CAP: usize = 64;
/// Capacity of the `alert_tx` broadcast channel.
const ALERT_CAP: usize = 256;
/// Capacity of the `health_tx` broadcast channel.
const HEALTH_CAP: usize = 16;
/// Capacity of the `place_reject_tx` broadcast channel.
const PLACE_REJECT_CAP: usize = 256;

/// A Place the router did not put on the book (pre-trade reject, duplicate id,
/// venue refusal). Sent back so the quoting engine stops treating the side as
/// resting and re-posts it next cycle (R-09).
#[derive(Debug, Clone)]
pub struct PlaceReject {
    pub venue: Venue,
    pub side: Side,
    pub client_order_id: uuid::Uuid,
    pub reason: String,
}

/// Central channel bus shared across all `bot_core` tasks and
/// `dashboard_api`. Cloning a `Bus` is cheap (all fields are `Sender`s /
/// `Arc`s); each task should clone what it needs rather than holding a
/// reference with a lifetime.
#[derive(Clone)]
pub struct Bus {
    pub orderbook_tx: broadcast::Sender<Orderbook>,
    pub trade_tx: broadcast::Sender<Trade>,
    pub signal_tx: broadcast::Sender<SignalState>,
    pub regime_tx: broadcast::Sender<RegimeState>,
    pub quote_tx: broadcast::Sender<Quote>,
    pub order_cmd_tx: mpsc::Sender<OrderCmd>,
    pub fill_tx: broadcast::Sender<Fill>,
    pub fill_persist_tx: mpsc::Sender<Fill>,
    pub position_tx: broadcast::Sender<PositionState>,
    pub pnl_tx: broadcast::Sender<PnLState>,
    pub alert_tx: broadcast::Sender<Alert>,
    pub health_tx: broadcast::Sender<HealthSnapshot>,
    /// Router -> engine feedback for rejected Places (R-09).
    pub place_reject_tx: broadcast::Sender<PlaceReject>,
    /// Lock-free kill switch (§8.3): set by Risk/signals, read by all tasks.
    pub kill_switch: Arc<AtomicBool>,
    /// Current run mode (Running/Paused/Killed), written by control
    /// endpoints, read by the Quoting engine.
    pub mode_state: Arc<RwLock<RunMode>>,
    /// Process shutdown flag (SIGINT/SIGTERM). Distinct from the kill switch:
    /// a kill halts quoting/routing and cancels orders, but market data,
    /// signals, risk/P&L, persistence and the dashboard API keep running so
    /// the operator can still see the halted state (§8.3).
    pub shutdown: Arc<AtomicBool>,
    /// Cross-venue aggregated mid, its short history and fill arrival times
    /// (F-05 markouts); fed by [`crate::markout::spawn_agg_mid`].
    pub agg_mid: AggMid,
    /// Aggregated mid at quote time per venue order id (F-05); written by the
    /// router, read by the fill forwarder.
    pub order_mids: OrderMids,
}

/// Shared handle on the order-command `mpsc::Receiver` (H-B16). The router
/// task exits on a kill; `main` keeps a clone so that after a clear-kill a new
/// router can be spawned on the same pipe. Only one router runs at a time (the
/// old one is stopped before the new one starts), so the lock is uncontended.
#[derive(Clone)]
pub struct SharedCmdRx(Arc<tokio::sync::Mutex<mpsc::Receiver<OrderCmd>>>);

impl SharedCmdRx {
    fn new(rx: mpsc::Receiver<OrderCmd>) -> Self {
        Self(Arc::new(tokio::sync::Mutex::new(rx)))
    }

    /// Receives the next order command; `None` once all senders have dropped.
    pub async fn recv(&mut self) -> Option<OrderCmd> {
        self.0.lock().await.recv().await
    }

    /// Non-blocking receive. A receiver currently held by a pending `recv`
    /// reads as empty.
    ///
    /// # Errors
    /// `Empty` when nothing is queued (or the receiver is busy), `Disconnected`
    /// when all senders have dropped.
    pub fn try_recv(&mut self) -> Result<OrderCmd, mpsc::error::TryRecvError> {
        match self.0.try_lock() {
            Ok(mut rx) => rx.try_recv(),
            Err(_) => Err(mpsc::error::TryRecvError::Empty),
        }
    }
}

/// Receiving half of the order-command pipe. `Clone` (see [`SharedCmdRx`]); at
/// most one consumer (Risk -> Router chain) reads it at any time. Not part of
/// `Bus` itself.
#[derive(Clone)]
pub struct OrderCmdReceiver(pub SharedCmdRx);

impl OrderCmdReceiver {
    /// Receives the next order command, awaiting one if the channel is empty.
    /// Returns `None` once all senders have dropped.
    pub async fn recv(&mut self) -> Option<OrderCmd> {
        self.0.recv().await
    }

    /// Non-blocking receive of the next order command (passthrough to the
    /// inner `mpsc::Receiver`).
    pub fn try_recv(&mut self) -> Result<OrderCmd, mpsc::error::TryRecvError> {
        self.0.try_recv()
    }

    /// Discards every queued command; returns how many (R-24). Call only
    /// while no consumer is running.
    pub fn drain(&mut self) -> usize {
        let mut dropped = 0;
        while self.try_recv().is_ok() {
            dropped += 1;
        }
        dropped
    }
}

/// Receiving half of the never-drop fill-persistence pipe. Held by exactly
/// one consumer (`PersistenceWriter`).
pub struct FillPersistReceiver(pub mpsc::Receiver<Fill>);

impl Bus {
    /// Builds a new bus with all channels at the capacities specified in
    /// ARCHITECTURE §3. Returns the bus plus the two `mpsc` receiver halves
    /// that must be handed to their single consumers.
    #[must_use]
    pub fn new() -> (Self, OrderCmdReceiver, FillPersistReceiver) {
        let (orderbook_tx, _) = broadcast::channel(ORDERBOOK_CAP);
        let (trade_tx, _) = broadcast::channel(TRADE_CAP);
        let (signal_tx, _) = broadcast::channel(SIGNAL_CAP);
        let (regime_tx, _) = broadcast::channel(REGIME_CAP);
        let (quote_tx, _) = broadcast::channel(QUOTE_CAP);
        let (order_cmd_tx, order_cmd_rx) = mpsc::channel(ORDER_CMD_CAP);
        let (fill_tx, _) = broadcast::channel(FILL_CAP);
        let (fill_persist_tx, fill_persist_rx) = mpsc::channel(FILL_PERSIST_CAP);
        let (position_tx, _) = broadcast::channel(POSITION_CAP);
        let (pnl_tx, _) = broadcast::channel(PNL_CAP);
        let (alert_tx, _) = broadcast::channel(ALERT_CAP);
        let (health_tx, _) = broadcast::channel(HEALTH_CAP);
        let (place_reject_tx, _) = broadcast::channel(PLACE_REJECT_CAP);

        let bus = Self {
            orderbook_tx,
            trade_tx,
            signal_tx,
            regime_tx,
            quote_tx,
            order_cmd_tx,
            fill_tx,
            fill_persist_tx,
            position_tx,
            pnl_tx,
            alert_tx,
            health_tx,
            place_reject_tx,
            kill_switch: Arc::new(AtomicBool::new(false)),
            mode_state: Arc::new(RwLock::new(RunMode::default())),
            shutdown: Arc::new(AtomicBool::new(false)),
            agg_mid: AggMid::new(),
            order_mids: OrderMids::new(),
        };

        (
            bus,
            OrderCmdReceiver(SharedCmdRx::new(order_cmd_rx)),
            FillPersistReceiver(fill_persist_rx),
        )
    }

    #[must_use]
    pub fn subscribe_orderbook(&self) -> broadcast::Receiver<Orderbook> {
        self.orderbook_tx.subscribe()
    }

    #[must_use]
    pub fn subscribe_trades(&self) -> broadcast::Receiver<Trade> {
        self.trade_tx.subscribe()
    }

    #[must_use]
    pub fn subscribe_signals(&self) -> broadcast::Receiver<SignalState> {
        self.signal_tx.subscribe()
    }

    #[must_use]
    pub fn subscribe_regime(&self) -> broadcast::Receiver<RegimeState> {
        self.regime_tx.subscribe()
    }

    #[must_use]
    pub fn subscribe_quotes(&self) -> broadcast::Receiver<Quote> {
        self.quote_tx.subscribe()
    }

    #[must_use]
    pub fn subscribe_fills(&self) -> broadcast::Receiver<Fill> {
        self.fill_tx.subscribe()
    }

    #[must_use]
    pub fn subscribe_positions(&self) -> broadcast::Receiver<PositionState> {
        self.position_tx.subscribe()
    }

    #[must_use]
    pub fn subscribe_pnl(&self) -> broadcast::Receiver<PnLState> {
        self.pnl_tx.subscribe()
    }

    #[must_use]
    pub fn subscribe_place_rejects(&self) -> broadcast::Receiver<PlaceReject> {
        self.place_reject_tx.subscribe()
    }

    #[must_use]
    pub fn subscribe_alerts(&self) -> broadcast::Receiver<Alert> {
        self.alert_tx.subscribe()
    }

    #[must_use]
    pub fn subscribe_health(&self) -> broadcast::Receiver<HealthSnapshot> {
        self.health_tx.subscribe()
    }

    /// Returns `true` if the kill switch has been activated (§8.3).
    #[must_use]
    pub fn is_killed(&self) -> bool {
        self.kill_switch
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Activates the kill switch (§8.3). Idempotent.
    pub fn trigger_kill_switch(&self) {
        self.kill_switch
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Returns `true` once process shutdown has been requested.
    #[must_use]
    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Requests process shutdown. Idempotent.
    pub fn trigger_shutdown(&self) {
        self.shutdown.store(true, std::sync::atomic::Ordering::Release);
    }

    /// Reads the current run mode.
    pub async fn run_mode(&self) -> RunMode {
        *self.mode_state.read().await
    }

    /// Sets the current run mode.
    pub async fn set_run_mode(&self, mode: RunMode) {
        *self.mode_state.write().await = mode;
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[tokio::test]
    async fn bus_new_builds_without_subscribers() {
        let (bus, order_cmd_rx, fill_persist_rx) = Bus::new();

        // broadcast::Sender exposes no runtime capacity getter; the channel
        // capacities are the compile-time `*_CAP` consts passed to
        // `broadcast::channel`. What we can observe is that `Bus::new` creates
        // the senders without pre-subscribing any receivers.
        assert_eq!(bus.orderbook_tx.receiver_count(), 0);
        assert_eq!(bus.trade_tx.receiver_count(), 0);
        assert_eq!(bus.signal_tx.receiver_count(), 0);
        assert_eq!(bus.regime_tx.receiver_count(), 0);
        assert_eq!(bus.quote_tx.receiver_count(), 0);
        assert_eq!(bus.fill_tx.receiver_count(), 0);
        assert_eq!(bus.position_tx.receiver_count(), 0);
        assert_eq!(bus.pnl_tx.receiver_count(), 0);
        assert_eq!(bus.alert_tx.receiver_count(), 0);
        assert_eq!(bus.health_tx.receiver_count(), 0);

        drop(order_cmd_rx);
        drop(fill_persist_rx);
    }

    #[tokio::test]
    async fn kill_switch_starts_false_and_can_be_triggered() {
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();

        assert!(!bus.is_killed());
        bus.trigger_kill_switch();
        assert!(bus.is_killed());
        // A kill halts trading but is not a process shutdown.
        assert!(!bus.is_shutdown());
        bus.trigger_shutdown();
        assert!(bus.is_shutdown());
    }

    #[tokio::test]
    async fn order_cmd_pipe_survives_a_consumer_clone_being_dropped() {
        use shared_core::types::Venue;

        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut kept = order_cmd_rx.clone();
        let mut first_consumer = order_cmd_rx;
        bus.order_cmd_tx.send(OrderCmd::CancelAllVenue(Venue::Binance)).await.expect("send");
        assert!(matches!(first_consumer.try_recv(), Ok(OrderCmd::CancelAllVenue(Venue::Binance))));
        drop(first_consumer); // the router task exiting on a kill

        // a second consumer (respawned router) reads the same pipe
        bus.order_cmd_tx.send(OrderCmd::CancelAllVenue(Venue::Kraken)).await.expect("send");
        assert!(matches!(kept.recv().await, Some(OrderCmd::CancelAllVenue(Venue::Kraken))));
    }

    #[tokio::test]
    async fn should_discard_every_queued_command_when_drained() {
        use shared_core::types::Venue;

        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        for venue in [Venue::Binance, Venue::Kraken] {
            bus.order_cmd_tx.send(OrderCmd::CancelAllVenue(venue)).await.expect("send");
        }
        assert_eq!(order_cmd_rx.drain(), 2);
        assert!(order_cmd_rx.try_recv().is_err(), "queue empty after drain");
        assert_eq!(order_cmd_rx.drain(), 0);
    }

    #[tokio::test]
    async fn run_mode_starts_running_and_can_be_changed() {
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();

        assert_eq!(bus.run_mode().await, RunMode::Running);
        bus.set_run_mode(RunMode::Paused).await;
        assert_eq!(bus.run_mode().await, RunMode::Paused);
    }

    #[tokio::test]
    async fn subscribers_receive_broadcast_messages() {
        use rust_decimal_macros::dec;

        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut rx = bus.subscribe_orderbook();

        let ob = Orderbook {
            venue: shared_core::types::Venue::Binance,
            bids: vec![shared_core::types::Level::new(dec!(100), dec!(1))],
            asks: vec![shared_core::types::Level::new(dec!(101), dec!(1))],
            timestamp: chrono::Utc::now(),
            sequence: 1,
        };

        bus.orderbook_tx.send(ob.clone()).expect("send orderbook");
        let received = rx.recv().await.expect("recv orderbook");
        assert_eq!(received.sequence, ob.sequence);
    }
}
