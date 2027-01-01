//! Deep local order book for the terminal ladder (F2-06).
//!
//! [`DepthSync`] keeps a [`LocalBook`] continuous with Binance's rules: buffer
//! diffs until the REST snapshot arrives, drop the diffs the snapshot already
//! contains, bridge the snapshot with the first diff that covers it, and chain
//! every later diff to the one before; a break is a gap -> resync. The rules
//! differ by venue ([`DepthRule`]): USD-M drops `u < lastUpdateId`, bridges with
//! `U <= lastUpdateId <= u` and chains by `pu == previous u`; spot drops
//! `u <= lastUpdateId`, bridges with `U <= lastUpdateId + 1 <= u` and chains by
//! `U == previous u + 1` (spot diffs have no `pu`).
//! Each level remembers since when it has been resting (`since`, ms).
//!
//! [`run`] is the per-symbol task: it feeds the sync from
//! `connectors::binance_depth`, aggregates rows at `step x tick` server-side
//! and publishes `tm_depth` frames at most every 50 ms (<= 20 Hz), delta-encoded
//! against the previous frame, with a full frame every 2 s, after a resync and
//! after a step change.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dashboard_api::serializers::{TmDensLvlDto, TmDensityDto, TmDepthDto, TmIcebergDto, TmWsOut};
use dashboard_api::terminal::encode_ws;
use rust_decimal::Decimal;
use shared_core::math::decimal::to_f64;
use tokio::sync::{broadcast, mpsc};
use tracing::{info, warn};

use super::density_scan::DensityScan;
use crate::platform::connectors::binance_depth::{DepthCtl, DepthDiff, DepthMsg, DepthSnapshot};
use crate::platform::indicators::density::{thresholds, Density, DensityMode, DensityTracker, VOL_WINDOW_MS};
use crate::platform::indicators::iceberg::{IcebergCfg, IcebergDetector};
use crate::platform::indicators::Print;

/// Buffered diffs kept while waiting for a snapshot (~3 min at 10 Hz).
const MAX_BUFFER: usize = 2000;
/// Density / iceberg frames every this many 50 ms timer ticks (2 Hz).
const FLOW_EVERY: u64 = 10;
/// The walls for the alerts are looked up every this many 50 ms timer ticks (1 Hz).
const WALLS_EVERY: u64 = 20;
/// Rows per side in which walls are looked for; the ladder shows [`BookCfg::rows`], a fraction of a percent on BTC.
const WALL_ROWS: usize = 10_000;
/// Ladder aggregation steps (multiples of the tick).
pub const STEPS: [u32; 4] = [1, 5, 10, 50];

/// `(price, size)` levels of one side.
pub type Levels = Vec<(Decimal, Decimal)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Lvl {
    size: Decimal,
    since: i64,
}

/// One ladder row (aggregated or raw).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub price: Decimal,
    pub size: Decimal,
    /// Oldest `since` (ms) among the levels in the row; 0 in a removal row.
    pub since: i64,
}

/// Price-level book: bids and asks keyed by price.
#[derive(Debug, Default, Clone)]
pub struct LocalBook {
    bids: BTreeMap<Decimal, Lvl>,
    asks: BTreeMap<Decimal, Lvl>,
    /// Last applied update id.
    last: u64,
}

fn apply_side(side: &mut BTreeMap<Decimal, Lvl>, levels: &[(Decimal, Decimal)], ts: i64) {
    for &(price, size) in levels {
        if size.is_zero() {
            side.remove(&price);
        } else {
            side.entry(price).and_modify(|l| l.size = size).or_insert(Lvl { size, since: ts });
        }
    }
}

impl LocalBook {
    fn load(&mut self, s: &DepthSnapshot) {
        let lvl = |v: &[(Decimal, Decimal)]| -> BTreeMap<Decimal, Lvl> {
            v.iter().filter(|(_, q)| !q.is_zero()).map(|&(p, size)| (p, Lvl { size, since: s.ts })).collect()
        };
        // Keep the age of levels that survive a resync.
        let carry = |old: &BTreeMap<Decimal, Lvl>, mut new: BTreeMap<Decimal, Lvl>| {
            for (p, l) in &mut new {
                if let Some(o) = old.get(p) {
                    l.since = o.since;
                }
            }
            new
        };
        self.bids = carry(&self.bids, lvl(&s.bids));
        self.asks = carry(&self.asks, lvl(&s.asks));
        self.last = s.last_update_id;
    }

    fn apply(&mut self, d: &DepthDiff) {
        apply_side(&mut self.bids, &d.bids, d.ts);
        apply_side(&mut self.asks, &d.asks, d.ts);
        self.last = d.last;
    }

    /// Last applied update id.
    #[must_use]
    pub const fn last_update_id(&self) -> u64 {
        self.last
    }

    /// Best `n` raw levels per side (bids descending, asks ascending).
    #[must_use]
    pub fn top(&self, n: usize) -> (Levels, Levels) {
        (
            self.bids.iter().rev().take(n).map(|(p, l)| (*p, l.size)).collect(),
            self.asks.iter().take(n).map(|(p, l)| (*p, l.size)).collect(),
        )
    }

    /// Rows at `bucket` (a multiple of the tick): bids floor to the bucket,
    /// asks ceil, so a bucket never mixes sides. At most `rows` per side.
    #[must_use]
    pub fn aggregate(&self, bucket: Decimal, rows: usize) -> (Vec<Row>, Vec<Row>) {
        fn fold<'a>(it: impl Iterator<Item = (&'a Decimal, &'a Lvl)>, key: impl Fn(Decimal) -> Decimal, rows: usize) -> Vec<Row> {
            let mut out: Vec<Row> = Vec::new();
            for (p, l) in it {
                let k = key(*p);
                match out.last_mut() {
                    Some(r) if r.price == k => {
                        r.size += l.size;
                        r.since = r.since.min(l.since);
                    }
                    _ => {
                        if out.len() == rows {
                            break;
                        }
                        out.push(Row { price: k, size: l.size, since: l.since });
                    }
                }
            }
            out
        }
        if bucket <= Decimal::ZERO {
            return (Vec::new(), Vec::new());
        }
        (
            fold(self.bids.iter().rev(), |p| (p / bucket).floor() * bucket, rows),
            fold(self.asks.iter(), |p| (p / bucket).ceil() * bucket, rows),
        )
    }

    /// Resting size at an exact price (0 when absent).
    #[must_use]
    pub fn level(&self, bid: bool, price: Decimal) -> Decimal {
        let side = if bid { &self.bids } else { &self.asks };
        side.get(&price).map_or(Decimal::ZERO, |l| l.size)
    }
}

