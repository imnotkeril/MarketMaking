//! `PaperVenueClient` — simulated venue implementing [`VenueClient`]
//! (SPEC §2, ADR-001).
//!
//! Subscribes to the same `Orderbook`/`Trade` broadcast streams that
//! `MarketDataManager` produces (SPEC §2.1) — no separate data source.
//! Maintains an internal resting-order book and fills orders against the
//! live trade tape per the fill model in SPEC §2.3.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use rust_decimal::Decimal;
use tokio::sync::{broadcast, Mutex};
use tracing::{debug, instrument, warn};
use uuid::Uuid;

use crate::types::{BotError, Fill, OpenOrder, Orderbook, OrderState, Side, Trade, Venue};

use super::client::VenueClient;

/// Default broadcast channel capacity for this client's own `fill_tx`
/// (matches `ARCHITECTURE.md` §3 `fill_tx` cap of 1024).
const FILL_CHANNEL_CAPACITY: usize = 1024;

/// Per-venue simulated latency configuration (SPEC §2.4, S4-H01).
#[derive(Debug, Clone, Copy)]
pub struct LatencyConfig {
    /// Placement latency: CREATED -> SENT -> ACK (our order to the venue).
    pub placement_ms: u64,
    /// Cancel confirmation latency.
    pub cancel_ms: u64,
    /// One-way market-data latency (venue -> us). The paper matcher sees the
    /// same delayed data the engine sees, so a decision made on data that is
    /// `market_data_ms` old reaches the venue `market_data_ms + placement_ms`
    /// after the event it reacted to. The client therefore adds it to every
    /// placement and cancel delay. That equals delaying the feed only because
    /// the router does not wait between commands ([`VenueClient::pipelined`]):
    /// all commands of one decision travel together (S3R-03).
    pub market_data_ms: u64,
}

impl LatencyConfig {
    /// Defaults per SPEC §2.4 table (no market-data latency).
    #[must_use]
    pub const fn for_venue(venue: Venue) -> Self {
        let ms = match venue {
            Venue::Binance => 5,
            Venue::Coinbase => 12,
            Venue::Kraken => 20,
        };
        Self {
            placement_ms: ms,
            cancel_ms: ms,
            market_data_ms: 0,
        }
    }

    /// Delay from the decision to the order resting at the venue.
    #[must_use]
    pub const fn effective_placement_ms(&self) -> u64 {
        self.placement_ms + self.market_data_ms
    }

    /// Delay from the decision to the cancel taking effect at the venue.
    #[must_use]
    pub const fn effective_cancel_ms(&self) -> u64 {
        self.cancel_ms + self.market_data_ms
    }
}

/// How resting paper orders get filled (S4-H01, = S3-B02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FillModel {
    /// S2 model: our order is first in the queue; any print at or through
    /// our price fills it. Post-only cross check at send time.
    #[default]
    Optimistic,
    /// hftbacktest-style risk-averse queue: on arrival (after the latency)
    /// our order joins the back of the displayed size at its price. A print
    /// at our price first eats the queue ahead, then us; a print through our
    /// price means the level is gone and fills us. A book update that shows
    /// less size at our level than our queue ahead moves us up (cancels
    /// ahead). A level deeper than the shown book has an unknown queue: no fill
    /// at our price until it becomes visible, then we join its back (S3R-04).
    /// Post-only cross check on arrival.
    Queue,
}

impl FillModel {
    /// Parses `optimistic` / `queue` (case-insensitive).
    ///
    /// # Errors
    /// Returns a message for any other value.
    pub fn parse(v: &str) -> Result<Self, String> {
        match v.trim().to_ascii_lowercase().as_str() {
            "optimistic" => Ok(Self::Optimistic),
            "queue" => Ok(Self::Queue),
            other => Err(format!("fill model must be optimistic or queue, got {other:?}")),
        }
    }
}

/// Per-venue simulated maker fee, in basis points (SPEC §2.5).
///
/// `fee = size * price * (maker_fee_bps / 10_000)`.
#[derive(Debug, Clone, Copy)]
pub struct FeeConfig {
    pub maker_fee_bps: Decimal,
}

impl FeeConfig {
    /// Defaults per SPEC §2.5 table. These are realistic low-volume-account
    /// defaults, not hardcoded constants used in computation — callers are
    /// expected to load the actual value from `config.yaml`
    /// (`paper.fees.<venue>_maker_bps`) and pass it via [`PaperVenueClient::with_config`].
    #[must_use]
    pub fn for_venue(venue: Venue) -> Self {
        let maker_fee_bps = match venue {
            Venue::Binance => Decimal::ZERO,
            Venue::Coinbase => Decimal::new(40, 2),  // 0.40 bps
            Venue::Kraken => Decimal::new(160, 2),   // 1.60 bps
        };
        Self { maker_fee_bps }
    }
}

/// A resting order in the simulated book.
#[derive(Debug, Clone)]
struct RestingOrder {
    order_id: String,
    side: Side,
    price: Decimal,
    original_size: Decimal,
    remaining_size: Decimal,
    state: OrderState,
    created_at: chrono::DateTime<Utc>,
    /// Placement order on this venue: the time priority among our orders.
    seq: u64,
    /// Displayed size still ahead of us at our price (queue model only;
    /// always zero in the optimistic model). `None` = unknown: our level is
    /// deeper than the shown book.
    queue_ahead: Option<Decimal>,
}

/// How many orders reached the book with an unknown queue (queue model).
#[derive(Debug, Default)]
pub struct QueueStats {
    /// Orders that came to rest.
    pub orders: AtomicU64,
    /// Of those, orders whose level was deeper than the shown book.
    pub unknown_depth: AtomicU64,
}

/// A print older than this on arrival is history (a re-send after a
/// reconnect), not a trade our resting orders could have met.
const MAX_PRINT_AGE_MS: i64 = 5_000;
/// Remembered trade ids per venue (oldest evicted first).
const SEEN_PRINTS_CAP: usize = 50_000;

/// Keeps prints out of the matcher that cannot fill a resting order: ids
/// already matched and prints that arrive late (S3R-07).
#[derive(Debug, Default)]
struct PrintFilter {
    seen: HashSet<String>,
    order: VecDeque<String>,
    late: u64,
}

