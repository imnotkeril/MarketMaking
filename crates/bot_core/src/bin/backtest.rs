//! `backtest` binary (S3-B01, F-15): replays the recorded market data
//! (`md_book`, `md_trades`) through the live quoting engine, router + risk
//! manager and paper venues in simulated time.
//!
//! ```text
//! backtest --from 2026-11-26T10:00:00Z --to 2026-11-26T16:00:00Z \
//!          [--config config/config.yaml] [--out DIR] [--warmup-mins 30] \
//!          [--gap-secs 5] [--chunk-mins 30] [--db-url URL] [--regime recorded|computed] \
//!          [--loss-halt on|off]
//! ```
//!
//! The config is loaded exactly like a bot instance (file + `MM_*` env
//! overrides, `MM_SYMBOL` picks the pair), so a variant is replayed by
//! setting the same env vars as its container.
//!
//! How it works:
//! * a loader thread (own runtime, read-only connection) streams the data in
//!   chunks; books are emitted at their `ts` (local receive time of the last
//!   update, the same stamp the live staleness check uses), trades at their
//!   `recv_ts` (local arrival) with the exchange `ts` as the trade timestamp;
//! * the simulation runs on a current-thread Tokio runtime with paused time:
//!   every timer (500 ms quoting cycle, paper latencies, 250 ms mid samples)
//!   fires in simulated time and the engine, risk manager and paper venues
//!   read a [`TokioClock`] instead of the wall clock;
//! * a data gap (no row of any venue for `--gap-secs`) pauses trading: the
//!   engine cancels every venue and nothing rests across the gap, so no fill
//!   can bridge it;
//! * fills (as persisted live: `pnl` stamped by the same FIFO tracker) and
//!   their markouts (+1/5/30/60 s, same history rule as the live job) go to
//!   CSV, plus the `ab_attribution.sh` table over `[from, to)`.
//!
//! * the daily-loss and drawdown limits stop the replay as they stop the bot
//!   (`halted_at` in `summary.txt` and `run.csv`, resting orders cancelled).
//!   `--loss-halt off` keeps quoting instead: research only, a config must not
//!   look better because the limit cut its losses (S3R-01);
//! * `run.csv` marks the inventory at both ends of the window, so a position
//!   left open is not hidden.
//!
//! The replay starts `--warmup-mins` before `--from` so the inventory and the
//! regime are warm when the measured window opens (live had been running).
//! Paper only: a config with `execution.mode: live` is refused.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use bot_core::bus::{Bus, FillPersistReceiver};
use bot_core::clock::{self, SharedClock, TokioClock};
use bot_core::config::{AppConfig, ExecutionMode, RegimeMultipliers};
use bot_core::market_data::FreshMids;
use bot_core::markout::{due_markouts, MarkoutRow, MidHistory, PendingFill, SAMPLE_EVERY_MS};
use bot_core::regime::build_classifier;
use bot_core::regime::debounce::RegimeDebouncer;
use bot_core::regime::features::SignalFeatures;
use bot_core::restore::{self, RestoredState};
use bot_core::routing::router::spawn_fill_forwarder_with;
use bot_core::routing::{FillPnlTracker, Router};
use bot_core::signals::SignalEngine;
use bot_core::supervisor::{build_quoting_engine, build_risk_manager};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::math::markout::HORIZONS_S;
use shared_core::types::{Fill, Level, Orderbook, Regime, RegimeState, RunMode, Side, Trade, Venue};
use shared_core::venues::{PaperVenueClient, QueueStats, VenueClient};
use sqlx::{Connection, Row};
use tracing::info;

/// Same constants as the live signal / regime task in `main.rs`.
const CUM_DELTA_NORMALIZATION: f64 = 10_000.0;
const REGIME_INTERVAL_MS: u64 = 1000;
/// Live markout job lookback: a horizon not computable by then is skipped.
const MARKOUT_LOOKBACK_S: i64 = 180;
/// Simulated time run after the last event so the 60 s markouts complete.
const DRAIN_SECS: u64 = 65;
/// Pause starts this long after the last row before a gap (stale data).
const GAP_PAUSE_AFTER_MS: i64 = 1_000;

/// Command-line options.
#[derive(Debug, Clone)]
struct Args {
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    config: PathBuf,
    out: Option<PathBuf>,
    warmup: chrono::Duration,
    gap: chrono::Duration,
    chunk: chrono::Duration,
    db_url: Option<String>,
    /// Regime from the live `signals` table (default) or recomputed.
    regime: RegimeSource,
    /// Whether a daily-loss / drawdown breach stops the replay (live: yes).
    loss_halt: bool,
}

/// Where the regime (spread / size multipliers) comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RegimeSource {
    /// The regime the live instance published (`signals.regime`, 1 Hz). It
    /// depends only on market data, so it holds for every quoting variant;
    /// recomputing it needs the full-rate books, which are recorded at 4 Hz.
    Recorded,
    /// The live signal + regime task run on the replayed (sampled) books.
    Computed,
}

fn parse_ts(v: &str) -> anyhow::Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(v).with_context(|| format!("bad timestamp {v:?}"))?.with_timezone(&Utc))
}

fn parse_args(raw: &[String]) -> anyhow::Result<Args> {
    let mut kv: HashMap<&str, &str> = HashMap::new();
    let mut it = raw.iter();
    while let Some(k) = it.next() {
        let key = k.strip_prefix("--").ok_or_else(|| anyhow!("unexpected argument {k:?}"))?;
        let val = it.next().ok_or_else(|| anyhow!("--{key} needs a value"))?;
        kv.insert(key, val.as_str());
    }
    let num = |k: &str, d: i64| -> anyhow::Result<i64> {
        kv.get(k).map_or(Ok(d), |v| v.parse::<i64>().with_context(|| format!("--{k} must be an integer")))
    };
    let from = parse_ts(kv.get("from").ok_or_else(|| anyhow!("--from is required"))?)?;
    let to = parse_ts(kv.get("to").ok_or_else(|| anyhow!("--to is required"))?)?;
    if to <= from {
        bail!("--to must be after --from");
    }
    let args = Args {
        from,
        to,
        config: PathBuf::from(kv.get("config").copied().unwrap_or("config/config.yaml")),
        out: kv.get("out").map(PathBuf::from),
        warmup: chrono::Duration::minutes(num("warmup-mins", 30)?.max(0)),
        gap: chrono::Duration::seconds(num("gap-secs", 5)?.max(1)),
        chunk: chrono::Duration::minutes(num("chunk-mins", 30)?.max(1)),
        db_url: kv.get("db-url").map(|s| (*s).to_string()),
        regime: match kv.get("regime").copied().unwrap_or("recorded") {
            "recorded" => RegimeSource::Recorded,
            "computed" => RegimeSource::Computed,
            other => bail!("--regime must be recorded or computed, got {other:?}"),
        },
        loss_halt: match kv.get("loss-halt").copied().unwrap_or("on") {
            "on" => true,
            "off" => false,
            other => bail!("--loss-halt must be on or off, got {other:?}"),
        },
    };
    if let Some(k) = kv.keys().find(|k| {
        !["from", "to", "config", "out", "warmup-mins", "gap-secs", "chunk-mins", "db-url", "regime", "loss-halt"].contains(k)
    }) {
        bail!("unknown option --{k}");
    }
    Ok(args)
}

