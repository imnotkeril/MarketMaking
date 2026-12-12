//! `VenueClient` trait (ТЗ §7.1).
//!
//! MVP implements only [`crate::venues::paper::PaperVenueClient`] (SPEC §2).
//! Phase-2 live clients (`BinanceLiveClient`, `CoinbaseLiveClient`,
//! `KrakenLiveClient`) are drop-in implementations of the same trait —
//! Order Router / Risk / Quoting are unaware which impl they hold
//! (ADR-001).

use async_trait::async_trait;
use rust_decimal::Decimal;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::types::{BotError, Fill, OpenOrder, Orderbook, Side, Trade, Venue};

/// Abstraction over a single venue's order-entry + market-data surface.
///
/// All money/size values are `Decimal` (R-04). Implementors must be
/// `Send + Sync` for use across tokio tasks.
#[async_trait]
pub trait VenueClient: Send + Sync {
    /// Places a limit order tagged with the caller-generated `client_order_id`
    /// (G3: the id exists, and is persisted, before this call; live venues
    /// receive it as their client order id). `post_only` must be `true` in MVP (§5.5 — only
    /// post-only orders are supported; live venues would reject
    /// `post_only: false` would-cross orders, but that rejection path is
    /// out of scope per SPEC §2.6).
    ///
    /// Resolves once the order reaches `ACK` (resting on the book), after
    /// the venue's simulated/real placement latency. Returns the generated
    /// `order_id`.
    async fn place_limit_order(
        &self,
        client_order_id: Uuid,
        side: Side,
        size: Decimal,
        price: Decimal,
        post_only: bool,
    ) -> Result<String, BotError>;

    /// Cancels a single order by id. Resolves after the venue's
    /// simulated/real cancel latency.
    async fn cancel_order(&self, order_id: &str) -> Result<(), BotError>;

    /// Cancels all open orders for this venue. Returns the number of
    /// orders cancelled.
    async fn cancel_all(&self) -> Result<usize, BotError>;

    /// Returns a snapshot of all currently-open orders for this venue.
    async fn get_open_orders(&self) -> Result<Vec<OpenOrder>, BotError>;

    /// Subscribes to this venue's aggregated orderbook stream.
    fn subscribe_orderbook(&self) -> broadcast::Receiver<Orderbook>;

    /// Subscribes to this venue's trade tape.
    fn subscribe_trades(&self) -> broadcast::Receiver<Trade>;

    /// Subscribes to fills generated against orders placed on this venue.
    fn subscribe_fills(&self) -> broadcast::Receiver<Fill>;

    /// The venue this client represents.
    fn name(&self) -> Venue;

    /// Commands may be sent without waiting for the previous answer: the venue
    /// applies them in the order they were sent, and a `cancel_all` never
    /// touches an order placed after it. `false` (the default) makes the router
    /// wait for every answer.
    fn pipelined(&self) -> bool {
        false
    }

    /// Rolling p50 of placement/cancel latency, in milliseconds
    /// (§5.5 — venue paused if this exceeds 200ms).
    fn latency_p50_ms(&self) -> f64;
}