impl PrintFilter {
    fn accepts(&mut self, trade: &Trade, now: chrono::DateTime<Utc>) -> bool {
        if !trade.trade_id.is_empty() {
            if !self.seen.insert(trade.trade_id.clone()) {
                return false;
            }
            self.order.push_back(trade.trade_id.clone());
            if self.order.len() > SEEN_PRINTS_CAP {
                if let Some(old) = self.order.pop_front() {
                    self.seen.remove(&old);
                }
            }
        }
        let age_ms = (now - trade.timestamp).num_milliseconds();
        if age_ms <= MAX_PRINT_AGE_MS {
            return true;
        }
        self.late += 1;
        // A clock running ahead would make every print late: keep it visible.
        if self.late.is_power_of_two() {
            warn!(venue = %trade.venue, age_ms, late = self.late, "late trade print not matched");
        }
        false
    }
}

impl RestingOrder {
    fn to_open_order(&self, venue: Venue) -> OpenOrder {
        OpenOrder {
            order_id: self.order_id.clone(),
            venue,
            side: self.side,
            price: self.price,
            size: self.original_size,
            remaining_size: self.remaining_size,
            state: self.state,
            created_at: self.created_at,
        }
    }
}

/// Rolling latency sample tracker for `latency_p50_ms()`.
///
/// MVP uses a simple rolling average of the configured simulated latency
/// (SPEC §2.4: "`latency_p50_ms()` returns a rolling average of these
/// simulated values"). No jitter is injected (documented open question:
/// none currently).
#[derive(Debug, Default)]
struct LatencyTracker {
    sum_ms: AtomicU64,
    count: AtomicU64,
}

impl LatencyTracker {
    fn record(&self, latency_ms: u64) {
        self.sum_ms.fetch_add(latency_ms, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
    }

    fn p50_ms(&self) -> f64 {
        let count = self.count.load(Ordering::Relaxed);
        if count == 0 {
            return 0.0;
        }
        let sum = self.sum_ms.load(Ordering::Relaxed);
        #[allow(clippy::cast_precision_loss)]
        let ratio = sum as f64 / count as f64;
        ratio
    }
}

/// Simulated venue client (SPEC §2). Implements [`VenueClient`].
///
/// One instance per venue, e.g. `PaperVenueClient::new(Venue::Binance, ...)`.
/// Drives fills from the live `Trade` broadcast stream produced by
/// `MarketDataManager`.
pub struct PaperVenueClient {
    venue: Venue,
    latency: LatencyConfig,
    fees: FeeConfig,
    /// Resting orders, keyed by `order_id`. Guarded by an async `Mutex`
    /// because it is shared between the public place/cancel API (called
    /// from the Router task) and the background fill-matching task driven
    /// by the trade subscription. This is *not* the R-03 quoting hot path —
    /// the 500ms quoting cycle never locks this map directly.
    orders: Arc<Mutex<HashMap<String, RestingOrder>>>,
    fill_tx: broadcast::Sender<Fill>,
    orderbook_rx_template: broadcast::Receiver<Orderbook>,
    trade_rx_template: broadcast::Receiver<Trade>,
    latency_tracker: Arc<LatencyTracker>,
    /// Latest book of this venue, kept current by a background task; `None`
    /// until the first book arrives. Used to reject post-only orders that
    /// would cross, as a real venue does, and for the queue position.
    book: Arc<std::sync::Mutex<Option<Orderbook>>>,
    /// Fill model (S4-H01): `true` = [`FillModel::Queue`]. Shared with the
    /// background tasks, which are spawned before the builder sets it.
    queue_model: Arc<std::sync::atomic::AtomicBool>,
    /// Client order ids already used on this venue; a reused id is rejected
    /// like a real venue does (G3 idempotency).
    used_client_ids: Arc<std::sync::Mutex<HashSet<Uuid>>>,
    /// Time source of order timestamps and print ages: the wall clock live,
    /// simulated time in the backtest (S3-B01). Latency sleeps use
    /// `tokio::time`, which the backtest pauses and drives itself. Shared with
    /// the fill matcher, which is spawned before the builder sets it.
    clock: Arc<std::sync::Mutex<PaperClock>>,
    queue_stats: Arc<QueueStats>,
    /// Next [`RestingOrder::seq`].
    order_seq: AtomicU64,
}

/// Source of the current UTC time for [`PaperVenueClient`].
pub type PaperClock = Arc<dyn Fn() -> chrono::DateTime<Utc> + Send + Sync>;

impl PaperVenueClient {
    /// Creates a new `PaperVenueClient` with default per-venue latency/fee
    /// config (SPEC §2.4/§2.5), subscribing to the given orderbook/trade
    /// broadcast channels (produced by `MarketDataManager`, ARCHITECTURE §3).
    ///
    /// The background fill-matching task is spawned immediately and runs
    /// for the lifetime of the returned client (it holds a clone of the
    /// internal state via `Arc`).
    #[must_use]
    pub fn new(
        venue: Venue,
        orderbook_rx: &broadcast::Receiver<Orderbook>,
        trade_rx: broadcast::Receiver<Trade>,
    ) -> Self {
        Self::with_config(
            venue,
            orderbook_rx,
            trade_rx,
            LatencyConfig::for_venue(venue),
            FeeConfig::for_venue(venue),
        )
    }

    /// Creates a new `PaperVenueClient` with explicit latency/fee config
    /// (loaded from `config.yaml` in production).
    #[must_use]
    pub fn with_config(
        venue: Venue,
        orderbook_rx: &broadcast::Receiver<Orderbook>,
        trade_rx: broadcast::Receiver<Trade>,
        latency: LatencyConfig,
        fees: FeeConfig,
    ) -> Self {
        let (fill_tx, _) = broadcast::channel(FILL_CHANNEL_CAPACITY);

        let client = Self {
            venue,
            latency,
            fees,
            orders: Arc::new(Mutex::new(HashMap::new())),
            fill_tx,
            orderbook_rx_template: orderbook_rx.resubscribe(),
            trade_rx_template: trade_rx.resubscribe(),
            latency_tracker: Arc::new(LatencyTracker::default()),
            book: Arc::new(std::sync::Mutex::new(None)),
            queue_model: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            used_client_ids: Arc::new(std::sync::Mutex::new(HashSet::new())),
            clock: Arc::new(std::sync::Mutex::new(Arc::new(Utc::now) as PaperClock)),
            queue_stats: Arc::new(QueueStats::default()),
            order_seq: AtomicU64::new(0),
        };

        client.spawn_fill_matcher(trade_rx);
        client.spawn_book_tracker(orderbook_rx.resubscribe());
        client
    }

    /// Selects the fill model (default [`FillModel::Optimistic`]).
    #[must_use]
    pub fn with_fill_model(self, model: FillModel) -> Self {
        self.queue_model.store(model == FillModel::Queue, Ordering::Relaxed);
        self
    }