/// One replayed market-data event.
#[derive(Debug, Clone)]
enum Event {
    Book(Orderbook),
    Trade(Trade),
    Regime(RegimeState),
}

/// What to load besides the market data.
#[derive(Debug, Clone)]
struct LoadSpec {
    symbol: String,
    /// `Some` = replay the recorded regime with these multipliers.
    regime: Option<RegimeMultipliers>,
}

/// An event and the simulated time it reaches the bot.
#[derive(Debug, Clone)]
struct Timed {
    at: DateTime<Utc>,
    event: Event,
}

fn parse_venue(s: &str) -> Option<Venue> {
    Venue::ALL.into_iter().find(|v| v.as_str().eq_ignore_ascii_case(s))
}

fn parse_side(s: &str) -> Option<Side> {
    match s.to_ascii_uppercase().as_str() {
        "BUY" => Some(Side::Buy),
        "SELL" => Some(Side::Sell),
        _ => None,
    }
}

fn levels(px: Vec<Decimal>, sz: Vec<Decimal>) -> Vec<Level> {
    px.into_iter().zip(sz).map(|(p, s)| Level::new(p, s)).collect()
}

/// Rows of `[from, to)` (by `ts`) as time-ordered events. The order is total:
/// the queries sort ties and the final sort is stable (books, then trades, then
/// regimes), so it does not depend on the plan the database picks (S3R-02).
async fn load_chunk(
    conn: &mut sqlx::PgConnection,
    spec: &LoadSpec,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> anyhow::Result<Vec<Timed>> {
    let symbol = spec.symbol.as_str();
    let books = sqlx::query(
        "SELECT ts, venue, bid_px, bid_sz, ask_px, ask_sz FROM md_book
         WHERE symbol = $1 AND ts >= $2 AND ts < $3
         ORDER BY ts, venue",
    )
    .bind(symbol)
    .bind(from)
    .bind(to)
    .fetch_all(&mut *conn)
    .await
    .context("md_book query")?;
    let trades = sqlx::query(
        "SELECT ts, recv_ts, venue, price, size, side, trade_id FROM md_trades
         WHERE symbol = $1 AND ts >= $2 AND ts < $3
         ORDER BY recv_ts, ts, venue, length(trade_id), trade_id, price, size, side",
    )
    .bind(symbol)
    .bind(from)
    .bind(to)
    .fetch_all(&mut *conn)
    .await
    .context("md_trades query")?;
    let mut out = Vec::with_capacity(books.len() + trades.len());
    for r in &books {
        let Some(venue) = parse_venue(r.try_get::<&str, _>("venue")?) else { continue };
        let ts: DateTime<Utc> = r.try_get("ts")?;
        let book = Orderbook {
            venue,
            bids: levels(r.try_get("bid_px")?, r.try_get("bid_sz")?),
            asks: levels(r.try_get("ask_px")?, r.try_get("ask_sz")?),
            timestamp: ts,
            sequence: 0,
        };
        out.push(Timed { at: ts, event: Event::Book(book) });
    }
    for r in &trades {
        let (Some(venue), Some(side)) =
            (parse_venue(r.try_get::<&str, _>("venue")?), parse_side(r.try_get::<&str, _>("side")?))
        else {
            continue;
        };
        let trade = Trade {
            trade_id: r.try_get("trade_id")?,
            venue,
            side,
            size: r.try_get("size")?,
            price: r.try_get("price")?,
            timestamp: r.try_get("ts")?,
            is_our_fill: false,
        };
        out.push(Timed { at: r.try_get("recv_ts")?, event: Event::Trade(trade) });
    }
    if let Some(mults) = &spec.regime {
        out.extend(load_regimes(conn, symbol, mults, (from, to)).await?);
    }
    out.sort_by_key(|t| t.at);
    Ok(out)
}

/// The regime the live instance published, as recorded in `signals` (1 Hz).
async fn load_regimes(
    conn: &mut sqlx::PgConnection,
    symbol: &str,
    mults: &RegimeMultipliers,
    (from, to): (DateTime<Utc>, DateTime<Utc>),
) -> anyhow::Result<Vec<Timed>> {
    let rows = sqlx::query(
        "SELECT ts, regime, confidence::float8 AS confidence FROM signals
         WHERE symbol = $1 AND ts >= $2 AND ts < $3 AND regime IS NOT NULL
         ORDER BY ts, regime, confidence",
    )
    .bind(symbol)
    .bind(from)
    .bind(to)
    .fetch_all(&mut *conn)
    .await
    .context("signals query")?;
    let mut out = Vec::with_capacity(rows.len());
    for r in &rows {
        let Some(regime) = parse_regime(r.try_get::<&str, _>("regime")?) else { continue };
        let m = match regime {
            Regime::Ranging => &mults.ranging,
            Regime::Trending => &mults.trending,
            Regime::Chaotic => &mults.chaotic,
        };
        let ts: DateTime<Utc> = r.try_get("ts")?;
        let state = RegimeState {
            regime,
            confidence: r.try_get::<Option<f64>, _>("confidence")?.unwrap_or(1.0),
            spread_mult: m.spread_mult,
            size_mult: m.size_mult,
            timestamp: ts,
        };
        out.push(Timed { at: ts, event: Event::Regime(state) });
    }
    Ok(out)
}

fn parse_regime(s: &str) -> Option<Regime> {
    match s.to_ascii_uppercase().as_str() {
        "RANGING" => Some(Regime::Ranging),
        "TRENDING" => Some(Regime::Trending),
        "CHAOTIC" => Some(Regime::Chaotic),
        _ => None,
    }
}

/// Streams `[start, end)` in chunks from a read-only connection on its own
/// thread and runtime (the simulation runtime's clock is paused).
fn spawn_loader(
    url: String,
    spec: LoadSpec,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
    chunk: chrono::Duration,
) -> Receiver<anyhow::Result<Vec<Timed>>> {
    let (tx, rx) = sync_channel(2);
    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => {
                let _ = tx.send(Err(e.into()));
                return;
            }
        };
        rt.block_on(async move {
            let mut conn = match sqlx::PgConnection::connect(&url).await {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(Err(anyhow!("database connect: {e}")));
                    return;
                }
            };
            if let Err(e) = sqlx::query("SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY").execute(&mut conn).await {
                let _ = tx.send(Err(anyhow!("read-only session: {e}")));
                return;
            }
            let mut t = start;
            let mut carry = Vec::new();
            while t < end {
                let e = (t + chunk).min(end);
                let res = load_chunk(&mut conn, &spec, t, e).await.map(|v| release(&mut carry, v, e));
                let failed = res.is_err();
                if tx.send(res).is_err() || failed {
                    return;
                }
                t = e;
            }
        });
    });
    rx
}

