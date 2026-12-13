//! Latency baseline of the hot path (LAT-03): parse, book update, quote decision, risk check, and the four in a row.
//!
//! `cargo bench -p bot_core --bench hot_path [-- <filter>]`. Criterion reports the mean; the `tail` lines give p50 / p99 of
//! single calls. Results and their conditions: `docs/LATENCY_PLAN.md`. Frames are synthetic, settings are `config/config.yaml`
//! (the live bot's), with `event_driven` on for the book-event cases. No network, no database, no async runtime.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bot_core::config::{MarketDataConfig, QuotingConfig, RiskConfig, SignalsConfig};
use bot_core::platform::connectors::binance_depth::{parse_diff, DepthDiff};
use bot_core::quoting::{
    EventRequoteSettings, LeadPullSettings, LeadSettings, QuoteAction, QuotingCore, QuotingEngineConfig, ToxicitySettings,
};
use bot_core::risk::{KillSwitch, RiskLimitsConfig, RiskManager};
use chrono::{DateTime, Utc};
use criterion::{criterion_group, criterion_main, Criterion};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::types::{Fill, OrderCmd, Orderbook, PlaceOrderCmd, RunMode, Side, Trade, Venue, VenueStatus};
use uuid::Uuid;

#[path = "support/binance_spot.rs"]
mod binance_spot;
#[path = "support/data.rs"]
mod data;
#[path = "support/measure.rs"]
mod measure;

use binance_spot::{parse_depth, parse_trade, Diff, SpotBook};
use data::{Wire, RING};
use measure::{measure, Case};

/// Simulated time between two requotes: far enough apart for the order budget (45 per 10 s).
const REQUOTE_STEP_MS: i64 = 1_000;
/// Touch move of a requoting tick: 30 ticks of 0.01 at 2000 = 1.5 bps.
const REQUOTE_SHIFT: i64 = 30;
/// Changed levels per side of a small and a large diff.
const SMALL: usize = 20;
const LARGE: usize = 100;

fn at(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_796_597_000_000 + ms).expect("valid time")
}

/// Round-robin over a ring.
struct Ring<T> {
    items: Vec<T>,
    next: usize,
}

impl<T> Ring<T> {
    fn new(items: Vec<T>) -> Self {
        Self { items, next: 0 }
    }

    fn index(&mut self) -> usize {
        let i = self.next;
        self.next = (i + 1) % self.items.len();
        i
    }
}

// ---- control ----

struct Clock;

impl Case for Clock {
    type In = ();
    type Out = ();
    fn setup(&mut self) {}
    fn run(&mut self, (): ()) {}
}

// ---- parse ----

struct ParseDepth(Ring<String>);

impl Case for ParseDepth {
    type In = usize;
    type Out = Diff;
    fn setup(&mut self) -> usize {
        self.0.index()
    }
    fn run(&mut self, i: usize) -> Diff {
        parse_depth(&self.0.items[i])
    }
}

struct ParsePlatform(Ring<String>);

impl Case for ParsePlatform {
    type In = usize;
    type Out = DepthDiff;
    fn setup(&mut self) -> usize {
        self.0.index()
    }
    fn run(&mut self, i: usize) -> DepthDiff {
        parse_diff(&self.0.items[i]).expect("depth frame")
    }
}

struct ParseTrade;

impl Case for ParseTrade {
    type In = &'static str;
    type Out = Trade;
    fn setup(&mut self) -> &'static str {
        data::TRADE
    }
    fn run(&mut self, text: &'static str) -> Trade {
        parse_trade(text)
    }
}

// ---- book ----

fn spot_diffs(per_side: usize, shift: i64) -> Ring<Diff> {
    Ring::new(data::diffs(Wire::Spot, per_side, shift).iter().map(|t| parse_depth(t)).collect())
}

fn seeded() -> SpotBook {
    SpotBook::seeded(&parse_depth(&data::snapshot()))
}

/// Applies one parsed diff (the text-to-decimal step of the levels happens here).
struct BookApply {
    book: SpotBook,
    diffs: Ring<Diff>,
}

impl Case for BookApply {
    type In = usize;
    type Out = ();
    fn setup(&mut self) -> usize {
        self.diffs.index()
    }
    fn run(&mut self, i: usize) {
        self.book.apply(&self.diffs.items[i]);
    }
}

/// Builds the 200-level book sent to the bus after every diff.
struct BookPublish(SpotBook);

impl Case for BookPublish {
    type In = ();
    type Out = Orderbook;
    fn setup(&mut self) {}
    fn run(&mut self, (): ()) -> Orderbook {
        self.0.publish()
    }
}

/// What each subscriber of the bus pays per book.
struct BookClone(Orderbook);