/// Which venue's continuity rules [`DepthSync`] applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DepthRule {
    /// Binance USD-M futures (`/fapi`, `depth@100ms` with `pu`). The default: what the terminal feed uses.
    #[default]
    UsdM,
    /// Binance spot (`/api/v3/depth` snapshot, `depth` diffs with `U`/`u` only; also the SBE `DepthDiffStreamEvent`).
    Spot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Buffering diffs, no snapshot yet.
    Unsynced,
    /// Snapshot loaded with this `lastUpdateId`; waiting for the bridging diff.
    AwaitFirst(u64),
    Live,
}

/// Result of feeding the sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Kept (or dropped as stale) while not live.
    Buffered,
    /// The book just became live.
    Synced,
    /// Applied to a live book.
    Applied,
    /// Continuity lost: the book is unsynced; fetch a new snapshot.
    Gap(String),
}

/// Snapshot + diff continuity keeper.
#[derive(Debug)]
pub struct DepthSync {
    rule: DepthRule,
    book: LocalBook,
    state: State,
    buffer: VecDeque<DepthDiff>,
}

impl Default for DepthSync {
    fn default() -> Self {
        Self::new(DepthRule::default())
    }
}

impl DepthSync {
    /// A sync for `rule`; [`DepthSync::default`] is the USD-M one.
    #[must_use]
    pub fn new(rule: DepthRule) -> Self {
        Self { rule, book: LocalBook::default(), state: State::Unsynced, buffer: VecDeque::new() }
    }

    #[must_use]
    pub const fn rule(&self) -> DepthRule {
        self.rule
    }

    #[must_use]
    pub const fn book(&self) -> &LocalBook {
        &self.book
    }

    #[must_use]
    pub fn is_live(&self) -> bool {
        self.state == State::Live
    }

    /// New socket session: everything before it is unusable.
    pub fn reset(&mut self) {
        self.state = State::Unsynced;
        self.buffer.clear();
    }

    fn unsync(&mut self, d: DepthDiff, reason: String) -> Outcome {
        self.state = State::Unsynced;
        self.buffer.clear();
        self.buffer.push_back(d);
        Outcome::Gap(reason)
    }

    /// Feeds one diff.
    pub fn on_diff(&mut self, d: DepthDiff) -> Outcome {
        match self.state {
            State::Unsynced => {
                if self.buffer.len() == MAX_BUFFER {
                    self.buffer.pop_front();
                }
                self.buffer.push_back(d);
                Outcome::Buffered
            }
            State::AwaitFirst(id) => self.bridge(id, d),
            State::Live => self.chain(d),
        }
    }

    /// The snapshot `id` is loaded and `d` is the next diff of the stream.
    fn bridge(&mut self, id: u64, d: DepthDiff) -> Outcome {
        // The first diff to apply must cover the id right after the snapshot's own state: USD-M counts the
        // snapshot's `lastUpdateId` itself (`U <= id <= u`), spot the next one (`U <= id + 1 <= u`).
        let (stale, covers) = match self.rule {
            DepthRule::UsdM => (d.last < id, d.first <= id),
            DepthRule::Spot => (d.last <= id, d.first <= id.saturating_add(1)),
        };
        if stale {
            Outcome::Buffered
        } else if covers {
            self.book.apply(&d);
            self.state = State::Live;
            Outcome::Synced
        } else {
            let r = format!("snapshot {id} older than stream (U={})", d.first);
            self.unsync(d, r)
        }
    }

    /// The book is live and `d` must continue it.
    fn chain(&mut self, d: DepthDiff) -> Outcome {
        let last = self.book.last;
        let continues = match self.rule {
            DepthRule::UsdM => d.prev == last,
            DepthRule::Spot => last.checked_add(1) == Some(d.first),
        };
        if continues {
            self.book.apply(&d);
            return Outcome::Applied;
        }
        let reason = match self.rule {
            DepthRule::UsdM => format!("pu {} != last u {last}", d.prev),
            DepthRule::Spot => format!("U {} != last u {last} + 1", d.first),
        };
        self.unsync(d, reason)
    }

    /// Loads a snapshot and replays the buffer. `Synced` when live,
    /// `Buffered` when still waiting for the bridging diff, `Gap` when the
    /// snapshot is too old (fetch another).
    pub fn on_snapshot(&mut self, s: &DepthSnapshot) -> Outcome {
        self.book.load(s);
        self.state = State::AwaitFirst(s.last_update_id);
        let mut result = Outcome::Buffered;
        let pending: Vec<DepthDiff> = self.buffer.drain(..).collect();
        let mut it = pending.into_iter();
        while let Some(d) = it.next() {
            match self.on_diff(d) {
                Outcome::Gap(r) => {
                    // Keep the rest buffered for the next snapshot.
                    self.buffer.extend(it);
                    return Outcome::Gap(r);
                }
                Outcome::Synced => result = Outcome::Synced,
                Outcome::Buffered | Outcome::Applied => {}
            }
        }
        result
    }
}

/// Delta encoder: remembers the last frame's rows per side.
#[derive(Debug, Default)]
pub struct DeltaEncoder {
    bids: HashMap<Decimal, (Decimal, i64)>,
    asks: HashMap<Decimal, (Decimal, i64)>,
}

fn delta_side(prev: &mut HashMap<Decimal, (Decimal, i64)>, rows: &[Row], full: bool) -> Vec<Row> {
    let next: HashMap<Decimal, (Decimal, i64)> = rows.iter().map(|r| (r.price, (r.size, r.since))).collect();
    let out = if full {
        rows.to_vec()
    } else {
        let mut v: Vec<Row> = rows.iter().filter(|r| prev.get(&r.price) != Some(&(r.size, r.since))).copied().collect();
        v.extend(prev.keys().filter(|p| !next.contains_key(*p)).map(|&price| Row { price, size: Decimal::ZERO, since: 0 }));
        v
    };
    *prev = next;
    out
}