    fn fill_model(&self) -> FillModel {
        if self.queue_model.load(Ordering::Relaxed) {
            FillModel::Queue
        } else {
            FillModel::Optimistic
        }
    }

    /// Best bid / best ask of the latest book.
    fn touch(&self) -> Option<(Decimal, Decimal)> {
        let guard = self.book.lock().ok()?;
        let book = guard.as_ref()?;
        book.best_bid().zip(book.best_ask()).map(|(b, a)| (b.price, a.price))
    }

    /// Rejects a post-only order that would cross the latest book.
    fn check_post_only(&self, side: Side, price: Decimal) -> Result<(), BotError> {
        if let Some((best_bid, best_ask)) = self.touch() {
            let crosses = match side {
                Side::Buy => price >= best_ask,
                Side::Sell => price <= best_bid,
            };
            if crosses {
                return Err(BotError::VenueError {
                    venue: self.venue,
                    message: format!("post-only {side:?} at {price} would cross the book {best_bid}/{best_ask}"),
                });
            }
        }
        Ok(())
    }

    /// Displayed size ahead of a new order at `price` on `side`; `None` when
    /// the book does not show that level (or there is no book yet).
    fn displayed_ahead(&self, side: Side, price: Decimal) -> Option<Decimal> {
        let guard = self.book.lock().ok()?;
        level_size(guard.as_ref()?, side, price)
    }

    /// Replaces the wall clock used for order timestamps and print ages
    /// (backtest).
    #[must_use]
    pub fn with_clock(self, clock: PaperClock) -> Self {
        if let Ok(mut guard) = self.clock.lock() {
            *guard = clock;
        }
        self
    }

    /// Counters of the queue model, readable after the client is boxed.
    #[must_use]
    pub fn queue_stats(&self) -> Arc<QueueStats> {
        Arc::clone(&self.queue_stats)
    }

    /// Spawns the background task that consumes the trade broadcast and
    /// applies the fill model (SPEC §2.3).
    fn spawn_fill_matcher(&self, mut trade_rx: broadcast::Receiver<Trade>) {
        let venue = self.venue;
        let orders = Arc::clone(&self.orders);
        let fill_tx = self.fill_tx.clone();
        let fees = self.fees;
        let fill_seq = Arc::new(AtomicU64::new(0));
        let queue_model = Arc::clone(&self.queue_model);
        let clock = Arc::clone(&self.clock);
        let mut prints = PrintFilter::default();

        tokio::spawn(async move {
            loop {
                match trade_rx.recv().await {
                    Ok(trade) => {
                        if trade.venue != venue {
                            // A single incoming trade can only fill orders on
                            // the venue it printed on (SPEC §2.3).
                            continue;
                        }
                        if !prints.accepts(&trade, read_clock(&clock)) {
                            continue;
                        }
                        let model = if queue_model.load(Ordering::Relaxed) {
                            FillModel::Queue
                        } else {
                            FillModel::Optimistic
                        };
                        process_trade(&orders, &fill_tx, &fees, &fill_seq, &trade, model).await;
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        warn!(
                            venue = %venue,
                            skipped,
                            "PaperVenueClient trade subscriber lagged; some trade prints were \
                             skipped and may not have been matched against resting orders"
                        );
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        debug!(venue = %venue, "trade broadcast closed; fill matcher exiting");
                        break;
                    }
                }
            }
        });
    }