impl Case for BookClone {
    type In = ();
    type Out = Orderbook;
    fn setup(&mut self) {}
    fn run(&mut self, (): ()) -> Orderbook {
        self.0.clone()
    }
}

// ---- settings ----

struct Settings {
    quoting: QuotingConfig,
    risk: RiskConfig,
    market_data: MarketDataConfig,
    signals: SignalsConfig,
}

fn settings() -> Settings {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config/config.yaml");
    let raw = config::Config::builder().add_source(config::File::with_name(path)).build().expect("config.yaml");
    Settings {
        quoting: raw.get("quoting").expect("quoting"),
        risk: raw.get("risk").expect("risk"),
        market_data: raw.get("market_data").expect("market_data"),
        signals: raw.get("signals").expect("signals"),
    }
}

/// Same chain as `supervisor::build_quoting_engine`, on the core, with the event path on.
fn quoting_core(s: &Settings) -> QuotingCore {
    let q = &s.quoting;
    let pull = &q.lead_pull;
    let mut id = 0_u128;
    QuotingCore::new(
        QuotingEngineConfig {
            quoting: q.into(),
            capital_usd: s.risk.capital_usd,
            max_position_pct: s.risk.max_position_pct,
            stale_threshold_ms: s.market_data.stale_threshold_ms,
        },
        at(0),
        move || {
            id += 1;
            Uuid::from_u128(id)
        },
    )
    .with_touch_margin_ticks(q.touch_margin_ticks)
    .with_inventory_age(q.inventory_age_secs, q.inventory_age_min_frac)
    .with_venue_spread_offsets(q.venue_spread_offset_bps.clone())
    .with_event_requote(EventRequoteSettings {
        enabled: true,
        min_requote_ms: q.min_requote_ms,
        max_orders_per_window: s.risk.max_orders_per_window,
        window_ms: i64::try_from(s.risk.order_rate_window_secs * 1_000).expect("small"),
    })
    .with_price_collar_bps(s.risk.price_collar_bps)
    .with_max_venue_divergence_bps(s.market_data.max_venue_divergence_bps)
    .with_lead(LeadSettings {
        fair_value: q.lead_fair_value,
        basis_halflife_s: q.basis_halflife_s,
        pull: LeadPullSettings {
            enabled: pull.enabled,
            move_bps: pull.pull_move_bps,
            window_ms: i64::try_from(pull.pull_window_ms).expect("small"),
            catchup_bps: pull.pull_catchup_bps,
            max_ms: i64::try_from(pull.pull_max_ms).expect("small"),
        },
    })
    .with_avellaneda(q.as_settings())
    .with_fair_value(q.into())
    .with_toxicity(ToxicitySettings::from_config(&q.toxicity, &s.signals))
}

// ---- quote decision ----

/// The published books of one ring, in order, plus the seed book.
fn books() -> (Orderbook, Ring<Orderbook>) {
    let mut book = seeded();
    let seed = book.publish();
    let diffs = spot_diffs(LARGE, REQUOTE_SHIFT);
    let ring = diffs.items.iter().map(|d| {
        book.apply(d);
        book.publish()
    });
    (seed, Ring::new(ring.collect()))
}

/// The same market on another venue, 20 levels as Coinbase and Kraken send.
fn peer(book: &Orderbook, venue: Venue, now: DateTime<Utc>) -> Orderbook {
    Orderbook {
        venue,
        bids: book.bids.iter().take(20).copied().collect(),
        asks: book.asks.iter().take(20).copied().collect(),
        timestamp: now,
        sequence: book.sequence,
    }
}

fn stamped(book: &Orderbook, now: DateTime<Utc>) -> Orderbook {
    Orderbook { timestamp: now, ..book.clone() }
}

/// A core that already rests quotes on every venue at the seed book.
fn quoting_everywhere(seed: &Orderbook) -> QuotingCore {
    let mut core = quoting_core(&settings());
    for venue in [Venue::Coinbase, Venue::Kraken] {
        core.on_orderbook(peer(seed, venue, at(0)));
    }
    core.on_orderbook(stamped(seed, at(0)));
    let mut out = Vec::new();
    core.on_cycle(RunMode::Running, at(0), &mut out);
    assert_eq!(out.len(), 12, "cancel, bid, ask and quote on three venues: {out:?}");
    core
}

/// Fills the resting bid of `venue`. The passive requote rule leaves both quotes alone while the touch swings inside the
/// spread, so this is what makes the next decision on the venue replace its quotes every time.
fn fill_bid(core: &mut QuotingCore, venue: Venue, now: DateTime<Utc>) {
    core.on_fill(venue, Side::Buy, dec!(1999), now);
}