impl DeltaEncoder {
    /// Rows to send: all of them when `full`, else changed rows plus
    /// removals (`size` 0).
    pub fn encode(&mut self, bids: &[Row], asks: &[Row], full: bool) -> (Vec<Row>, Vec<Row>) {
        (delta_side(&mut self.bids, bids, full), delta_side(&mut self.asks, asks, full))
    }
}

/// Applies a delta frame to a client-side copy (used by tests; the UI mirrors it).
pub fn apply_delta(book: &mut BTreeMap<Decimal, (Decimal, i64)>, rows: &[Row], full: bool) {
    if full {
        book.clear();
    }
    for r in rows {
        if r.size.is_zero() {
            book.remove(&r.price);
        } else {
            book.insert(r.price, (r.size, r.since));
        }
    }
}

/// Book task tunables.
#[derive(Debug, Clone)]
pub struct BookCfg {
    /// Rows per side in a frame.
    pub rows: usize,
    /// Minimum spacing of frames (50 ms = 20 Hz).
    pub min_interval: Duration,
    /// Full frame at least this often (late joiners).
    pub full_every: Duration,
    /// Continuity rules of the diff feed: USD-M (the terminal's feed) unless the book is fed from spot.
    pub rule: DepthRule,
}

impl Default for BookCfg {
    fn default() -> Self {
        Self { rows: 500, min_interval: Duration::from_millis(50), full_every: Duration::from_secs(2), rule: DepthRule::default() }
    }
}

fn wire(rows: &[Row]) -> Vec<(f64, f64, i64)> {
    rows.iter().map(|r| (to_f64(r.price), to_f64(r.size), r.since)).collect()
}

/// Valid step (a member of [`STEPS`], else 1).
#[must_use]
pub fn clamp_step(step: u32) -> u32 {
    if STEPS.contains(&step) {
        step
    } else {
        1
    }
}

/// Density and iceberg settings of one symbol, changed by `POST /api/tm/watch`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FlowCfg {
    pub density: DensityMode,
    pub iceberg: IcebergCfg,
}

impl FlowCfg {
    /// Name of the density mode as the UI shows it.
    #[must_use]
    pub const fn mode_name(&self) -> &'static str {
        match self.density {
            DensityMode::Median { .. } => "median",
            DensityMode::Volume { .. } => "volume",
            DensityMode::Manual { .. } => "manual",
        }
    }
}

/// Thresholds by the name of the mode, as the API sends them.
#[must_use]
pub fn density_mode(name: &str, big: Decimal, huge: Decimal) -> DensityMode {
    match name {
        "volume" => DensityMode::Volume { k_big: big, k_huge: huge },
        "manual" => DensityMode::Manual { big, huge },
        _ => DensityMode::Median { k_big: big, k_huge: huge },
    }
}

/// How a density alert looks at the book (TERM-04): its own step and thresholds, whatever the ladder shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WallCfg {
    /// Row height in ticks.
    pub step: u32,
    pub mode: DensityMode,
}

/// The densities of one [`WallCfg`] in a live book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Walls {
    pub cfg: WallCfg,
    /// Time of the last change of the book, ms.
    pub ts: i64,
    pub rows: Vec<Density>,
}

/// Exchange of walls with the engine: it says which views it wants, the book task fills them in.
#[derive(Debug, Default)]
pub struct WallBoard {
    pub want: Vec<WallCfg>,
    /// Empty while the book is not live.
    pub seen: Vec<Walls>,
}

/// Live knobs of a book task.
#[derive(Debug, Clone, Default)]
pub struct BookShared {
    /// Ladder step in ticks.
    pub step: Arc<AtomicU32>,
    pub flow: Arc<Mutex<FlowCfg>>,
    pub walls: Arc<Mutex<WallBoard>>,
    /// The density screener reads the full book of an open symbol (TERM-05).
    pub scan: Option<Arc<DensityScan>>,
}

/// Inputs and output of a book task.
pub struct BookIo {
    pub ctl: Arc<DepthCtl>,
    pub rx: mpsc::Receiver<DepthMsg>,
    /// Trade prints of the symbol (densities touches, icebergs).
    pub prints: mpsc::Receiver<Print>,
    pub out: broadcast::Sender<Arc<Vec<u8>>>,
}

/// Densities + icebergs state of a book task.
#[derive(Default)]
struct FlowState {
    dens: DensityTracker,
    ice: IcebergDetector,
    /// First print, ms: before a whole window the volume per minute is too low.
    first_print: Option<i64>,
}

impl FlowState {
    fn on_diff(&mut self, d: &DepthDiff) {
        for &(p, q) in &d.bids {
            self.ice.on_level(true, p, q);
        }
        for &(p, q) in &d.asks {
            self.ice.on_level(false, p, q);
        }
    }

    fn on_print(&mut self, p: &Print, book: &LocalBook, bucket: Decimal) {
        self.first_print.get_or_insert(p.ts);
        self.ice.on_print(p, book.level(!p.buy, p.price));
        if bucket > Decimal::ZERO {
            self.dens.on_print(p, (p.price / bucket).floor() * bucket, (p.price / bucket).ceil() * bucket);
        }
    }

    /// The densities as one alert setting sees them; the thresholds come from the `near` rows next to the spread, as on
    /// the ladder. `None`: volume thresholds before their window is full.
    fn walls(&self, cfg: WallCfg, tick: Decimal, ts: i64, book: &LocalBook, near: usize) -> Option<Walls> {
        if matches!(cfg.mode, DensityMode::Volume { .. }) && self.first_print.is_none_or(|t| ts - t < VOL_WINDOW_MS) {
            return None;
        }
        let (bids, asks) = book.aggregate(tick * Decimal::from(clamp_step(cfg.step)), WALL_ROWS);
        let sizes: Vec<Decimal> = bids.iter().take(near).chain(asks.iter().take(near)).map(|r| r.size).collect();
        let tri = |v: &[Row]| v.iter().map(|r| (r.price, r.size, r.since)).collect::<Vec<_>>();
        let rows = DensityTracker::default().evaluate(&tri(&bids), &tri(&asks), thresholds(cfg.mode, &sizes, self.dens.vol_per_min()));
        Some(Walls { cfg, ts, rows })
    }