    /// Spawns the task that keeps `book` equal to this venue's latest book
    /// and, in the queue model, moves resting orders up when the displayed
    /// size at their level drops below their queue ahead (cancels ahead).
    fn spawn_book_tracker(&self, mut orderbook_rx: broadcast::Receiver<Orderbook>) {
        let venue = self.venue;
        let book = Arc::clone(&self.book);
        let orders = Arc::clone(&self.orders);
        let queue_model = Arc::clone(&self.queue_model);
        tokio::spawn(async move {
            loop {
                match orderbook_rx.recv().await {
                    Ok(update) if update.venue == venue => {
                        if queue_model.load(Ordering::Relaxed) {
                            let mut guard = orders.lock().await;
                            for order in guard.values_mut().filter(|o| o.state.is_open()) {
                                if let Some(shown) = level_size(&update, order.side, order.price) {
                                    // An unknown queue becomes the whole level.
                                    order.queue_ahead = Some(order.queue_ahead.map_or(shown, |q| q.min(shown)));
                                }
                            }
                        }
                        if let Ok(mut guard) = book.lock() {
                            *guard = Some(update);
                        }
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    /// One cancel round trip for all of `ids`: they travel together and leave
    /// the book together; until then they can still fill. An order still on
    /// its way is cancelled at the same moment, not at once for free: it may
    /// reach the book first. Returns how many had not filled meanwhile.
    async fn cancel_after_latency(&self, ids: &[String]) -> usize {
        let delay = self.latency.effective_cancel_ms();
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        self.latency_tracker.record(delay);
        let mut guard = self.orders.lock().await;
        ids.iter().filter_map(|id| guard.remove(id)).filter(cancellable).count()
    }

    /// Returns a fresh subscription to this venue's orderbook stream
    /// (re-derived from the template receiver passed at construction).
    fn resubscribe_orderbook(&self) -> broadcast::Receiver<Orderbook> {
        self.orderbook_rx_template.resubscribe()
    }

    /// Returns a fresh subscription to this venue's trade stream.
    fn resubscribe_trades(&self) -> broadcast::Receiver<Trade> {
        self.trade_rx_template.resubscribe()
    }
}

/// On the book, or on its way there.
fn cancellable(order: &RestingOrder) -> bool {
    order.state.is_open() || order.state == OrderState::Sent
}

fn read_clock(clock: &std::sync::Mutex<PaperClock>) -> chrono::DateTime<Utc> {
    clock.lock().map_or_else(|_| Utc::now(), |c| c())
}

/// Displayed size at `price` on `side` of `book`: `Some(size)` for a shown
/// level, `Some(0)` when `price` is inside the shown range (or better than
/// the best) but has no level, `None` when it is deeper than the shown depth
/// (unknown) or that side is empty.
fn level_size(book: &Orderbook, side: Side, price: Decimal) -> Option<Decimal> {
    let levels = match side {
        Side::Buy => &book.bids,
        Side::Sell => &book.asks,
    };
    let deepest = levels.last()?;
    let beyond_depth = match side {
        Side::Buy => price < deepest.price,
        Side::Sell => price > deepest.price,
    };
    if beyond_depth {
        return None;
    }
    Some(levels.iter().find(|l| l.price == price).map_or(Decimal::ZERO, |l| l.size))
}

/// Applies the SPEC §2.3 fill model for a single incoming trade against the
/// resting-order map.
///
/// Split out as a free function (rather than a method) so it has no
/// dependency on `&self` beyond the pieces it needs — keeps the lock scope
/// minimal and the function unit-testable in isolation.
async fn process_trade(
    orders: &Arc<Mutex<HashMap<String, RestingOrder>>>,
    fill_tx: &broadcast::Sender<Fill>,
    fees: &FeeConfig,
    fill_seq: &Arc<AtomicU64>,
    trade: &Trade,
    model: FillModel,
) {
    let mut guard = orders.lock().await;

    // Determine which resting side this trade can match against:
    // - aggressor Sell (hit the bid) -> matches our resting Buy (bid)
    // - aggressor Buy  (hit the ask) -> matches our resting Sell (ask)
    let our_side = match trade.side {
        Side::Sell => Side::Buy,
        Side::Buy => Side::Sell,
    };

    let mut remaining_trade_size = trade.size;

    // Collect candidate order ids first to avoid holding a mutable borrow
    // across the match-loop while also needing read access for filtering.
    let mut candidates: Vec<(Decimal, u64, String)> = guard
        .iter()
        .filter(|(_, order)| order.side == our_side && order.state.is_open())
        .filter(|(_, order)| match our_side {
            // resting bid fills if trade.price <= our_bid.price
            Side::Buy => trade.price <= order.price,
            // resting ask fills if trade.price >= our_ask.price
            Side::Sell => trade.price >= order.price,
        })
        .map(|(id, order)| (order.price, order.seq, id.clone()))
        .collect();
    // Price-time priority: best price first, then the older order. Also makes
    // the matching independent of the map's iteration order (reproducible
    // backtests, S3-B01).
    candidates.sort_by(|a, b| match our_side {
        Side::Buy => b.0.cmp(&a.0).then(a.1.cmp(&b.1)),
        Side::Sell => a.0.cmp(&b.0).then(a.1.cmp(&b.1)),
    });
    let candidate_ids: Vec<String> = candidates.into_iter().map(|(_, _, id)| id).collect();

    for order_id in candidate_ids {
        if remaining_trade_size.is_zero() {
            break;
        }

        let Some(order) = guard.get_mut(&order_id) else {
            continue;
        };

        // Queue model: a print through our price means our level was taken
        // out (by earlier prints of the sweep): fill all of us, without using
        // this print's size. A print at our price eats the queue ahead first.
        let through = match our_side {
            Side::Buy => trade.price < order.price,
            Side::Sell => trade.price > order.price,
        };
        let fill_size = if model == FillModel::Queue && through {
            order.remaining_size
        } else {
            if model == FillModel::Queue {
                // Unknown queue: we cannot claim to be next in line.
                let Some(ahead) = order.queue_ahead else { continue };
                let eaten = ahead.min(remaining_trade_size);
                order.queue_ahead = Some(ahead - eaten);
                remaining_trade_size -= eaten;
            }
            let size = remaining_trade_size.min(order.remaining_size);
            remaining_trade_size -= size;
            size
        };
        if fill_size.is_zero() {
            continue;
        }

        order.remaining_size -= fill_size;

        order.state = if order.remaining_size.is_zero() {
            OrderState::Filled
        } else {
            OrderState::PartiallyFilled
        };

        let fee = fill_size * order.price * crate::math::bps_to_fraction(fees.maker_fee_bps);

        let fill = Fill {
            fill_id: Uuid::new_v4().to_string(),
            venue: trade.venue,
            // Fill side = our resting order's side (the side that gets
            // executed), not the aggressor's side.
            side: order.side,
            size: fill_size,
            // Fill price = our quoted price, not the trade's print price
            // (SPEC §2.3 — we're the passive side).
            price: order.price,
            fee,
            pnl: None,
            order_id: order.order_id.clone(),
            timestamp: trade.timestamp,
            mid_at_quote: None,
            mid_at_fill: None,
        };

        fill_seq.fetch_add(1, Ordering::Relaxed);

        debug!(
            order_id = %fill.order_id,
            side = ?fill.side,
            size = %fill.size,
            price = %fill.price,
            state = ?order.state,
            "paper fill"
        );

        // Best-effort broadcast: if there are no subscribers yet this
        // returns an error that we deliberately ignore — the resting-order
        // state above has already been updated, which is the source of
        // truth for subsequent fills/cancels.
        let _ = fill_tx.send(fill);
    }
}

#[async_trait]
impl VenueClient for PaperVenueClient {
    #[instrument(skip(self), fields(venue = %self.venue))]
    async fn place_limit_order(
        &self,
        client_order_id: Uuid,
        side: Side,
        size: Decimal,
        price: Decimal,
        post_only: bool,
    ) -> Result<String, BotError> {
        if !post_only {
            // §5.5 / SPEC §2.6: post-only is the only order type in MVP.
            return Err(BotError::VenueError {
                venue: self.venue,
                message: "PaperVenueClient only supports post_only orders in MVP".into(),
            });
        }
        if size <= Decimal::ZERO || price <= Decimal::ZERO {
            return Err(BotError::VenueError {
                venue: self.venue,
                message: format!("invalid order: size={size}, price={price}"),
            });
        }

        // A post-only order that would take liquidity is rejected, as on a
        // real venue (R-05). Unknown book: nothing to compare against. The
        // queue model checks again on arrival, after the latency.
        self.check_post_only(side, price)?;

        let fresh = self
            .used_client_ids
            .lock()
            .map_or(false, |mut ids| ids.insert(client_order_id));
        if !fresh {
            return Err(BotError::VenueError {
                venue: self.venue,
                message: format!("duplicate client_order_id {client_order_id}"),
            });
        }

        let order_id = Uuid::new_v4().to_string();
        let now = read_clock(&self.clock);
        let seq = self.order_seq.fetch_add(1, Ordering::Relaxed);

        // CREATED -> SENT: insert immediately in SENT state.
        {
            let mut guard = self.orders.lock().await;
            guard.insert(
                order_id.clone(),
                RestingOrder {
                    order_id: order_id.clone(),
                    side,
                    price,
                    original_size: size,
                    remaining_size: size,
                    state: OrderState::Sent,
                    created_at: now,
                    seq,
                    queue_ahead: Some(Decimal::ZERO),
                },
            );
        }

        // Simulated placement latency: SENT -> ACK.
        let delay = self.latency.effective_placement_ms();
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        self.latency_tracker.record(delay);

        let queue = self.fill_model() == FillModel::Queue;
        if queue {
            if let Err(e) = self.check_post_only(side, price) {
                self.orders.lock().await.remove(&order_id);
                return Err(e);
            }
        }
        {
            let ahead = if queue { self.displayed_ahead(side, price) } else { Some(Decimal::ZERO) };
            let mut guard = self.orders.lock().await;
            if let Some(order) = guard.get_mut(&order_id) {
                // Could have been cancelled while waiting for ACK (cancel
                // path removes from map directly for pre-ACK orders), but
                // guard against a race by only transitioning if still SENT.
                if order.state == OrderState::Sent {
                    order.state = OrderState::Ack;
                    // Queue model: join the back of the displayed size.
                    order.queue_ahead = ahead;
                    self.queue_stats.orders.fetch_add(1, Ordering::Relaxed);
                    if ahead.is_none() {
                        self.queue_stats.unknown_depth.fetch_add(1, Ordering::Relaxed);
                    }
                }
            } else {
                // The cancel overtook the placement (cancel latency shorter
                // than what was left of ours): never rested. Treat as a
                // successful placement; the cancel resolved separately.
                debug!(order_id = %order_id, "order cancelled before ACK");
            }
        }

        Ok(order_id)
    }

    #[instrument(skip(self), fields(venue = %self.venue))]
    async fn cancel_order(&self, order_id: &str) -> Result<(), BotError> {
        // Terminal (Filled/Cancelled) or unknown id: nothing to cancel.
        if !self.orders.lock().await.get(order_id).is_some_and(cancellable) {
            return Err(BotError::OrderNotFound { venue: self.venue, order_id: order_id.to_string() });
        }
        self.cancel_after_latency(&[order_id.to_string()]).await;
        Ok(())
    }

    #[instrument(skip(self), fields(venue = %self.venue))]
    async fn cancel_all(&self) -> Result<usize, BotError> {
        // The set is fixed now: orders sent later are not touched.
        let ids: Vec<String> =
            self.orders.lock().await.values().filter(|o| cancellable(o)).map(|o| o.order_id.clone()).collect();
        if ids.is_empty() {
            return Ok(0);
        }
        Ok(self.cancel_after_latency(&ids).await)
    }

    async fn get_open_orders(&self) -> Result<Vec<OpenOrder>, BotError> {
        let guard = self.orders.lock().await;
        Ok(guard
            .values()
            .filter(|o| o.state.is_open())
            .map(|o| o.to_open_order(self.venue))
            .collect())
    }

    fn subscribe_orderbook(&self) -> broadcast::Receiver<Orderbook> {
        self.resubscribe_orderbook()
    }

    fn subscribe_trades(&self) -> broadcast::Receiver<Trade> {
        self.resubscribe_trades()
    }

    fn subscribe_fills(&self) -> broadcast::Receiver<Fill> {
        self.fill_tx.subscribe()
    }

    fn name(&self) -> Venue {
        self.venue
    }

    /// The simulated venue keeps send order (one latency per command kind).
    fn pipelined(&self) -> bool {
        true
    }

    fn latency_p50_ms(&self) -> f64 {
        self.latency_tracker.p50_ms()
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use rust_decimal_macros::dec;
    use tokio::sync::broadcast;

    use super::*;

    fn make_trade(venue: Venue, side: Side, price: Decimal, qty: Decimal) -> Trade {
        Trade {
            trade_id: Uuid::new_v4().to_string(),
            venue,
            side,
            size: qty,
            price,
            timestamp: Utc::now(),
            is_our_fill: false,
        }
    }

    fn make_client(venue: Venue) -> (PaperVenueClient, broadcast::Sender<Orderbook>, broadcast::Sender<Trade>) {
        let (ob_tx, ob_rx) = broadcast::channel(16);
        let (trade_tx, trade_rx) = broadcast::channel(16);
        let client = PaperVenueClient::new(venue, &ob_rx, trade_rx);
        (client, ob_tx, trade_tx)
    }

    fn make_book(venue: Venue, bid: Decimal, ask: Decimal) -> Orderbook {
        Orderbook {
            venue,
            bids: vec![crate::types::Level::new(bid, dec!(1))],
            asks: vec![crate::types::Level::new(ask, dec!(1))],
            timestamp: Utc::now(),
            sequence: 1,
        }
    }

    #[tokio::test]
    async fn crossing_post_only_orders_are_rejected_like_a_real_venue() {
        let (client, ob_tx, _trade_tx) = make_client(Venue::Binance);
        ob_tx.send(make_book(Venue::Binance, dec!(1999), dec!(2001))).unwrap();
        // another venue's book must not matter
        ob_tx.send(make_book(Venue::Kraken, dec!(1), dec!(2))).unwrap();
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }

        // buy at/through the best ask and sell at/through the best bid cross
        assert!(client.place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(1), dec!(2001), true).await.is_err());
        assert!(client.place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(1), dec!(2005), true).await.is_err());
        assert!(client.place_limit_order(uuid::Uuid::new_v4(), Side::Sell, dec!(1), dec!(1999), true).await.is_err());
        assert!(client.place_limit_order(uuid::Uuid::new_v4(), Side::Sell, dec!(1), dec!(1990), true).await.is_err());
        assert!(client.get_open_orders().await.unwrap().is_empty());

        // resting orders just inside the touch are accepted
        assert!(client.place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(1), dec!(2000.99), true).await.is_ok());
        assert!(client.place_limit_order(uuid::Uuid::new_v4(), Side::Sell, dec!(1), dec!(1999.01), true).await.is_ok());
        assert_eq!(client.get_open_orders().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn should_stamp_orders_with_injected_clock_when_clock_set() {
        let (client, _ob_tx, _trade_tx) = make_client(Venue::Binance);
        let at = chrono::DateTime::parse_from_rfc3339("2026-11-26T10:00:00Z").unwrap().with_timezone(&Utc);
        let client = client.with_clock(Arc::new(move || at));
        client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(1), dec!(2000), true).await.expect("place");
        let open = client.get_open_orders().await.unwrap();
        assert_eq!(open[0].created_at, at);
    }

    #[tokio::test]
    async fn should_fill_best_price_then_oldest_first_when_a_print_reaches_several_bids() {
        let (client, _ob_tx, trade_tx) = make_client(Venue::Binance);
        let mut fill_rx = client.subscribe_fills();
        let place = |price: Decimal| client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(1), price, true);
        let old_low = place(dec!(1999)).await.unwrap();
        let high = place(dec!(2000)).await.unwrap();
        let new_low = place(dec!(1999)).await.unwrap();
        // 2.5 sold through all three: the 2000 bid, then the older 1999 bid.
        trade_tx.send(make_trade(Venue::Binance, Side::Sell, dec!(1998), dec!(2.5))).unwrap();
        let order: Vec<(String, Decimal)> = [
            fill_rx.recv().await.unwrap(),
            fill_rx.recv().await.unwrap(),
            fill_rx.recv().await.unwrap(),
        ]
        .into_iter()
        .map(|f| (f.order_id, f.size))
        .collect();
        assert_eq!(order, vec![(high, dec!(1)), (old_low, dec!(1)), (new_low, dec!(0.5))]);
    }

    #[tokio::test]
    async fn should_reject_duplicate_client_order_id_when_reused() {
        let (client, _ob_tx, _trade_tx) = make_client(Venue::Binance);
        let id = Uuid::new_v4();
        client.place_limit_order(id, Side::Buy, dec!(1), dec!(2000), true).await.expect("first");
        let err = client
            .place_limit_order(id, Side::Buy, dec!(1), dec!(2000), true)
            .await
            .expect_err("duplicate must be rejected");
        assert!(err.to_string().contains("duplicate client_order_id"), "{err}");
        assert_eq!(client.get_open_orders().await.unwrap().len(), 1);
        // A different id is still fine.
        client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(1), dec!(2000), true).await.expect("fresh id");
    }

    #[tokio::test]
    async fn resting_bid_fills_on_sell_print_at_or_below_bid() {
        let (client, _ob_tx, trade_tx) = make_client(Venue::Binance);
        let mut fill_rx = client.subscribe_fills();

        let order_id = client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(1.0), dec!(2978.40), true)
            .await
            .expect("place order");

        // Aggressor sells (hits the bid) at our bid price.
        trade_tx
            .send(make_trade(Venue::Binance, Side::Sell, dec!(2978.40), dec!(0.5)))
            .unwrap();

        let fill = fill_rx.recv().await.expect("fill");
        assert_eq!(fill.order_id, order_id);
        assert_eq!(fill.side, Side::Buy);
        assert_eq!(fill.size, dec!(0.5));
        assert_eq!(fill.price, dec!(2978.40)); // our quoted price, not trade price

        let open = client.get_open_orders().await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].remaining_size, dec!(0.5));
        assert_eq!(open[0].state, OrderState::PartiallyFilled);
    }