/// What a tick is expected to cause.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tick {
    /// The market did not move: the decision is "keep".
    Hold,
    /// A Binance book event after a fill: both Binance quotes are replaced.
    Requote,
    /// The 500 ms timer, replacing the quotes of all three venues.
    Cycle,
}

struct QuoteTick {
    kind: Tick,
    core: QuotingCore,
    seed: Orderbook,
    books: Ring<Orderbook>,
    now_ms: i64,
    out: Vec<QuoteAction>,
}

impl QuoteTick {
    fn new(kind: Tick) -> Self {
        let (seed, books) = books();
        Self { kind, core: quoting_everywhere(&seed), seed, books, now_ms: 0, out: Vec::with_capacity(16) }
    }

    /// Checks the previous call did the work its name says. A hold still re-posts after `max_quote_life_ms`.
    fn check_previous(&self) {
        let n = self.out.len();
        let ok = match self.kind {
            Tick::Hold => n == 0 || n == 4,
            Tick::Requote => n == 4,
            Tick::Cycle => n == 12,
        };
        assert!(ok || self.now_ms == 0, "unexpected actions: {:?}", self.out);
    }
}

impl Case for QuoteTick {
    type In = Orderbook;
    type Out = ();

    fn setup(&mut self) -> Orderbook {
        self.check_previous();
        self.out.clear();
        self.now_ms += if self.kind == Tick::Hold { 1 } else { REQUOTE_STEP_MS };
        let now = at(self.now_ms);
        let book = if self.kind == Tick::Hold {
            &self.seed
        } else {
            let i = self.books.index();
            &self.books.items[i]
        };
        for venue in [Venue::Coinbase, Venue::Kraken] {
            self.core.on_orderbook(peer(book, venue, now));
            if self.kind == Tick::Cycle {
                fill_bid(&mut self.core, venue, now);
            }
        }
        if self.kind != Tick::Hold {
            fill_bid(&mut self.core, Venue::Binance, now);
        }
        stamped(book, now)
    }

    fn run(&mut self, book: Orderbook) {
        let now = at(self.now_ms);
        self.core.on_orderbook(book);
        if self.kind == Tick::Cycle {
            self.core.on_cycle(RunMode::Running, now, &mut self.out);
        } else {
            self.core.on_book_event(Venue::Binance, RunMode::Running, now, &mut self.out);
        }
    }
}

// ---- risk ----

/// A risk manager in a normal state: long 0.5 ETH, two orders resting on each of the other venues. Its clock follows
/// `now_ms` but still reads the system clock, because the live one does.
fn risk_manager(s: &Settings, now_ms: &Arc<AtomicI64>) -> RiskManager {
    let sim = Arc::clone(now_ms);
    let mut risk = RiskManager::new(
        RiskLimitsConfig {
            capital_usd: s.risk.capital_usd,
            max_position_pct: s.risk.max_position_pct,
            daily_loss_pct: s.risk.daily_loss_pct,
            max_drawdown_pct: s.risk.max_drawdown_pct,
            stale_threshold_ms: s.market_data.stale_threshold_ms,
        },
        KillSwitch::new(Arc::new(AtomicBool::new(false))),
    )
    .with_clock(Arc::new(move || {
        std::hint::black_box(Utc::now());
        at(sim.load(Ordering::Relaxed))
    }))
    .with_price_collar_bps(s.risk.price_collar_bps)
    .with_order_caps(s.risk.order_caps());
    let fill = Fill {
        fill_id: "f".to_string(),
        venue: Venue::Binance,
        side: Side::Buy,
        size: dec!(0.5),
        price: dec!(2000),
        fee: Decimal::ZERO,
        pnl: None,
        order_id: "o".to_string(),
        timestamp: at(0),
        mid_at_quote: None,
        mid_at_fill: None,
    };
    risk.on_fill(&fill, dec!(2000));
    for venue in [Venue::Coinbase, Venue::Kraken] {
        for side in [Side::Buy, Side::Sell] {
            risk.track_open(venue, side, dec!(0.25), &Uuid::from_u128(venue as u128 * 2 + side as u128).to_string());
        }
    }
    risk
}

/// One accepted `Place`, with ~20 sends in the 10 s rate window.
struct RiskCheck {
    risk: RiskManager,
    now_ms: Arc<AtomicI64>,
    order: OrderCmd,
}

impl RiskCheck {
    fn new() -> Self {
        let now_ms = Arc::new(AtomicI64::new(0));
        Self {
            risk: risk_manager(&settings(), &now_ms),
            now_ms,
            order: OrderCmd::Place(PlaceOrderCmd {
                client_order_id: Uuid::from_u128(1),
                venue: Venue::Binance,
                side: Side::Buy,
                price: dec!(1999),
                size: dec!(0.25),
                post_only: true,
                mid_at_quote: Some(dec!(2000.005)),
            }),
        }
    }
}

