//! Deep local order book for the terminal ladder (F2-06).
//!
//! [`DepthSync`] keeps a [`LocalBook`] continuous with Binance's rules: buffer
//! diffs until the REST snapshot arrives, drop diffs with `u < lastUpdateId`,
//! the first applied diff must cover `lastUpdateId` (`U <= id <= u`), and every
//! later diff must chain (`pu == previous u`); a break is a gap -> resync.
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

use crate::platform::connectors::binance_depth::{DepthCtl, DepthDiff, DepthMsg, DepthSnapshot};
use crate::platform::indicators::density::{thresholds, DensityMode, DensityTracker};
use crate::platform::indicators::iceberg::{IcebergCfg, IcebergDetector};
use crate::platform::indicators::Print;

/// Buffered diffs kept while waiting for a snapshot (~3 min at 10 Hz).
const MAX_BUFFER: usize = 2000;
/// Density / iceberg frames every this many 50 ms timer ticks (2 Hz).
const FLOW_EVERY: u64 = 10;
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
    book: LocalBook,
    state: State,
    buffer: VecDeque<DepthDiff>,
}

impl Default for DepthSync {
    fn default() -> Self {
        Self { book: LocalBook::default(), state: State::Unsynced, buffer: VecDeque::new() }
    }
}

impl DepthSync {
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
            State::AwaitFirst(id) => {
                if d.last < id {
                    Outcome::Buffered
                } else if d.first <= id {
                    self.book.apply(&d);
                    self.state = State::Live;
                    Outcome::Synced
                } else {
                    let r = format!("snapshot {id} older than stream (U={})", d.first);
                    self.unsync(d, r)
                }
            }
            State::Live => {
                if d.prev == self.book.last {
                    self.book.apply(&d);
                    Outcome::Applied
                } else {
                    let r = format!("pu {} != last u {}", d.prev, self.book.last);
                    self.unsync(d, r)
                }
            }
        }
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
}

impl Default for BookCfg {
    fn default() -> Self {
        Self { rows: 500, min_interval: Duration::from_millis(50), full_every: Duration::from_secs(2) }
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

/// Live knobs of a book task.
#[derive(Debug, Clone, Default)]
pub struct BookShared {
    /// Ladder step in ticks.
    pub step: Arc<AtomicU32>,
    pub flow: Arc<Mutex<FlowCfg>>,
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
        self.ice.on_print(p, book.level(!p.buy, p.price));
        if bucket > Decimal::ZERO {
            self.dens.on_print(p, (p.price / bucket).floor() * bucket, (p.price / bucket).ceil() * bucket);
        }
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
    let mut sync = DepthSync::default();
    let mut enc = DeltaEncoder::default();
    let mut timer = tokio::time::interval(cfg.min_interval);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = false;
    let mut force_full = true;
    let mut sent_step = 0u32;
    let mut last_full = tokio::time::Instant::now();
    let mut last_ts = 0i64;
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
pub fn spawn(symbol: &str, tick: Decimal, http: reqwest::Client, out: broadcast::Sender<Arc<Vec<u8>>>) -> DepthHandle {
    let ctl = Arc::new(DepthCtl::default());
    let (tx, rx) = mpsc::channel(4096);
    let (ptx, prx) = mpsc::channel(16_384);
    let shared = BookShared { step: Arc::new(AtomicU32::new(1)), flow: Arc::new(Mutex::new(FlowCfg::default())) };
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
        let ts = i64::try_from(last).unwrap();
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