    /// Density frame + iceberg events (2 Hz).
    fn frames(&mut self, symbol: &str, ts: i64, (st, bucket): (u32, Decimal), book: &LocalBook, cfg: FlowCfg, rows: usize) -> Vec<TmWsOut> {
        let (bids, asks) = book.aggregate(bucket, rows);
        let sizes: Vec<Decimal> = bids.iter().chain(&asks).map(|r| r.size).collect();
        let thr = thresholds(cfg.density, &sizes, self.dens.vol_per_min());
        // No iceberg minimum set: only absorptions of at least a density count.
        let ice = IcebergCfg { min_size: if cfg.iceberg.min_size.is_zero() { thr.big } else { cfg.iceberg.min_size }, ..cfg.iceberg };
        self.ice = std::mem::take(&mut self.ice).with_cfg(ice);
        let tri = |v: &[Row]| v.iter().map(|r| (r.price, r.size, r.since)).collect::<Vec<_>>();
        let levels = self.dens.evaluate(&tri(&bids), &tri(&asks), thr);
        let mut out = vec![TmWsOut::TmDensity(TmDensityDto {
            symbol: symbol.to_string(),
            ts,
            step: st,
            mode: cfg.mode_name().to_string(),
            big: to_f64(thr.big),
            huge: to_f64(thr.huge),
            median: to_f64(thr.median),
            vol_min: to_f64(self.dens.vol_per_min()),
            levels: levels
                .iter()
                .map(|d| TmDensLvlDto { p: to_f64(d.price), s: to_f64(d.size), bid: d.bid, huge: d.huge, since: d.since, touches: d.touches })
                .collect(),
        })];
        for i in self.ice.poll(ts, |bid, p| book.level(bid, p)) {
            out.push(TmWsOut::TmIceberg(TmIcebergDto {
                symbol: symbol.to_string(),
                ts: i.ts,
                p: to_f64(i.price),
                bid: i.bid,
                traded: to_f64(i.traded),
                shown: to_f64(i.shown),
                refills: i.refills,
            }));
        }
        out
    }
}

/// Per-symbol book task: sync, aggregate, publish. Ends when `rx` closes.
#[allow(clippy::too_many_lines)]
pub async fn run(symbol: String, tick: Decimal, shared: BookShared, io: BookIo, cfg: BookCfg) {
    let BookIo { ctl, mut rx, mut prints, out } = io;
    let step = shared.step;
    let mut flow = FlowState::default();
    let mut ticks: u64 = 0;
    let mut sync = DepthSync::new(cfg.rule);
    let mut enc = DeltaEncoder::default();
    let mut timer = tokio::time::interval(cfg.min_interval);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = false;
    let mut force_full = true;
    let mut sent_step = 0u32;
    let mut last_full = tokio::time::Instant::now();
    let mut last_ts = 0i64;
    let mut scan_due = false;
    loop {
        tokio::select! {
            msg = rx.recv() => {
                let Some(msg) = msg else { return };
                let outcome = match msg {
                    DepthMsg::Reset(reason) => {
                        info!(symbol, %reason, "depth book reset");
                        sync.reset();
                        Outcome::Buffered
                    }
                    DepthMsg::Diff(d) => {
                        last_ts = d.ts;
                        if sync.is_live() {
                            flow.on_diff(&d);
                        }
                        sync.on_diff(d)
                    }
                    DepthMsg::Snapshot(s) => { last_ts = last_ts.max(s.ts); sync.on_snapshot(&s) }
                };
                match outcome {
                    Outcome::Gap(reason) => {
                        warn!(symbol, %reason, "depth gap, resyncing");
                        ctl.resync.notify_one();
                        force_full = true;
                        dirty = true;
                    }
                    Outcome::Synced => {
                        info!(symbol, last = sync.book().last_update_id(), "depth book synced");
                        force_full = true;
                        dirty = true;
                    }
                    Outcome::Applied => dirty = true,
                    Outcome::Buffered => {}
                }
                scan_due |= sync.is_live();
            }
            Some(p) = prints.recv() => {
                if sync.is_live() {
                    let bucket = tick * Decimal::from(clamp_step(step.load(Ordering::Relaxed)));
                    flow.on_print(&p, sync.book(), bucket);
                }
            }
            _ = timer.tick() => {
                let st = clamp_step(step.load(Ordering::Relaxed));
                ticks += 1;
                if sync.is_live() && ticks.is_multiple_of(FLOW_EVERY) {
                    let fc = shared.flow.lock().map(|g| *g).unwrap_or_default();
                    for m in flow.frames(&symbol, last_ts, (st, tick * Decimal::from(st)), sync.book(), fc, cfg.rows) {
                        if let Some(bytes) = encode_ws(&m) {
                            let _ = out.send(bytes);
                        }
                    }
                }
                if ticks.is_multiple_of(WALLS_EVERY) {
                    let want = shared.walls.lock().map(|g| g.want.clone()).unwrap_or_default();
                    if !want.is_empty() {
                        let seen = if sync.is_live() {
                            want.iter().filter_map(|w| flow.walls(*w, tick, last_ts, sync.book(), cfg.rows)).collect()
                        } else {
                            Vec::new()
                        };
                        if let Ok(mut g) = shared.walls.lock() {
                            g.seen = seen;
                        }
                    }
                }
                // Only a book that changed since the last time: a silent socket must not look fresh.
                if let Some(s) = shared.scan.as_ref().filter(|s| ticks.is_multiple_of(WALLS_EVERY) && scan_due && sync.is_live() && s.wants(&symbol)) {
                    let (bids, asks) = sync.book().top(WALL_ROWS);
                    s.on_book(&symbol, &bids, &asks, true, chrono::Utc::now().timestamp_millis());
                    scan_due = false;
                }
                let full = force_full || st != sent_step || last_full.elapsed() >= cfg.full_every;
                if !(dirty || full) {
                    continue;
                }
                let bucket = tick * Decimal::from(st);
                let (bids, asks) = if sync.is_live() { sync.book().aggregate(bucket, cfg.rows) } else { (Vec::new(), Vec::new()) };
                let (bids, asks) = enc.encode(&bids, &asks, full);
                if !full && bids.is_empty() && asks.is_empty() {
                    dirty = false;
                    continue;
                }
                let dto = TmDepthDto {
                    symbol: symbol.clone(),
                    ts: last_ts,
                    step: st,
                    bucket: to_f64(bucket),
                    full,
                    synced: sync.is_live(),
                    bids: wire(&bids),
                    asks: wire(&asks),
                };
                if let Some(bytes) = encode_ws(&TmWsOut::TmDepth(dto)) {
                    let _ = out.send(bytes);
                }
                if full {
                    last_full = tokio::time::Instant::now();
                    force_full = false;
                    sent_step = st;
                }
                dirty = false;
            }
        }
    }
}