/// Chunks are cut on the row `ts`, but a trade reaches the bot at its
/// `recv_ts`: Coinbase re-sends hours-old trades on a reconnect. Events
/// arriving at or after `until` wait in `carry` for the chunk that covers
/// their arrival (dropped after the last chunk), so the stream stays ordered.
fn release(carry: &mut Vec<Timed>, loaded: Vec<Timed>, until: DateTime<Utc>) -> Vec<Timed> {
    let mut all: Vec<Timed> = carry.drain(..).chain(loaded).collect();
    all.sort_by_key(|t| t.at);
    let split = all.partition_point(|t| t.at < until);
    *carry = all.split_off(split);
    all
}

type PaperClients = (HashMap<Venue, Arc<dyn VenueClient>>, Vec<(Venue, Arc<QueueStats>)>);

/// Paper venues as in `main.rs` (`build_paper_clients`), on the given clock,
/// with their queue counters.
fn build_paper_clients(cfg: &AppConfig, bus: &Bus, clock: &SharedClock) -> PaperClients {
    let orderbook_rx = bus.subscribe_orderbook();
    Venue::ALL
        .into_iter()
        .map(|venue| {
            let (latency, fees) = cfg.paper.venue_params(venue);
            let client = PaperVenueClient::with_config(venue, &orderbook_rx, bus.subscribe_trades(), latency, fees)
                .with_fill_model(cfg.paper.fill_model)
                .with_clock(clock::as_fn(clock));
            let stats = (venue, client.queue_stats());
            ((venue, Arc::new(client) as Arc<dyn VenueClient>), stats)
        })
        .unzip()
}

/// The live signal + regime task (`main.rs`), on the simulated clock.
fn spawn_signal_and_regime(cfg: &AppConfig, bus: &Bus, clock: &SharedClock) {
    let s = &cfg.signals;
    let mut engine = SignalEngine::new(
        s.cum_delta_window_secs,
        s.ofi_levels,
        s.momentum_window_trades,
        s.vol_window_size,
        s.vol_sample_interval_secs,
        s.large_print_threshold_eth,
        s.large_print_tail_window_secs,
        s.large_print_tail_threshold,
    );
    let classifier = build_classifier(&cfg.regime, cfg.regime.model_path.as_deref().map(Path::new));
    let mut debouncer = RegimeDebouncer::new(cfg.regime.confirm_ticks);
    let (bus, clock) = (bus.clone(), Arc::clone(clock));
    tokio::spawn(async move {
        let mut trade_rx = bus.subscribe_trades();
        let mut orderbook_rx = bus.subscribe_orderbook();
        let mut timer = tokio::time::interval(Duration::from_millis(REGIME_INTERVAL_MS));
        let mut latest = None;
        loop {
            tokio::select! {
                biased;
                Ok(trade) = trade_rx.recv() => engine.on_trade_at(&trade, clock.now()),
                Ok(ob) = orderbook_rx.recv() => {
                    engine.on_orderbook(&ob);
                    let state = engine.compute(&ob, clock.now());
                    latest = Some(state.clone());
                    let _ = bus.signal_tx.send(state);
                }
                _ = timer.tick() => {
                    if let Some(signal) = &latest {
                        let features = SignalFeatures::from_signal_state(signal, engine.realized_vol(), CUM_DELTA_NORMALIZATION);
                        let (state, _changed) = debouncer.update(classifier.classify(&features));
                        let _ = bus.regime_tx.send(state);
                    }
                }
            }
        }
    });
}