    #[tokio::test]
    async fn resting_ask_fills_on_buy_print_at_or_above_ask() {
        let (client, _ob_tx, trade_tx) = make_client(Venue::Coinbase);
        let mut fill_rx = client.subscribe_fills();

        let order_id = client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Sell, dec!(1.0), dec!(2980.10), true)
            .await
            .expect("place order");

        // Aggressor buys (hits the ask) above our ask price.
        trade_tx
            .send(make_trade(Venue::Coinbase, Side::Buy, dec!(2981.00), dec!(1.0)))
            .unwrap();

        let fill = fill_rx.recv().await.expect("fill");
        assert_eq!(fill.order_id, order_id);
        assert_eq!(fill.side, Side::Sell);
        assert_eq!(fill.size, dec!(1.0));
        assert_eq!(fill.price, dec!(2980.10));

        let open = client.get_open_orders().await.unwrap();
        assert!(open.is_empty(), "order should be fully filled and removed from open set");
    }

    #[tokio::test]
    async fn partial_fill_reduces_remaining_size_and_stays_resting() {
        let (client, _ob_tx, trade_tx) = make_client(Venue::Kraken);
        let mut fill_rx = client.subscribe_fills();

        client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(2.0), dec!(2978.00), true)
            .await
            .expect("place order");

        trade_tx
            .send(make_trade(Venue::Kraken, Side::Sell, dec!(2977.50), dec!(0.3)))
            .unwrap();
        let fill1 = fill_rx.recv().await.unwrap();
        assert_eq!(fill1.size, dec!(0.3));

        trade_tx
            .send(make_trade(Venue::Kraken, Side::Sell, dec!(2978.00), dec!(0.7)))
            .unwrap();
        let fill2 = fill_rx.recv().await.unwrap();
        assert_eq!(fill2.size, dec!(0.7));

        let open = client.get_open_orders().await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].remaining_size, dec!(1.0));
        assert_eq!(open[0].state, OrderState::PartiallyFilled);
    }

    #[tokio::test]
    async fn trade_above_bid_does_not_fill() {
        let (client, _ob_tx, trade_tx) = make_client(Venue::Binance);
        let mut fill_rx = client.subscribe_fills();

        client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(1.0), dec!(2978.40), true)
            .await
            .expect("place order");

        // Sell print above our bid price -> no fill.
        trade_tx
            .send(make_trade(Venue::Binance, Side::Sell, dec!(2978.50), dec!(0.5)))
            .unwrap();

        // Give the matcher task a moment to (not) process.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(fill_rx.try_recv().is_err());

        let open = client.get_open_orders().await.unwrap();
        assert_eq!(open[0].remaining_size, dec!(1.0));
    }

    #[tokio::test]
    async fn cross_venue_trade_does_not_fill() {
        let (client, _ob_tx, trade_tx) = make_client(Venue::Binance);
        let mut fill_rx = client.subscribe_fills();

        client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(1.0), dec!(2978.40), true)
            .await
            .expect("place order");

        // Trade prints on a different venue.
        trade_tx
            .send(make_trade(Venue::Kraken, Side::Sell, dec!(2978.40), dec!(0.5)))
            .unwrap();

        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(fill_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn cancel_before_ack_has_no_fill_risk() {
        // Use Kraken (20ms placement latency) so we can cancel mid-ACK-wait.
        let (ob_tx, ob_rx) = broadcast::channel(16);
        let (trade_tx, trade_rx) = broadcast::channel(16);
        let client = Arc::new(PaperVenueClient::new(Venue::Kraken, &ob_rx, trade_rx));
        let _ = ob_tx;

        let client_clone = Arc::clone(&client);
        let place_handle = tokio::spawn(async move {
            client_clone
                .place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(1.0), dec!(2978.40), true)
                .await
        });

        // Give place_limit_order a moment to insert the SENT order, then
        // immediately fire a matching trade — should not fill since the
        // order is not yet ACK.
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        trade_tx
            .send(make_trade(Venue::Kraken, Side::Sell, dec!(2978.40), dec!(1.0)))
            .unwrap();

        let order_id = place_handle.await.unwrap().expect("place order");

        // After ACK, order should be resting with full remaining size
        // (the trade printed before ACK, so SPEC's fill model — which only
        // matches ACKed orders — should not have filled it).
        let open = client.get_open_orders().await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].order_id, order_id);
        assert_eq!(open[0].remaining_size, dec!(1.0));
    }

    #[tokio::test]
    async fn fee_math_applies_maker_fee_bps() {
        let (client, _ob_tx, trade_tx) = make_client(Venue::Kraken); // 1.6 bps
        let mut fill_rx = client.subscribe_fills();

        client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Sell, dec!(1.0), dec!(2000), true)
            .await
            .expect("place order");

        trade_tx
            .send(make_trade(Venue::Kraken, Side::Buy, dec!(2000), dec!(1.0)))
            .unwrap();

        let fill = fill_rx.recv().await.unwrap();
        // fee = 1.0 * 2000 * (1.6 / 10000) = 0.32
        assert_eq!(fill.fee, dec!(0.32));
    }

    #[tokio::test]
    async fn binance_zero_maker_fee() {
        let (client, _ob_tx, trade_tx) = make_client(Venue::Binance);
        let mut fill_rx = client.subscribe_fills();

        client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(1.0), dec!(2000), true)
            .await
            .expect("place order");

        trade_tx
            .send(make_trade(Venue::Binance, Side::Sell, dec!(2000), dec!(1.0)))
            .unwrap();

        let fill = fill_rx.recv().await.unwrap();
        assert_eq!(fill.fee, dec!(0));
    }

    #[tokio::test]
    async fn non_post_only_order_rejected() {
        let (client, _ob_tx, _trade_tx) = make_client(Venue::Binance);
        let result = client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(1.0), dec!(2000), false)
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn cancel_all_cancels_open_orders() {
        let (client, _ob_tx, _trade_tx) = make_client(Venue::Binance);

        client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(1.0), dec!(2000), true)
            .await
            .unwrap();
        client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Sell, dec!(1.0), dec!(2010), true)
            .await
            .unwrap();

        let cancelled = client.cancel_all().await.unwrap();
        assert_eq!(cancelled, 2);

        let open = client.get_open_orders().await.unwrap();
        assert!(open.is_empty());
    }

    #[tokio::test]
    async fn latency_p50_reflects_configured_placement_latency() {
        let (client, _ob_tx, _trade_tx) = make_client(Venue::Coinbase); // 12ms
        client
            .place_limit_order(uuid::Uuid::new_v4(), Side::Buy, dec!(1.0), dec!(2000), true)
            .await
            .unwrap();

        assert!((client.latency_p50_ms() - 12.0).abs() < f64::EPSILON);
    }

    fn book_levels(venue: Venue, bids: &[(Decimal, Decimal)], asks: &[(Decimal, Decimal)]) -> Orderbook {
        let lv = |v: &[(Decimal, Decimal)]| v.iter().map(|&(p, q)| crate::types::Level::new(p, q)).collect();
        Orderbook { venue, bids: lv(bids), asks: lv(asks), timestamp: Utc::now(), sequence: 1 }
    }

    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    /// Queue-model client with a two-level book: bids 2000 x 3, 1999 x 5;
    /// asks 2001 x 2, 2002 x 4.
    async fn queue_client() -> (PaperVenueClient, broadcast::Sender<Orderbook>, broadcast::Sender<Trade>) {
        let (client, ob_tx, trade_tx) = make_client(Venue::Binance);
        let client = client.with_fill_model(FillModel::Queue);
        ob_tx
            .send(book_levels(
                Venue::Binance,
                &[(dec!(2000), dec!(3)), (dec!(1999), dec!(5))],
                &[(dec!(2001), dec!(2)), (dec!(2002), dec!(4))],
            ))
            .unwrap();
        settle().await;
        (client, ob_tx, trade_tx)
    }

    #[tokio::test]
    async fn queue_model_fills_only_after_the_displayed_queue_ahead_is_traded() {
        let (client, _ob_tx, trade_tx) = queue_client().await;
        let mut fill_rx = client.subscribe_fills();
        let id = client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(1), dec!(2000), true).await.unwrap();
        // 2 of the 3 ahead are traded: no fill.
        trade_tx.send(make_trade(Venue::Binance, Side::Sell, dec!(2000), dec!(2))).unwrap();
        settle().await;
        assert!(fill_rx.try_recv().is_err());
        // 1.5 more: 1 eats the rest of the queue, 0.5 fills us.
        trade_tx.send(make_trade(Venue::Binance, Side::Sell, dec!(2000), dec!(1.5))).unwrap();
        let fill = fill_rx.recv().await.unwrap();
        assert_eq!((fill.order_id.as_str(), fill.size), (id.as_str(), dec!(0.5)));
        let open = client.get_open_orders().await.unwrap();
        assert_eq!(open[0].remaining_size, dec!(0.5));
    }

    #[tokio::test]
    async fn queue_model_fills_everything_when_a_print_goes_through_our_price() {
        let (client, _ob_tx, trade_tx) = queue_client().await;
        let mut fill_rx = client.subscribe_fills();
        client.place_limit_order(Uuid::new_v4(), Side::Sell, dec!(1), dec!(2001), true).await.unwrap();
        // A tiny print above our ask: the 2001 level is gone, we are filled.
        trade_tx.send(make_trade(Venue::Binance, Side::Buy, dec!(2002), dec!(0.01))).unwrap();
        let fill = fill_rx.recv().await.unwrap();
        assert_eq!(fill.size, dec!(1));
        assert!(client.get_open_orders().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn queue_model_moves_up_when_the_level_shrinks_by_cancels() {
        let (client, ob_tx, trade_tx) = queue_client().await;
        let mut fill_rx = client.subscribe_fills();
        client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(1), dec!(2000), true).await.unwrap();
        // Level 2000 drops from 3 to 0.5 without trades: queue ahead = 0.5.
        ob_tx
            .send(book_levels(Venue::Binance, &[(dec!(2000), dec!(0.5))], &[(dec!(2001), dec!(2))]))
            .unwrap();
        settle().await;
        // A level that grows again does not push us back.
        ob_tx
            .send(book_levels(Venue::Binance, &[(dec!(2000), dec!(9))], &[(dec!(2001), dec!(2))]))
            .unwrap();
        settle().await;
        trade_tx.send(make_trade(Venue::Binance, Side::Sell, dec!(2000), dec!(1))).unwrap();
        let fill = fill_rx.recv().await.unwrap();
        assert_eq!(fill.size, dec!(0.5));
    }

    #[tokio::test]
    async fn queue_model_is_first_at_a_new_better_price_level() {
        let (client, _ob_tx, trade_tx) = queue_client().await;
        let mut fill_rx = client.subscribe_fills();
        // 2000.5 improves the bid: no displayed size ahead.
        client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(1), dec!(2000.5), true).await.unwrap();
        trade_tx.send(make_trade(Venue::Binance, Side::Sell, dec!(2000.5), dec!(0.4))).unwrap();
        assert_eq!(fill_rx.recv().await.unwrap().size, dec!(0.4));
    }

    #[tokio::test]
    async fn queue_model_rejects_a_post_only_order_that_crosses_on_arrival() {
        let (client, ob_tx, _trade_tx) = queue_client().await;
        let client = PaperVenueClient { latency: LatencyConfig { placement_ms: 30, cancel_ms: 5, market_data_ms: 20 }, ..client };
        let place = client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(1), dec!(2000.5), true);
        let moved = async {
            settle().await;
            // While the order travels, the ask drops to our price.
            ob_tx.send(book_levels(Venue::Binance, &[(dec!(2000), dec!(1))], &[(dec!(2000.5), dec!(1))])).unwrap();
        };
        let (res, ()) = tokio::join!(place, moved);
        assert!(res.is_err(), "post-only must be rejected on arrival");
        assert!(client.get_open_orders().await.unwrap().is_empty());
        assert!((client.latency_p50_ms() - 50.0).abs() < f64::EPSILON, "md latency adds to placement");
    }

    #[test]
    fn level_size_tells_shown_missing_and_unknown_levels_apart() {
        let book = book_levels(Venue::Binance, &[(dec!(10), dec!(1)), (dec!(8), dec!(2))], &[(dec!(11), dec!(3))]);
        assert_eq!(level_size(&book, Side::Buy, dec!(10)), Some(dec!(1)));
        assert_eq!(level_size(&book, Side::Buy, dec!(9)), Some(dec!(0)));
        assert_eq!(level_size(&book, Side::Buy, dec!(10.5)), Some(dec!(0)));
        assert_eq!(level_size(&book, Side::Buy, dec!(7)), None);
        assert_eq!(level_size(&book, Side::Sell, dec!(12)), None);
        assert_eq!(FillModel::parse(" Queue ").unwrap(), FillModel::Queue);
        assert!(FillModel::parse("fifo").is_err());
    }

    #[tokio::test]
    async fn queue_model_does_not_fill_at_our_price_while_the_queue_is_unknown() {
        let (client, ob_tx, trade_tx) = queue_client().await;
        let mut fill_rx = client.subscribe_fills();
        // 1998 is below the shown book (2000, 1999).
        client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(1), dec!(1998), true).await.unwrap();
        trade_tx.send(make_trade(Venue::Binance, Side::Sell, dec!(1998), dec!(0.3))).unwrap();
        settle().await;
        assert!(fill_rx.try_recv().is_err(), "unknown queue is not an empty queue");
        // The level comes into view with 4: we join its back.
        ob_tx
            .send(book_levels(Venue::Binance, &[(dec!(1998), dec!(4)), (dec!(1997), dec!(1))], &[(dec!(2001), dec!(2))]))
            .unwrap();
        settle().await;
        trade_tx.send(make_trade(Venue::Binance, Side::Sell, dec!(1998), dec!(4.25))).unwrap();
        assert_eq!(fill_rx.recv().await.unwrap().size, dec!(0.25));
        let stats = client.queue_stats();
        assert_eq!((stats.orders.load(Ordering::Relaxed), stats.unknown_depth.load(Ordering::Relaxed)), (1, 1));
    }

    #[tokio::test]
    async fn queue_model_fills_an_unknown_queue_when_a_print_goes_through() {
        let (client, _ob_tx, trade_tx) = queue_client().await;
        let mut fill_rx = client.subscribe_fills();
        client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(1), dec!(1998), true).await.unwrap();
        trade_tx.send(make_trade(Venue::Binance, Side::Sell, dec!(1997), dec!(0.1))).unwrap();
        assert_eq!(fill_rx.recv().await.unwrap().size, dec!(1), "the level is gone");
    }

    #[tokio::test]
    async fn repeated_and_late_prints_fill_nothing() {
        let (client, _ob_tx, trade_tx) = make_client(Venue::Coinbase);
        let mut fill_rx = client.subscribe_fills();
        client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(5), dec!(2000), true).await.unwrap();
        let print = make_trade(Venue::Coinbase, Side::Sell, dec!(2000), dec!(1));
        trade_tx.send(print.clone()).unwrap();
        assert_eq!(fill_rx.recv().await.unwrap().size, dec!(1));
        trade_tx.send(print).unwrap();
        let mut late = make_trade(Venue::Coinbase, Side::Sell, dec!(2000), dec!(1));
        late.timestamp = Utc::now() - chrono::Duration::seconds(60);
        trade_tx.send(late).unwrap();
        settle().await;
        assert!(fill_rx.try_recv().is_err(), "a re-sent or an old print was matched");
        trade_tx.send(make_trade(Venue::Coinbase, Side::Sell, dec!(2000), dec!(1))).unwrap();
        assert_eq!(fill_rx.recv().await.unwrap().size, dec!(1), "a fresh print still fills");
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_all_takes_one_round_trip_and_spares_later_orders() {
        let (client, _ob_tx, _trade_tx) = make_client(Venue::Binance);
        let client = PaperVenueClient { latency: LatencyConfig { placement_ms: 80, cancel_ms: 80, market_data_ms: 80 }, ..client };
        for (side, price) in [(Side::Buy, dec!(1999)), (Side::Sell, dec!(2001))] {
            client.place_limit_order(Uuid::new_v4(), side, dec!(1), price, true).await.unwrap();
        }
        let start = tokio::time::Instant::now();
        let (n, new) = tokio::join!(
            client.cancel_all(),
            client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(1), dec!(1998), true)
        );
        assert_eq!(n.unwrap(), 2);
        assert!(start.elapsed() <= std::time::Duration::from_millis(165), "{:?}", start.elapsed());
        let open = client.get_open_orders().await.unwrap();
        assert_eq!(open.iter().map(|o| &o.order_id).collect::<Vec<_>>(), vec![&new.unwrap()]);
    }
}