/// A running book: its knobs, its print input and its tasks (abort to stop).
pub struct DepthHandle {
    pub shared: BookShared,
    pub prints: mpsc::Sender<Print>,
    pub tasks: Vec<tokio::task::JoinHandle<()>>,
}

/// Starts the feed + book tasks for one symbol.
#[must_use]
pub fn spawn(symbol: &str, tick: Decimal, http: reqwest::Client, out: broadcast::Sender<Arc<Vec<u8>>>, scan: Option<Arc<DensityScan>>) -> DepthHandle {
    let ctl = Arc::new(DepthCtl::default());
    let (tx, rx) = mpsc::channel(4096);
    let (ptx, prx) = mpsc::channel(16_384);
    let shared = BookShared { step: Arc::new(AtomicU32::new(1)), scan, ..BookShared::default() };
    let io = BookIo { ctl: ctl.clone(), rx, prints: prx, out };
    let tasks = vec![
        tokio::spawn(crate::platform::connectors::binance_depth::run(symbol.to_string(), http, ctl, tx)),
        tokio::spawn(run(symbol.to_string(), tick, shared.clone(), io, BookCfg::default())),
    ];
    DepthHandle { shared, prints: ptx, tasks }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn diff(first: u64, last: u64, prev: u64, bids: &[(Decimal, Decimal)], asks: &[(Decimal, Decimal)]) -> DepthDiff {
        let ts = i64::try_from(last).unwrap_or(i64::MAX);
        DepthDiff { first, last, prev, ts, bids: bids.to_vec(), asks: asks.to_vec() }
    }

    fn snap(id: u64) -> DepthSnapshot {
        DepthSnapshot {
            last_update_id: id,
            ts: 1,
            bids: vec![(dec!(100.0), dec!(1)), (dec!(99.9), dec!(2)), (dec!(99.5), dec!(3))],
            asks: vec![(dec!(100.1), dec!(1)), (dec!(100.2), dec!(2)), (dec!(100.7), dec!(5))],
        }
    }

    // Recorded-shape frames parsed through the connector parser.
    fn frame(u_first: u64, u: u64, pu: u64, bid: &str, size: &str) -> DepthDiff {
        let text = format!(
            r#"{{"stream":"btcusdt@depth@100ms","data":{{"e":"depthUpdate","E":1,"T":{u},"s":"BTCUSDT","U":{u_first},"u":{u},"pu":{pu},"b":[["{bid}","{size}"]],"a":[]}}}}"#
        );
        crate::platform::connectors::binance_depth::parse_diff(&text).unwrap()
    }

    #[test]
    fn should_buffer_until_snapshot_then_bridge_and_apply() {
        let mut s = DepthSync::default();
        assert_eq!(s.on_diff(frame(90, 95, 89, "100.0", "7")), Outcome::Buffered); // u < id: dropped at snapshot
        assert_eq!(s.on_diff(frame(96, 105, 95, "99.9", "0")), Outcome::Buffered); // bridges id 100
        assert_eq!(s.on_snapshot(&snap(100)), Outcome::Synced);
        assert!(s.is_live());
        let (b, _) = s.book().top(5);
        assert_eq!(b, vec![(dec!(100.0), dec!(1)), (dec!(99.5), dec!(3))], "stale diff skipped, bridging diff applied");
        assert_eq!(s.on_diff(frame(106, 110, 105, "100.0", "4")), Outcome::Applied);
        assert_eq!(s.book().top(1).0, vec![(dec!(100.0), dec!(4))]);
        assert_eq!(s.book().last_update_id(), 110);
    }

    #[test]
    fn should_wait_for_bridging_diff_when_buffer_is_older_than_snapshot() {
        let mut s = DepthSync::default();
        s.on_diff(diff(90, 95, 89, &[], &[]));
        assert_eq!(s.on_snapshot(&snap(100)), Outcome::Buffered);
        assert_eq!(s.on_diff(diff(96, 99, 95, &[(dec!(1), dec!(1))], &[])), Outcome::Buffered);
        assert_eq!(s.on_diff(diff(100, 102, 99, &[], &[])), Outcome::Synced);
    }

    #[test]
    fn should_report_gap_on_broken_pu_chain_and_resync() {
        let mut s = DepthSync::default();
        s.on_diff(diff(96, 105, 95, &[], &[]));
        assert_eq!(s.on_snapshot(&snap(100)), Outcome::Synced);
        // pu 107 != last u 105: a frame was lost.
        let lost = diff(108, 112, 107, &[(dec!(100.0), dec!(9))], &[]);
        assert!(matches!(s.on_diff(lost), Outcome::Gap(_)));
        assert!(!s.is_live());
        assert_eq!(s.on_diff(diff(113, 115, 112, &[], &[])), Outcome::Buffered);
        // New snapshot 110 -> the kept 108..112 frame bridges it.
        assert_eq!(s.on_snapshot(&snap(110)), Outcome::Synced);
        assert_eq!(s.book().top(1).0, vec![(dec!(100.0), dec!(9))]);
        assert_eq!(s.book().last_update_id(), 115);
    }

    #[test]
    fn should_report_gap_when_snapshot_is_older_than_the_stream() {
        let mut s = DepthSync::default();
        s.on_diff(diff(120, 125, 119, &[], &[]));
        assert!(matches!(s.on_snapshot(&snap(100)), Outcome::Gap(_)));
        assert_eq!(s.on_snapshot(&snap(122)), Outcome::Synced);
    }

    #[test]
    fn should_track_level_age_and_keep_it_across_size_changes() {
        let mut s = DepthSync::default();
        s.on_diff(diff(96, 105, 95, &[(dec!(98.0), dec!(4))], &[]));
        s.on_snapshot(&snap(100));
        s.on_diff(diff(106, 110, 105, &[(dec!(98.0), dec!(6))], &[]));
        let (bids, _) = s.book().aggregate(dec!(0.1), 10);
        let r98 = bids.iter().find(|r| r.price == dec!(98.0)).unwrap();
        assert_eq!((r98.size, r98.since), (dec!(6), 105), "age from first appearance, size updated");
        let r100 = bids.iter().find(|r| r.price == dec!(100.0)).unwrap();
        assert_eq!(r100.since, 1, "snapshot levels age from the snapshot");
    }

    #[test]
    fn should_aggregate_bids_down_and_asks_up_to_the_bucket() {
        let mut s = DepthSync::default();
        s.on_diff(diff(96, 105, 95, &[], &[]));
        s.on_snapshot(&snap(100));
        let (b, a) = s.book().aggregate(dec!(0.5), 10);
        // bids 100.0 -> 100.0, 99.9 + 99.5 -> 99.5 ; asks 100.1 + 100.2 -> 100.5, 100.7 -> 101.0
        assert_eq!(b.iter().map(|r| (r.price, r.size)).collect::<Vec<_>>(), vec![(dec!(100.0), dec!(1)), (dec!(99.5), dec!(5))]);
        assert_eq!(a.iter().map(|r| (r.price, r.size)).collect::<Vec<_>>(), vec![(dec!(100.5), dec!(3)), (dec!(101.0), dec!(5))]);
        assert_eq!(s.book().aggregate(dec!(0.5), 1).0.len(), 1, "row cap");
        assert_eq!(clamp_step(7), 1);
        assert_eq!(clamp_step(50), 50);
    }

    /// TERM-04: the alerts see walls beyond the rows of the ladder, with their own step and thresholds.
    #[tokio::test]
    async fn should_show_the_walls_an_alert_asks_for_while_the_book_is_live() {
        let (tx, rx) = mpsc::channel(16);
        let (_ptx, prints) = mpsc::channel(16);
        let (out, _keep) = broadcast::channel(1024);
        let shared = BookShared::default();
        let cfg = WallCfg { step: 1, mode: density_mode("median", dec!(20), dec!(60)) };
        let by_volume = WallCfg { step: 1, mode: density_mode("volume", dec!(1), dec!(2)) };
        shared.walls.lock().unwrap().want = vec![cfg, by_volume];
        let io = BookIo { ctl: Arc::new(DepthCtl::default()), rx, prints, out };
        let task = tokio::spawn(run("BTCUSDT".into(), dec!(0.1), shared.clone(), io, BookCfg { rows: 2, ..BookCfg::default() }));
        tx.send(DepthMsg::Snapshot(snap(100))).await.unwrap();
        tx.send(DepthMsg::Diff(diff(99, 105, 98, &[(dec!(98), dec!(31))], &[(dec!(102), dec!(200))]))).await.unwrap();
        let seen = |want: bool| {
            let walls = shared.walls.clone();
            async move {
                for _ in 0..100 {
                    let s = walls.lock().unwrap().seen.clone();
                    if s.is_empty() != want {
                        return s;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                panic!("walls seen: still not {want}");
            }
        };
        let s = seen(true).await;
        assert_eq!(s.len(), 1, "a minute of volume is not known yet");
        assert_eq!((s[0].cfg, s[0].ts), (cfg, 105));
        // Median of the two rows next to the spread on each side: 1.5.
        let rows: Vec<_> = s[0].rows.iter().map(|d| (d.price, d.bid, d.huge)).collect();
        assert_eq!(rows, [(dec!(98), true, false), (dec!(102), false, true)]);
        tx.send(DepthMsg::Reset("test".into())).await.unwrap();
        seen(false).await;
        task.abort();
    }

    #[tokio::test]
    async fn should_give_the_full_book_to_the_screener_only_when_it_changed() {
        use crate::platform::terminal::density_scan::ScanCfg;
        let scan = DensityScan::new(ScanCfg { max_symbols: 1, min_ratio: dec!(20), min_usd: dec!(1000) });
        scan.set_symbols(&["BTCUSDT".to_string()]);
        let (tx, rx) = mpsc::channel(16);
        let (_ptx, prints) = mpsc::channel(16);
        let (out, _keep) = broadcast::channel(1024);
        let shared = BookShared { scan: Some(scan.clone()), ..BookShared::default() };
        let io = BookIo { ctl: Arc::new(DepthCtl::default()), rx, prints, out };
        let task = tokio::spawn(run("BTCUSDT".into(), dec!(0.1), shared, io, BookCfg::default()));
        tx.send(DepthMsg::Snapshot(snap(100))).await.unwrap();
        tx.send(DepthMsg::Diff(diff(99, 105, 98, &[], &[(dec!(102), dec!(200))]))).await.unwrap();
        tokio::time::sleep(Duration::from_millis(2_500)).await;
        // The socket says nothing more: the row is as old as the last change, whatever the task does every second.
        let t = scan.table(chrono::Utc::now().timestamp_millis());
        assert_eq!(t.rows.iter().map(|r| (r.price, r.deep)).collect::<Vec<_>>(), vec![(102.0, true)], "{t:?}");
        assert!(t.rows[0].book_age_s >= 1, "{t:?}");
        task.abort();
    }

    #[test]
    fn should_delta_encode_changes_and_removals_that_rebuild_the_frame() {
        let r = |p: Decimal, q: Decimal| Row { price: p, size: q, since: 5 };
        let mut enc = DeltaEncoder::default();
        let mut client = BTreeMap::new();
        let f1 = vec![r(dec!(100), dec!(1)), r(dec!(99), dec!(2)), r(dec!(98), dec!(3))];
        let (b, _) = enc.encode(&f1, &[], true);
        apply_delta(&mut client, &b, true);
        let f2 = vec![r(dec!(100), dec!(1)), r(dec!(99), dec!(4)), r(dec!(97), dec!(1))];
        let (b, a) = enc.encode(&f2, &[], false);
        assert_eq!(b.len(), 3, "99 changed, 97 new, 98 removed; 100 unchanged: {b:?}");
        assert!(a.is_empty());
        apply_delta(&mut client, &b, false);
        let rebuilt: Vec<Row> = client.iter().rev().map(|(p, (q, s))| Row { price: *p, size: *q, since: *s }).collect();
        assert_eq!(rebuilt, f2);
        assert!(enc.encode(&f2, &[], false).0.is_empty(), "no change -> empty delta");
    }

    // ---- venue rules (CODE-04) ------------------------------------------------------------------------------------

    fn spot() -> DepthSync {
        DepthSync::new(DepthRule::Spot)
    }

    /// A spot diff: `U`, `u`, no `pu` (the field is `U - 1`, as the SBE mapping sets it, or anything else).
    fn sdiff(first: u64, last: u64, price: Decimal, size: Decimal) -> DepthDiff {
        diff(first, last, 0, &[(price, size)], &[])
    }

    #[test]
    fn should_default_to_the_usdm_rule() {
        assert_eq!(DepthSync::default().rule(), DepthRule::UsdM);
        assert_eq!(BookCfg::default().rule, DepthRule::UsdM);
        assert_eq!(spot().rule(), DepthRule::Spot);
    }

    #[test]
    fn should_not_bridge_usdm_with_a_diff_that_starts_after_the_snapshot_id() {
        // USD-M needs U <= id <= u: a first diff at id + 1 leaves id uncovered, so it asks for a new snapshot.
        let mut s = DepthSync::default();
        assert_eq!(s.on_snapshot(&snap(100)), Outcome::Buffered);
        assert!(matches!(s.on_diff(diff(101, 105, 100, &[], &[])), Outcome::Gap(_)));
        assert!(!s.is_live());
    }

    #[test]
    fn should_bridge_usdm_at_the_snapshot_id_on_both_edges() {
        for (first, last) in [(100, 100), (100, 104), (95, 100), (96, 105)] {
            let mut s = DepthSync::default();
            s.on_snapshot(&snap(100));
            assert_eq!(s.on_diff(diff(first, last, first - 1, &[], &[])), Outcome::Synced, "U={first} u={last}");
            assert_eq!(s.book().last_update_id(), last);
        }
        // u < id is already in the snapshot.
        let mut s = DepthSync::default();
        s.on_snapshot(&snap(100));
        assert_eq!(s.on_diff(diff(95, 99, 94, &[], &[])), Outcome::Buffered);
    }

    #[test]
    fn should_bridge_spot_with_a_diff_that_starts_right_after_the_snapshot() {
        // The case the USD-M rule turns into a needless second snapshot.
        let mut s = spot();
        assert_eq!(s.on_snapshot(&snap(100)), Outcome::Buffered);
        assert_eq!(s.on_diff(sdiff(101, 105, dec!(99.9), dec!(0))), Outcome::Synced);
        assert!(s.is_live());
        assert_eq!(s.book().last_update_id(), 105);
        assert_eq!(s.book().top(5).0, vec![(dec!(100.0), dec!(1)), (dec!(99.5), dec!(3))], "bridging diff applied");
        assert_eq!(s.on_diff(sdiff(106, 106, dec!(100.0), dec!(4))), Outcome::Applied);
        assert_eq!(s.book().top(1).0, vec![(dec!(100.0), dec!(4))]);
    }

    #[test]
    fn should_bridge_spot_with_an_overlapping_diff() {
        // U <= id < u: the part the snapshot has is applied again, which is harmless (absolute sizes).
        for (first, last) in [(96, 105), (100, 101), (101, 101), (50, 101)] {
            let mut s = spot();
            s.on_snapshot(&snap(100));
            assert_eq!(s.on_diff(sdiff(first, last, dec!(100.0), dec!(7))), Outcome::Synced, "U={first} u={last}");
            assert_eq!(s.book().last_update_id(), last);
            assert_eq!(s.book().top(1).0, vec![(dec!(100.0), dec!(7))]);
        }
    }

    #[test]
    fn should_drop_spot_diffs_that_end_at_or_before_the_snapshot_id() {
        // u == id is inside the snapshot already (USD-M would still bridge with it).
        let mut s = spot();
        s.on_snapshot(&snap(100));
        assert_eq!(s.on_diff(sdiff(98, 99, dec!(100.0), dec!(9))), Outcome::Buffered);
        assert_eq!(s.on_diff(sdiff(100, 100, dec!(100.0), dec!(9))), Outcome::Buffered);
        assert!(!s.is_live());
        assert_eq!(s.book().top(1).0, vec![(dec!(100.0), dec!(1))], "snapshot untouched");
        assert_eq!(s.on_diff(sdiff(101, 102, dec!(100.0), dec!(2))), Outcome::Synced);
        assert_eq!(s.book().top(1).0, vec![(dec!(100.0), dec!(2))]);
    }

    #[test]
    fn should_report_a_spot_gap_when_the_stream_starts_beyond_id_plus_one() {
        let mut s = spot();
        s.on_snapshot(&snap(100));
        assert!(matches!(s.on_diff(sdiff(102, 105, dec!(100.0), dec!(9))), Outcome::Gap(_)), "id + 2 leaves update 101 missing");
        assert!(!s.is_live());
        // The diff is kept for the next snapshot, which it bridges (U = 102 = 101 + 1).
        assert_eq!(s.on_snapshot(&snap(101)), Outcome::Synced);
        assert_eq!(s.book().last_update_id(), 105);
    }

    #[test]
    fn should_bridge_spot_from_the_buffer_without_a_second_snapshot() {
        let mut s = spot();
        assert_eq!(s.on_diff(sdiff(90, 95, dec!(100.0), dec!(7))), Outcome::Buffered);
        assert_eq!(s.on_diff(sdiff(96, 100, dec!(99.9), dec!(7))), Outcome::Buffered); // u == id: in the snapshot
        assert_eq!(s.on_diff(sdiff(101, 108, dec!(99.9), dec!(0))), Outcome::Buffered); // starts right after it
        assert_eq!(s.on_snapshot(&snap(100)), Outcome::Synced);
        assert_eq!(s.book().top(5).0, vec![(dec!(100.0), dec!(1)), (dec!(99.5), dec!(3))]);
        assert_eq!(s.book().last_update_id(), 108);
    }

    #[test]
    fn should_chain_spot_diffs_by_first_id_and_ignore_pu() {
        let mut s = spot();
        s.on_snapshot(&snap(100));
        s.on_diff(sdiff(101, 105, dec!(100.0), dec!(2)));
        // U = last + 1 chains whatever `pu` says (JSON spot has none, SBE maps U - 1, a stale value changes nothing).
        assert_eq!(s.on_diff(diff(106, 106, 12_345, &[(dec!(100.0), dec!(3))], &[])), Outcome::Applied);
        assert_eq!(s.on_diff(diff(107, 110, 106, &[(dec!(100.0), dec!(4))], &[])), Outcome::Applied);
        assert_eq!(s.book().last_update_id(), 110);
        assert_eq!(s.book().top(1).0, vec![(dec!(100.0), dec!(4))]);
    }

    #[test]
    fn should_report_a_spot_gap_on_a_skipped_or_repeated_diff_and_recover() {
        for (first, last) in [(112, 114), (110, 112), (108, 111), (1, 3)] {
            let mut s = spot();
            s.on_snapshot(&snap(100));
            s.on_diff(sdiff(101, 110, dec!(100.0), dec!(2)));
            // pu says "chained" (= last u) on purpose: the spot rule does not read it.
            assert!(matches!(s.on_diff(diff(first, last, 110, &[(dec!(100.0), dec!(9))], &[])), Outcome::Gap(_)), "U={first} u={last}");
            assert!(!s.is_live());
            assert_eq!(s.book().top(1).0, vec![(dec!(100.0), dec!(2))], "the broken diff is not applied");
        }
        // After the gap the diff waits for a new snapshot that it bridges.
        let mut s = spot();
        s.on_snapshot(&snap(100));
        s.on_diff(sdiff(101, 110, dec!(100.0), dec!(2)));
        assert!(matches!(s.on_diff(sdiff(115, 118, dec!(100.0), dec!(9))), Outcome::Gap(_)));
        assert_eq!(s.on_snapshot(&snap(114)), Outcome::Synced);
        assert_eq!(s.book().last_update_id(), 118);
        assert_eq!(s.on_diff(sdiff(119, 120, dec!(100.0), dec!(5))), Outcome::Applied);
    }

    #[test]
    fn should_not_overflow_at_the_top_of_the_id_range() {
        let mut s = spot();
        s.on_snapshot(&snap(u64::MAX));
        assert_eq!(s.on_diff(sdiff(u64::MAX, u64::MAX, dec!(100.0), dec!(2))), Outcome::Buffered);
        let mut s = spot();
        s.on_snapshot(&snap(100));
        s.on_diff(sdiff(101, u64::MAX, dec!(100.0), dec!(2)));
        assert!(matches!(s.on_diff(sdiff(u64::MAX, u64::MAX, dec!(100.0), dec!(3))), Outcome::Gap(_)));
    }

    /// Live: local book after sync equals a later REST snapshot (top 200 per
    /// side, >= 90 % identical once the book has passed the snapshot id).
    #[tokio::test]
    #[ignore = "live Binance public endpoints"]
    async fn live_local_book_matches_rest_snapshot() {
        use crate::platform::connectors::binance_depth::{fetch_snapshot, run as feed};
        let http = reqwest::Client::builder().timeout(Duration::from_secs(10)).build().unwrap();
        let ctl = Arc::new(DepthCtl::default());
        let (tx, mut rx) = mpsc::channel(4096);
        let task = tokio::spawn(feed("BTCUSDT".into(), http.clone(), ctl.clone(), tx));
        let mut s = DepthSync::default();
        let started = tokio::time::Instant::now();
        let mut check: Option<DepthSnapshot> = None;
        while let Some(m) = rx.recv().await {
            assert!(started.elapsed() < Duration::from_mins(1), "timed out");
            // Compare at the frame boundary right before the snapshot id: the
            // local book then trails it by less than one 100 ms frame.
            if let (Some(c), DepthMsg::Diff(d)) = (&check, &m) {
                if s.is_live() && d.last > c.last_update_id && s.book().last_update_id() <= c.last_update_id {
                    let (lb, la) = s.book().top(200);
                    let same = |l: &[(Decimal, Decimal)], r: &[(Decimal, Decimal)]| l.iter().filter(|x| r.contains(x)).count();
                    let (sb, sa) = (same(&lb, &c.bids[..200]), same(&la, &c.asks[..200]));
                    eprintln!("trail {} ids; bids {sb}/200, asks {sa}/200 identical", c.last_update_id - s.book().last_update_id());
                    assert!(sb >= 180 && sa >= 180, "local book diverges from REST: bids {sb}, asks {sa}");
                    break;
                }
            }
            let o = match m {
                DepthMsg::Reset(_) => {
                    s.reset();
                    Outcome::Buffered
                }
                DepthMsg::Diff(d) => s.on_diff(d),
                DepthMsg::Snapshot(sn) => s.on_snapshot(&sn),
            };
            if let Outcome::Gap(r) = o {
                eprintln!("gap: {r}");
                ctl.resync.notify_one();
            }
            if s.is_live() && check.is_none() && started.elapsed() > Duration::from_secs(5) {
                check = Some(fetch_snapshot(&http, "BTCUSDT").await.unwrap());
            }
            // REST can serve a snapshot older than the stream: fetch again.
            if check.as_ref().is_some_and(|c| c.last_update_id < s.book().last_update_id()) {
                eprintln!("snapshot behind the stream, refetching");
                tokio::time::sleep(Duration::from_millis(300)).await;
                check = None;
            }
        }
        task.abort();
    }
}