/// Position feed of the engine (the live risk publisher sends a snapshot on
/// every fill).
fn spawn_position_publisher(cfg: &AppConfig, bus: &Bus, clock: &SharedClock) {
    let mut risk = build_risk_manager(cfg, bus, &RestoredState::default()).with_clock(clock::as_fn(clock));
    let bus = bus.clone();
    tokio::spawn(async move {
        let mut rx = bus.subscribe_fills();
        loop {
            match rx.recv().await {
                Ok(fill) => {
                    risk.on_fill(&fill, restore::fill_mid(&fill, None));
                    let _ = bus.position_tx.send(risk.position_snapshot());
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

/// A replayed fill as persisted live, plus its simulated arrival time.
#[derive(Debug, Clone)]
struct FillRec {
    fill: Fill,
    at: DateTime<Utc>,
}

/// What the collector saw.
#[derive(Debug, Default)]
struct Collected {
    fills: Vec<FillRec>,
    markouts: Vec<MarkoutRow>,
    /// Published regime per 1 s tick, with its simulated time.
    regimes: Vec<(DateTime<Utc>, String)>,
    /// Aggregated mid at the start and at the end of the measured window.
    mid_start: Option<Decimal>,
    mid_end: Option<Decimal>,
    /// When the risk limits stopped trading; `None` = ran to the end.
    halted_at: Option<DateTime<Utc>>,
    /// Orders that came to rest, and those of them deeper than the shown book
    /// (queue unknown, S3R-04), per venue, warmup included.
    queue: Vec<(Venue, u64, u64)>,
}

/// Records fills and computes their markouts on the simulated clock (the
/// live `AggMid` + markout job, without the database).
async fn collect(
    bus: Bus,
    mut fills_rx: FillPersistReceiver,
    clock: SharedClock,
    stale_ms: u64,
    (from, to): (DateTime<Utc>, DateTime<Utc>),
    mut stop: tokio::sync::oneshot::Receiver<()>,
) -> Collected {
    let mut out = Collected::default();
    let mut ob_rx = bus.subscribe_orderbook();
    let mut regime_rx = bus.subscribe_regime();
    let mut mids = FreshMids::new();
    let mut history = MidHistory::new();
    let mut pending: Vec<(PendingFill, HashSet<i32>)> = Vec::new();
    let mut tick = tokio::time::interval(Duration::from_millis(SAMPLE_EVERY_MS));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        // Books first: a fill is stamped with the mid of its own instant.
        tokio::select! {
            biased;
            res = ob_rx.recv() => match res {
                Ok(ob) => if let Some(mid) = ob.mid_price() { mids.update(ob.venue, mid, clock.now()) },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            },
            Some(mut fill) = fills_rx.0.recv() => {
                let at = clock.now();
                let mid = mids.aggregate(at, stale_ms);
                fill.mid_at_fill = (mid > Decimal::ZERO).then_some(mid);
                pending.push((
                    PendingFill { fill_id: fill.fill_id.clone(), venue: fill.venue, side: fill.side, size: fill.size, price: fill.price, at, ts: fill.timestamp },
                    HashSet::new(),
                ));
                out.fills.push(FillRec { fill, at });
            }
            Ok(r) = regime_rx.recv() => out.regimes.push((clock.now(), format!("{:?}", r.regime))),
            _ = tick.tick() => {
                let now = clock.now();
                let mid = mids.aggregate(now, stale_ms);
                if mid > Decimal::ZERO {
                    history.push(now, mid);
                    if now <= from || out.mid_start.is_none() {
                        out.mid_start = Some(mid);
                    }
                    if now < to {
                        out.mid_end = Some(mid);
                    }
                }
                for (p, have) in &mut pending {
                    let rows = due_markouts(p, have, now, &history);
                    have.extend(rows.iter().map(|r| r.horizon_s));
                    out.markouts.extend(rows);
                }
                let lookback = chrono::Duration::seconds(MARKOUT_LOOKBACK_S);
                pending.retain(|(p, have)| have.len() < HORIZONS_S.len() && now - p.at < lookback);
            }
            _ = &mut stop => break,
        }
    }
    out
}

/// What the feeder did.
#[derive(Debug, Default)]
struct FeedStats {
    books: u64,
    trades: u64,
    regimes: u64,
    gaps: Vec<(DateTime<Utc>, DateTime<Utc>)>,
}

async fn sleep_until_sim(clock: &TokioClock, at: DateTime<Utc>) {
    let target = clock.instant_at(at);
    if target > tokio::time::Instant::now() {
        tokio::time::sleep_until(target).await;
    } else {
        // Same simulated instant: let the consumers of the previous event run.
        tokio::task::yield_now().await;
    }
}

/// Pauses trading over a data gap: every venue is cancelled shortly after the
/// last row and quoting resumes only when data returns.
async fn bridge_gap(bus: &Bus, clock: &TokioClock, last: DateTime<Utc>, next: DateTime<Utc>) {
    sleep_until_sim(clock, last + chrono::Duration::milliseconds(GAP_PAUSE_AFTER_MS)).await;
    bus.set_run_mode(RunMode::Paused).await;
    sleep_until_sim(clock, next - chrono::Duration::milliseconds(1)).await;
    bus.set_run_mode(RunMode::Running).await;
}

/// Emits every loaded event on the bus at its simulated time. Blocking on the
/// loader channel freezes the paused clock, so loading never moves time.
async fn feed(bus: &Bus, clock: &TokioClock, chunks: &Receiver<anyhow::Result<Vec<Timed>>>, gap: chrono::Duration) -> anyhow::Result<FeedStats> {
    let mut stats = FeedStats::default();
    let mut last: Option<DateTime<Utc>> = None;
    while let Ok(chunk) = chunks.recv() {
        for t in chunk? {
            if let Some(prev) = last {
                if t.at - prev > gap {
                    info!(from = %prev, to = %t.at, "data gap: trading paused");
                    bridge_gap(bus, clock, prev, t.at).await;
                    stats.gaps.push((prev, t.at));
                }
            }
            sleep_until_sim(clock, t.at).await;
            match t.event {
                Event::Book(b) => {
                    stats.books += 1;
                    let _ = bus.orderbook_tx.send(b);
                }
                Event::Trade(tr) => {
                    stats.trades += 1;
                    let _ = bus.trade_tx.send(tr);
                }
                Event::Regime(r) => {
                    stats.regimes += 1;
                    let _ = bus.regime_tx.send(r);
                }
            }
            last = Some(last.map_or(t.at, |p| p.max(t.at)));
        }
    }
    Ok(stats)
}

/// Runs the replay inside the paused runtime.
async fn run_sim(cfg: &AppConfig, args: &Args, chunks: Receiver<anyhow::Result<Vec<Timed>>>) -> anyhow::Result<(FeedStats, Collected)> {
    let mut cfg = cfg.clone();
    if !args.loss_halt {
        // The whole capital: out of reach for any sane window. Live never gets here.
        cfg.risk.daily_loss_pct = Decimal::ONE;
        cfg.risk.max_drawdown_pct = 1.0;
    }
    let cfg = &cfg;
    let tclock = TokioClock::starting_at(args.from - args.warmup);
    let clock: SharedClock = Arc::new(tclock);
    let stale_ms = cfg.market_data.stale_threshold_ms;
    let (bus, order_cmd_rx, fill_persist_rx) = Bus::new();

    let (clients, queue_stats) = build_paper_clients(cfg, &bus, &clock);
    // One forwarder per venue in a fixed order (the map's order is random):
    // same-instant fills on two venues then always reach the FIFO the same way.
    let pnl = Arc::new(FillPnlTracker::new());
    for venue in Venue::ALL {
        let one: HashMap<Venue, Arc<dyn VenueClient>> = clients.get(&venue).map(|c| (venue, Arc::clone(c))).into_iter().collect();
        let _forwarder = spawn_fill_forwarder_with(&bus, &one, &pnl);
    }
    if args.regime == RegimeSource::Computed {
        spawn_signal_and_regime(cfg, &bus, &clock);
    }
    spawn_position_publisher(cfg, &bus, &clock);
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
    let collector = tokio::spawn(collect(bus.clone(), fill_persist_rx, Arc::clone(&clock), stale_ms, (args.from, args.to), stop_rx));
    tokio::spawn(build_quoting_engine(cfg, &bus).with_clock(Arc::clone(&clock)).run());
    let risk = build_risk_manager(cfg, &bus, &RestoredState::default()).with_clock(clock::as_fn(&clock));
    let venues: Vec<Arc<dyn VenueClient>> = Venue::ALL.iter().filter_map(|v| clients.get(v).cloned()).collect();
    let router = Router::new(bus.clone(), order_cmd_rx, risk, clients, stale_ms).with_clock(Arc::clone(&clock));
    let halted = Arc::new(OnceLock::new());
    tokio::spawn({
        let (halted, clock) = (Arc::clone(&halted), Arc::clone(&clock));
        async move {
            // The router returns only on a kill. Live, the supervisor then
            // cancels every venue at once (S3R-12).
            router.run().await;
            let _ = halted.set(clock.now());
            for client in venues {
                tokio::spawn(async move { client.cancel_all().await });
            }
        }
    });

    let stats = feed(&bus, &tclock, &chunks, args.gap).await?;
    tokio::time::sleep(Duration::from_secs(DRAIN_SECS)).await;
    let halted_at = halted.get().copied();
    bus.trigger_kill_switch();
    let _ = stop_tx.send(());
    let mut collected = collector.await.context("collector task")?;
    collected.halted_at = halted_at;
    collected.queue = queue_stats
        .iter()
        .map(|(v, q)| (*v, q.orders.load(Ordering::Relaxed), q.unknown_depth.load(Ordering::Relaxed)))
        .collect();
    Ok((stats, collected))
}

/// Sums of one attribution row (same math as `scripts/ab_attribution.sh`).
#[derive(Debug, Default, Clone, Copy)]
struct Attr {
    fills: u64,
    notional: Decimal,
    edge: Decimal,
    /// Over fills with a 5 s markout.
    mk_notional: Decimal,
    mk_usd: Decimal,
    mk_edge: Decimal,
    pnl: Decimal,
    fee: Decimal,
}

impl Attr {
    fn add(&mut self, f: &Fill, m5: Option<Decimal>) {
        let sgn = if f.side == Side::Buy { Decimal::ONE } else { -Decimal::ONE };
        let notional = f.size * f.price;
        let edge = f.mid_at_quote.or(f.mid_at_fill).map(|m| sgn * (m - f.price) * f.size);
        self.fills += 1;
        self.notional += notional;
        self.edge += edge.unwrap_or_default();
        if let Some(m) = m5 {
            self.mk_notional += notional;
            self.mk_usd += m;
            if let Some(e) = edge {
                self.mk_edge += e;
            }
        }
        self.pnl += f.pnl.unwrap_or_default();
        self.fee += f.fee;
    }

    fn bps(num: Decimal, den: Decimal) -> String {
        if den.is_zero() {
            "-".to_string()
        } else {
            format!("{:.3}", num / den * Decimal::from(10_000))
        }
    }

    /// `fills, notional_usd, edge_bps, adverse_bps, markout_5s_bps, adverse_share, net_bps`.
    fn cells(&self) -> [String; 7] {
        let adverse = self.mk_usd - self.mk_edge;
        let share = if self.mk_edge.is_zero() { "-".to_string() } else { format!("{:.3}", -adverse / self.mk_edge) };
        [
            self.fills.to_string(),
            format!("{:.0}", self.notional),
            Self::bps(self.edge, self.notional),
            Self::bps(adverse, self.mk_notional),
            Self::bps(self.mk_usd, self.mk_notional),
            share,
            Self::bps(self.pnl - self.fee, self.notional),
        ]
    }
}

/// Attribution rows over the fills of `[from, to)`: all venues, then per venue.
fn attribution(symbol: &str, c: &Collected, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<(String, Attr)> {
    let m5: HashMap<&str, Decimal> =
        c.markouts.iter().filter(|m| m.horizon_s == 5).map(|m| (m.fill_id.as_str(), m.markout_usd)).collect();
    let mut total = Attr::default();
    let mut per_venue: HashMap<Venue, Attr> = HashMap::new();
    for r in c.fills.iter().filter(|r| r.fill.timestamp >= from && r.fill.timestamp < to) {
        let m = m5.get(r.fill.fill_id.as_str()).copied();
        total.add(&r.fill, m);
        per_venue.entry(r.fill.venue).or_default().add(&r.fill, m);
    }
    let mut rows = vec![(symbol.to_string(), total)];
    for v in Venue::ALL {
        if let Some(a) = per_venue.get(&v) {
            rows.push((format!("{symbol} {v}"), *a));
        }
    }
    rows
}

/// The measured window marked to market: what the position is worth at the
/// end, not only what was realised.
#[derive(Debug, Default, PartialEq, Eq)]
struct Mark {
    inventory_start: Decimal,
    inventory_end: Decimal,
    notional: Decimal,
    /// Cash flow of the window's fills, fees included, plus the change in
    /// value of the inventory.
    net_usd: Decimal,
}

fn mark_window(c: &Collected, from: DateTime<Utc>, to: DateTime<Utc>) -> Mark {
    let mut m = Mark::default();
    let mut cash = Decimal::ZERO;
    for f in c.fills.iter().map(|r| &r.fill).filter(|f| f.timestamp < to) {
        let signed = if f.side == Side::Buy { f.size } else { -f.size };
        m.inventory_end += signed;
        if f.timestamp < from {
            m.inventory_start += signed;
        } else {
            cash -= signed * f.price + f.fee;
            m.notional += f.size * f.price;
        }
    }
    m.net_usd = cash + m.inventory_end * c.mid_end.unwrap_or_default() - m.inventory_start * c.mid_start.unwrap_or_default();
    m
}

/// `run.csv`: one row per replay, for the aggregation scripts.
fn run_csv(symbol: &str, args: &Args, c: &Collected, m: &Mark) -> String {
    format!(
        "symbol,from,to,loss_halt,halted_at,inventory_start,inventory_end,mid_start,mid_end,notional_usd,mtm_net_usd,mtm_net_bps\n\
         {symbol},{},{},{},{},{},{},{},{},{:.2},{:.4},{}\n",
        args.from.to_rfc3339(),
        args.to.to_rfc3339(),
        if args.loss_halt { "on" } else { "off" },
        c.halted_at.map(|t| t.to_rfc3339()).unwrap_or_default(),
        m.inventory_start,
        m.inventory_end,
        opt(c.mid_start),
        opt(c.mid_end),
        m.notional,
        m.net_usd,
        Attr::bps(m.net_usd, m.notional),
    )
}

const ATTR_HEADER: [&str; 8] =
    ["symbol", "fills", "notional_usd", "edge_bps", "adverse_bps", "markout_5s_bps", "adverse_share", "net_bps"];

fn table_row<'a>(s: &mut String, name: &str, cells: impl IntoIterator<Item = &'a str>) {
    let _ = write!(s, "{name:<18}");
    for c in cells {
        let _ = write!(s, " {c:>14}");
    }
    s.push('\n');
}

fn attribution_table(rows: &[(String, Attr)]) -> String {
    let mut s = String::new();
    table_row(&mut s, ATTR_HEADER[0], ATTR_HEADER[1..].iter().copied());
    for (name, a) in rows {
        let cells = a.cells();
        table_row(&mut s, name, cells.iter().map(String::as_str));
    }
    s
}

/// `NAME count` per regime published in `[from, to)`.
fn regime_counts(c: &Collected, from: DateTime<Utc>, to: DateTime<Utc>) -> String {
    let mut counts: std::collections::BTreeMap<&str, u64> = std::collections::BTreeMap::new();
    for (_, r) in c.regimes.iter().filter(|(t, _)| *t >= from && *t < to) {
        *counts.entry(r.as_str()).or_default() += 1;
    }
    counts.iter().map(|(n, k)| format!("{n} {k}")).collect::<Vec<_>>().join(", ")
}

fn opt(d: Option<Decimal>) -> String {
    d.map(|v| v.to_string()).unwrap_or_default()
}

fn write_outputs(dir: &Path, c: &Collected, rows: &[(String, Attr)], run: &str, summary: &str) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let mut fills = String::from("fill_id,ts,arrival,venue,side,price,size,fee,pnl,mid_at_quote,mid_at_fill\n");
    for r in &c.fills {
        let f = &r.fill;
        let _ = writeln!(
            fills,
            "{},{},{},{},{:?},{},{},{},{},{},{}",
            f.fill_id, f.timestamp.to_rfc3339(), r.at.to_rfc3339(), f.venue, f.side, f.price, f.size, f.fee, opt(f.pnl), opt(f.mid_at_quote), opt(f.mid_at_fill)
        );
    }
    std::fs::write(dir.join("fills.csv"), fills)?;
    let mut mk = String::from("fill_id,ts,venue,side,horizon_s,mid,markout_bps,markout_usd\n");
    for m in &c.markouts {
        let _ = writeln!(mk, "{},{},{},{:?},{},{},{},{}", m.fill_id, m.ts.to_rfc3339(), m.venue, m.side, m.horizon_s, m.mid, m.markout_bps, m.markout_usd);
    }
    std::fs::write(dir.join("markouts.csv"), mk)?;
    let mut csv = ATTR_HEADER.join(",") + "\n";
    for (name, a) in rows {
        let _ = writeln!(csv, "{name},{}", a.cells().join(","));
    }
    std::fs::write(dir.join("attribution.csv"), csv)?;
    std::fs::write(dir.join("run.csv"), run)?;
    std::fs::write(dir.join("summary.txt"), summary)?;
    Ok(())
}

fn database_url(args: &Args, cfg: &AppConfig) -> anyhow::Result<String> {
    if let Some(u) = &args.db_url {
        return Ok(u.clone());
    }
    Ok(cfg.secrets().map_err(|e| anyhow!("secrets: {e}"))?.database_url.clone())
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("off,backtest=info")),
        )
        .init();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_args(&raw)?;
    let cfg = AppConfig::load_from(&args.config).map_err(|e| anyhow!("config: {e}"))?;
    if !matches!(cfg.execution.mode, ExecutionMode::Paper) {
        bail!("backtest is paper only: execution.mode must be paper");
    }
    let symbol = cfg.trading.symbol.clone();
    let wall = std::time::Instant::now();
    let spec = LoadSpec {
        symbol: symbol.clone(),
        regime: (args.regime == RegimeSource::Recorded).then(|| cfg.regime.multipliers.clone()),
    };
    let chunks = spawn_loader(database_url(&args, &cfg)?, spec, (args.from - args.warmup, args.to), args.chunk);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build()?;
    let (stats, collected) = rt.block_on(run_sim(&cfg, &args, chunks))?;
    let elapsed = wall.elapsed();

    let rows = attribution(&symbol, &collected, args.from, args.to);
    let in_gap = collected
        .fills
        .iter()
        .filter(|r| stats.gaps.iter().any(|(a, b)| r.fill.timestamp > *a && r.fill.timestamp < *b))
        .count();
    let mut summary = format!(
        "backtest {symbol} {} .. {} (warmup {} min)\nconfig {} | event_driven {} | books {} trades {} | replay {:.1} s wall\n",
        args.from.to_rfc3339(),
        args.to.to_rfc3339(),
        args.warmup.num_minutes(),
        args.config.display(),
        cfg.quoting.event_driven,
        stats.books,
        stats.trades,
        elapsed.as_secs_f64(),
    );
    let _ = writeln!(summary, "data gaps (> {} s): {} | fills inside a gap: {in_gap}", args.gap.num_seconds(), stats.gaps.len());
    for (a, b) in &stats.gaps {
        let _ = writeln!(summary, "  gap {} .. {} ({} s)", a.to_rfc3339(), b.to_rfc3339(), (*b - *a).num_seconds());
    }
    let _ = writeln!(
        summary,
        "regime {:?} ({} recorded rows) | ticks: {}",
        args.regime,
        stats.regimes,
        regime_counts(&collected, args.from, args.to)
    );
    let mark = mark_window(&collected, args.from, args.to);
    let _ = writeln!(
        summary,
        "loss halt {} | halted_at {}",
        if args.loss_halt { "on" } else { "off" },
        collected.halted_at.map_or_else(|| "never".to_string(), |t| t.to_rfc3339())
    );
    let _ = writeln!(
        summary,
        "marked to market: net {:.2} USD, {} bps | inventory {} -> {}",
        mark.net_usd,
        Attr::bps(mark.net_usd, mark.notional),
        mark.inventory_start,
        mark.inventory_end
    );
    let _ = write!(summary, "orders below the shown book (queue unknown):");
    for (venue, orders, unknown) in &collected.queue {
        let _ = write!(summary, " {venue} {unknown}/{orders} |");
    }
    summary.push('\n');
    let paper = &cfg.paper;
    let _ = write!(summary, "paper: fill_model {:?} |", paper.fill_model);
    for venue in Venue::ALL {
        let (lat, fee) = paper.venue_params(venue);
        let _ = write!(
            summary,
            " {venue} maker {} bps, order {}/{} ms + md {} ms |",
            fee.maker_fee_bps, lat.placement_ms, lat.cancel_ms, lat.market_data_ms
        );
    }
    summary.push('\n');
    summary.push('\n');
    summary.push_str(&attribution_table(&rows));
    print!("{summary}");

    let out = args.out.clone().unwrap_or_else(|| {
        PathBuf::from("research/s3_backtest/out")
            .join(format!("{}_{}", symbol.replace('/', "-"), args.from.format("%Y%m%dT%H%M")))
    });
    write_outputs(&out, &collected, &rows, &run_csv(&symbol, &args, &collected, &mark), &summary)?;
    println!("outputs: {}", out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bot_core::clock::Clock;
    use rust_decimal_macros::dec;

    fn fill(side: Side, price: Decimal, mid_q: Decimal, pnl: Decimal, fee: Decimal) -> Fill {
        Fill {
            fill_id: uuid::Uuid::new_v4().to_string(),
            venue: Venue::Binance,
            side,
            size: dec!(1),
            price,
            fee,
            pnl: Some(pnl),
            order_id: "o".into(),
            timestamp: Utc::now(),
            mid_at_quote: Some(mid_q),
            mid_at_fill: None,
        }
    }

    #[test]
    fn should_match_ab_attribution_math_when_summing_fills() {
        let mut a = Attr::default();
        // Buy 1 @ 999 with mid 1000: edge +1; 5 s markout +0.5 -> adverse -0.5.
        a.add(&fill(Side::Buy, dec!(999), dec!(1000), dec!(0), dec!(0.1)), Some(dec!(0.5)));
        // Sell 1 @ 1001 with mid 1000: edge +1; no markout.
        a.add(&fill(Side::Sell, dec!(1001), dec!(1000), dec!(2), dec!(0.1)), None);
        let c = a.cells();
        assert_eq!(c[0], "2");
        assert_eq!(c[1], "2000");
        assert_eq!(c[2], "10.000", "edge 2 / 2000 notional");
        assert_eq!(c[3], "-5.005", "adverse -0.5 / 999 markout notional");
        assert_eq!(c[4], "5.005");
        assert_eq!(c[5], "0.500", "-(-0.5) / 1");
        assert_eq!(c[6], "9.000", "(2 - 0.2) / 2000");
    }

    #[test]
    fn should_parse_required_and_default_options() {
        let raw: Vec<String> = ["--from", "2026-11-26T10:00:00Z", "--to", "2026-11-26T16:00:00Z", "--gap-secs", "7"]
            .iter()
            .map(ToString::to_string)
            .collect();
        let a = parse_args(&raw).unwrap();
        assert_eq!(a.gap, chrono::Duration::seconds(7));
        assert_eq!(a.warmup, chrono::Duration::minutes(30));
        assert_eq!(a.config, PathBuf::from("config/config.yaml"));
    }

    #[test]
    fn should_reject_bad_options() {
        let to_vec = |v: &[&str]| v.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert!(parse_args(&to_vec(&["--from", "2026-11-26T10:00:00Z"])).is_err(), "--to missing");
        assert!(parse_args(&to_vec(&["--from", "2026-11-26T10:00:00Z", "--to", "2026-11-26T09:00:00Z"])).is_err());
        assert!(parse_args(&to_vec(&["--from", "2026-11-26T10:00:00Z", "--to", "2026-11-26T11:00:00Z", "--bogus", "1"])).is_err());
    }

    fn timed_trade(at: DateTime<Utc>) -> Timed {
        let trade = Trade {
            trade_id: "t".into(),
            venue: Venue::Coinbase,
            side: Side::Buy,
            size: dec!(1),
            price: dec!(1),
            timestamp: at,
            is_our_fill: false,
        };
        Timed { at, event: Event::Trade(trade) }
    }

    #[test]
    fn should_defer_late_arrivals_to_their_chunk_when_releasing() {
        let t0 = DateTime::parse_from_rfc3339("2026-11-26T10:00:00Z").unwrap().with_timezone(&Utc);
        let m = |n: i64| t0 + chrono::Duration::minutes(n);
        let mut carry = Vec::new();
        // Chunk [0, 30): a trade re-sent at minute 95 must not come out now.
        let first = release(&mut carry, vec![timed_trade(m(95)), timed_trade(m(10)), timed_trade(m(5))], m(30));
        assert_eq!(first.iter().map(|t| t.at).collect::<Vec<_>>(), vec![m(5), m(10)]);
        assert_eq!(carry.len(), 1);
        // Chunks [30, 60) and [60, 90) keep holding it; [90, 120) merges it in order.
        assert!(release(&mut carry, vec![timed_trade(m(40))], m(60)).len() == 1);
        assert!(release(&mut carry, vec![], m(90)).is_empty());
        let last = release(&mut carry, vec![timed_trade(m(100)), timed_trade(m(91))], m(120));
        assert_eq!(last.iter().map(|t| t.at).collect::<Vec<_>>(), vec![m(91), m(95), m(100)]);
        assert!(carry.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn should_pause_trading_across_a_gap_and_resume_after() {
        let (bus, _rx, _f) = Bus::new();
        let t0 = DateTime::parse_from_rfc3339("2026-11-26T10:00:00Z").unwrap().with_timezone(&Utc);
        let clock = TokioClock::starting_at(t0);
        let next = t0 + chrono::Duration::minutes(10);
        let watcher = {
            let bus = bus.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_mins(1)).await;
                bus.run_mode().await
            })
        };
        bridge_gap(&bus, &clock, t0, next).await;
        assert_eq!(watcher.await.unwrap(), RunMode::Paused, "paused inside the gap");
        assert_eq!(bus.run_mode().await, RunMode::Running, "running when data returns");
        assert!(clock.now() < next && clock.now() >= next - chrono::Duration::milliseconds(1));
    }

    /// A seeded random walk on three venues: books every 100 ms, prints at and
    /// through the touch. All venues share timestamps, so most events tie.
    fn synthetic_market(t0: DateTime<Utc>, steps: u32) -> Vec<Timed> {
        let mut seed: u64 = 7;
        let mut rnd = move |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let mut mid = dec!(3000);
        let mut out = Vec::new();
        for i in 0..steps {
            let at = t0 + chrono::Duration::milliseconds(i64::from(i) * 100);
            mid += (Decimal::from(rnd(21)) - dec!(10)) / dec!(20);
            for venue in Venue::ALL {
                let level = |sign: Decimal, k: u32| Level::new(mid + sign * (dec!(0.05) + Decimal::from(k) / dec!(10)), dec!(0.5));
                let book = Orderbook {
                    venue,
                    bids: (0..20).map(|k| level(-Decimal::ONE, k)).collect(),
                    asks: (0..20).map(|k| level(Decimal::ONE, k)).collect(),
                    timestamp: at,
                    sequence: 0,
                };
                out.push(Timed { at, event: Event::Book(book) });
                let side = if rnd(2) == 0 { Side::Buy } else { Side::Sell };
                let off = Decimal::from(rnd(30)) / dec!(10);
                let trade = Trade {
                    trade_id: format!("{venue}-{i}"),
                    venue,
                    side,
                    size: dec!(2),
                    price: if side == Side::Buy { mid + off } else { mid - off },
                    timestamp: at,
                    is_our_fill: false,
                };
                out.push(Timed { at, event: Event::Trade(trade) });
            }
        }
        out
    }

    /// The shipped config (honest paper: queue model, 100-160 ms latencies).
    fn shipped_config() -> AppConfig {
        // Loading requires the variables to exist; the replay uses none of them.
        for (k, v) in [
            ("DATABASE_URL", "postgres://test"),
            ("REDIS_URL", "redis://test"),
            ("AUTH_PASSWORD_HASH", "hash"),
            ("JWT_SECRET", "test-value-used-by-no-service-0123"),
            ("CONTROL_PIN", "482916"),
        ] {
            std::env::set_var(k, v);
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/config.yaml");
        AppConfig::load_from(path).expect("config")
    }

    fn replay(cfg: &AppConfig, args: &Args, market: &[Timed]) -> Collected {
        let (tx, rx) = sync_channel(1);
        tx.send(Ok(market.to_vec())).unwrap();
        drop(tx);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap();
        rt.block_on(run_sim(cfg, args, rx)).unwrap().1
    }

    fn args_at(from: DateTime<Utc>, to: DateTime<Utc>) -> Args {
        let raw = ["--from", &from.to_rfc3339(), "--to", &to.to_rfc3339(), "--warmup-mins", "0"].map(String::from);
        parse_args(&raw).unwrap()
    }

    /// Everything in `fills.csv` except the random ids.
    fn fill_lines(c: &Collected) -> Vec<String> {
        c.fills
            .iter()
            .map(|r| {
                let f = &r.fill;
                format!(
                    "{} {} {} {:?} {} {} {} {:?} {:?} {:?}",
                    f.timestamp, r.at, f.venue, f.side, f.price, f.size, f.fee, f.pnl, f.mid_at_quote, f.mid_at_fill
                )
            })
            .collect()
    }

    #[test]
    fn should_give_identical_fills_when_the_same_honest_replay_runs_twice() {
        let cfg = shipped_config();
        assert_eq!(cfg.paper.fill_model, shared_core::venues::FillModel::Queue, "the honest model");
        let t0 = DateTime::parse_from_rfc3339("2026-11-26T10:00:00Z").unwrap().with_timezone(&Utc);
        let market = synthetic_market(t0, 3_000);
        let args = args_at(t0, t0 + chrono::Duration::minutes(5));
        for event_driven in [false, true] {
            let mut cfg = cfg.clone();
            cfg.quoting.event_driven = event_driven;
            let first = fill_lines(&replay(&cfg, &args, &market));
            assert!(first.len() > 20, "only {} fills: the replay proves nothing", first.len());
            for _ in 0..3 {
                let again = fill_lines(&replay(&cfg, &args, &market));
                let diff = first.iter().zip(&again).position(|(a, b)| a != b);
                assert_eq!((again.len(), diff), (first.len(), None), "fills differ, event_driven {event_driven}");
            }
        }
    }

    #[test]
    fn should_halt_on_the_loss_limit_only_when_the_switch_is_on() {
        let mut cfg = shipped_config();
        cfg.risk.daily_loss_pct = dec!(0.0005); // 5 USD: the fees alone reach it
        let t0 = DateTime::parse_from_rfc3339("2026-11-26T10:00:00Z").unwrap().with_timezone(&Utc);
        let market = synthetic_market(t0, 3_000);
        let mut args = args_at(t0, t0 + chrono::Duration::minutes(5));
        assert!(args.loss_halt, "a replay stops like the bot by default");

        let stopped = replay(&cfg, &args, &market);
        let halted_at = stopped.halted_at.expect("halted");
        assert!(halted_at < args.to);
        // A cancel takes up to 160 ms per order: nothing can rest after that.
        let late = stopped.fills.iter().filter(|r| r.at > halted_at + chrono::Duration::milliseconds(400)).count();
        assert_eq!(late, 0, "orders left resting after the halt");

        args.loss_halt = false;
        let full = replay(&cfg, &args, &market);
        assert_eq!(full.halted_at, None);
        assert!(full.fills.iter().any(|r| r.at > halted_at + chrono::Duration::minutes(1)), "keeps trading");
        let csv = run_csv("ETH/USDT", &args, &stopped, &mark_window(&stopped, args.from, args.to));
        assert!(csv.contains(&halted_at.to_rfc3339()), "{csv}");
    }

    /// A print through every price we could quote on that side.
    fn sweep(at: DateTime<Utc>, venue: Venue, side: Side) -> Timed {
        let trade = Trade {
            trade_id: format!("sweep-{at}-{venue}-{side:?}"),
            venue,
            side,
            size: dec!(1000),
            price: if side == Side::Sell { dec!(2000) } else { dec!(4000) },
            timestamp: at,
            is_our_fill: false,
        };
        Timed { at, event: Event::Trade(trade) }
    }

    /// S3R-12 (S3R-26): the halt takes the resting orders off every venue. In a
    /// market that stands still one fill (its fee) breaks the loss limit, and the
    /// next quoting cycle halts on its first Place: the other venues still hold
    /// their quotes then. The random market above halts at a moment when nothing
    /// rests, so it cannot show this.
    #[test]
    fn should_cancel_the_resting_orders_on_every_venue_when_the_replay_halts() {
        let mut cfg = shipped_config();
        cfg.risk.daily_loss_pct = dec!(0.00001); // 0.10 USD
        let t0 = DateTime::parse_from_rfc3339("2026-11-26T10:00:00Z").unwrap().with_timezone(&Utc);
        let ms = |n: i64| t0 + chrono::Duration::milliseconds(n);
        let level = |px: Decimal| Level::new(px, dec!(0.5));
        let (hit_at, sweep_at) = (ms(2_250), ms(3_250)); // between two quoting cycles
        let mut market = Vec::new();
        for i in 0..40 {
            for venue in Venue::ALL {
                let book = Orderbook {
                    venue,
                    bids: (0..20).map(|k| level(dec!(2999.95) - Decimal::from(k) / dec!(10))).collect(),
                    asks: (0..20).map(|k| level(dec!(3000.05) + Decimal::from(k) / dec!(10))).collect(),
                    timestamp: ms(i * 100),
                    sequence: 0,
                };
                market.push(Timed { at: ms(i * 100), event: Event::Book(book) });
            }
        }
        market.push(sweep(hit_at, Venue::Coinbase, Side::Sell));
        for venue in Venue::ALL {
            market.extend([Side::Sell, Side::Buy].map(|side| sweep(sweep_at, venue, side)));
        }
        market.sort_by_key(|t| t.at);
        let swept = |c: &Collected| c.fills.iter().filter(|r| r.at >= sweep_at).map(|r| (r.fill.venue, r.fill.side)).collect::<Vec<_>>();

        let mut args = args_at(t0, t0 + chrono::Duration::minutes(1));
        let stopped = replay(&cfg, &args, &market);
        let halted_at = stopped.halted_at.expect("halted");
        // A cancel is one round trip of up to 160 ms: done before the sweep.
        assert!(halted_at > hit_at && halted_at + chrono::Duration::milliseconds(400) < sweep_at, "{halted_at}");
        assert_eq!(stopped.fills.len(), 1, "left resting after the halt: {:?}", swept(&stopped));

        args.loss_halt = false;
        let venues: HashSet<Venue> = swept(&replay(&cfg, &args, &market)).into_iter().map(|(v, _)| v).collect();
        assert_eq!(venues.len(), 3, "without a halt the sweep finds our orders on every venue");
    }

    #[test]
    fn should_mark_the_open_inventory_at_the_window_ends() {
        let t0 = DateTime::parse_from_rfc3339("2026-11-26T10:00:00Z").unwrap().with_timezone(&Utc);
        let rec = |mins: i64, side, price| {
            let at = t0 + chrono::Duration::minutes(mins);
            FillRec { fill: Fill { timestamp: at, ..fill(side, price, price, dec!(0), dec!(0.5)) }, at }
        };
        let c = Collected {
            // Warmup buys 1; the window buys 1 more; the last fill is outside.
            fills: vec![rec(-5, Side::Buy, dec!(90)), rec(5, Side::Buy, dec!(100)), rec(70, Side::Sell, dec!(1))],
            mid_start: Some(dec!(101)),
            mid_end: Some(dec!(95)),
            ..Collected::default()
        };
        let m = mark_window(&c, t0, t0 + chrono::Duration::hours(1));
        // -100 - 0.5 fee + 2 x 95 - 1 x 101 = -11.5
        assert_eq!(m, Mark { inventory_start: dec!(1), inventory_end: dec!(2), notional: dec!(100), net_usd: dec!(-11.5) });
    }
}