impl Case for RiskCheck {
    type In = ();
    type Out = ();
    fn setup(&mut self) {
        self.now_ms.fetch_add(500, Ordering::Relaxed);
    }
    fn run(&mut self, (): ()) {
        self.risk
            .check_order_with_book(&self.order, dec!(2000.005), 5, VenueStatus::Connected, Some((dec!(2000), dec!(2000.01))))
            .expect("accepted");
    }
}

// ---- everything in a row ----

/// Depth text in, two risk-checked orders out: parse, apply, publish, one bus copy, decision, two risk checks.
struct TickToOrders {
    texts: Ring<String>,
    book: SpotBook,
    core: QuotingCore,
    peers: Ring<Orderbook>,
    risk: RiskManager,
    now_ms: Arc<AtomicI64>,
    out: Vec<QuoteAction>,
}

impl TickToOrders {
    fn new() -> Self {
        let (seed, peers) = books();
        let now_ms = Arc::new(AtomicI64::new(0));
        Self {
            texts: Ring::new(data::diffs(Wire::Spot, LARGE, REQUOTE_SHIFT)),
            book: seeded(),
            core: quoting_everywhere(&seed),
            peers,
            risk: risk_manager(&settings(), &now_ms),
            now_ms,
            out: Vec::with_capacity(16),
        }
    }
}

impl Case for TickToOrders {
    type In = usize;
    type Out = Orderbook;

    fn setup(&mut self) -> usize {
        let first = self.now_ms.fetch_add(REQUOTE_STEP_MS, Ordering::Relaxed) == 0;
        assert!(first || self.out.len() == 4, "unexpected actions: {:?}", self.out);
        self.out.clear();
        let now = at(self.now_ms.load(Ordering::Relaxed));
        let i = self.texts.index();
        for venue in [Venue::Coinbase, Venue::Kraken] {
            self.core.on_orderbook(peer(&self.peers.items[i], venue, now));
        }
        fill_bid(&mut self.core, Venue::Binance, now);
        i
    }

    fn run(&mut self, i: usize) -> Orderbook {
        let now = at(self.now_ms.load(Ordering::Relaxed));
        self.book.apply(&parse_depth(&self.texts.items[i]));
        let mut published = self.book.publish();
        published.timestamp = now;
        self.core.on_orderbook(published.clone());
        self.core.on_book_event(Venue::Binance, RunMode::Running, now, &mut self.out);
        let mid = published.mid_price().expect("two sides");
        let touch = published.best_bid().zip(published.best_ask()).map(|(b, a)| (b.price, a.price));
        for action in &self.out {
            if let QuoteAction::Order(cmd) = action {
                self.risk.check_order_with_book(cmd, mid, 0, VenueStatus::Connected, touch).expect("accepted");
            }
        }
        published
    }
}

fn hot_path(c: &mut Criterion) {
    binance_spot::assert_in_sync();
    let frames = data::diffs(Wire::Spot, LARGE, REQUOTE_SHIFT);
    assert_eq!(frames.len(), RING);
    assert_eq!(parse_depth(&frames[1]).ids(), (12, 21));

    measure(c, "control/clock", Clock);

    measure(c, "parse/spot_trade", ParseTrade);
    measure(c, "parse/spot_depth_20", ParseDepth(Ring::new(data::diffs(Wire::Spot, SMALL, 3))));
    measure(c, "parse/spot_depth_100", ParseDepth(Ring::new(frames)));
    measure(c, "parse/platform_depth_20", ParsePlatform(Ring::new(data::diffs(Wire::UsdM, SMALL, 3))));
    measure(c, "parse/platform_depth_100", ParsePlatform(Ring::new(data::diffs(Wire::UsdM, LARGE, REQUOTE_SHIFT))));

    measure(c, "book/apply_20", BookApply { book: seeded(), diffs: spot_diffs(SMALL, 3) });
    measure(c, "book/apply_100", BookApply { book: seeded(), diffs: spot_diffs(LARGE, REQUOTE_SHIFT) });
    measure(c, "book/publish_200", BookPublish(seeded()));
    measure(c, "book/clone_200", BookClone(seeded().publish()));

    measure(c, "quote/event_hold", QuoteTick::new(Tick::Hold));
    measure(c, "quote/event_requote", QuoteTick::new(Tick::Requote));
    measure(c, "quote/cycle_requote_3_venues", QuoteTick::new(Tick::Cycle));

    measure(c, "risk/check_place", RiskCheck::new());

    measure(c, "total/depth_100_to_2_orders", TickToOrders::new());
}

criterion_group! {
    name = benches;
    config = Criterion::default().warm_up_time(Duration::from_secs(1)).measurement_time(Duration::from_secs(3));
    targets = hot_path
}
criterion_main!(benches);
