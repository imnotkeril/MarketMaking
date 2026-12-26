//! `ReplayHost`: drives the core from recorded events, as fast as it can.
//!
//! Two kinds of replay share one driver and the same outputs:
//! - [`replay_capture`]: the exact inputs of a live run; the digest must equal
//!   the live one.
//! - [`HistoryHost`]: rows of a recorded window. What a live host adds to the
//!   market data (ticks, staleness, start, end of warmup, stop) is generated
//!   here from the runtime clock, so the result depends on the rows only.
//!
//! Outputs in the chosen directory: `fills.csv`, `decisions.log` (everything
//! except the market inputs), `equity.csv` (one row per minute), `markouts.csv`
//! and `summary.json`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use shared_core::fees::{FeeSchedule, Role};
use shared_core::market::{ExecEvent, ExecKind, Execution, Instrument, InstrumentId, MdEvent, MdPayload};
use shared_core::types::Side;

use super::capture::{self, Frame};
use super::config::InstanceCfg;
use super::core::{build_account, Denials, Input, InputKind, InstanceCore, RecordKind, State, StepOut};
use super::source_md::{Item, MdRow};
use super::source_pf::Timed;
use super::stats::{Report, Stats, Totals};
use super::store::{EquityPoint, Markout};
use crate::platform::strategies::registry;

/// Clock step of a history replay: resolution of strategy timers, paper
/// latency and staleness when no market data arrives.
pub const TICK_MS: i64 = 100;

/// Generation of a history replay (there is no stored counter to bump).
const GENERATION: u64 = 1;

/// Simulated time after the stop, so the last cancels land.
const DRAIN_SECS: i64 = 5;

/// Result of one replay. Holds nothing that differs between two runs of the
/// same inputs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub instance: String,
    pub strategy: String,
    pub digest: String,
    /// Digest the live host wrote at the end of the capture; `None` for a
    /// history replay and for a capture that was cut.
    pub live_digest: Option<String>,
    /// Runtime clock of the core at creation and at the end.
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub state: State,
    pub inputs: u64,
    /// Times an instrument went stale because its quotes stopped.
    pub holes: u64,
    /// Orders that passed the risk gate.
    pub orders: u64,
    /// Refused orders by code.
    pub refused: BTreeMap<String, u64>,
    pub fills: u64,
    pub maker_fills: u64,
    /// Quote units.
    pub notional: Decimal,
    pub fees: Decimal,
    pub deposit: Decimal,
    /// Marked to the last price, open positions included.
    pub equity: Decimal,
    /// Signed open position per instrument, flat ones left out.
    pub positions: BTreeMap<String, Decimal>,
    /// The same numbers as a live run stores with its equity curve.
    pub stats: Report,
}

/// The core, its output files and the counters of the summary.
struct Driver {
    core: InstanceCore,
    dir: PathBuf,
    fills: BufWriter<File>,
    decisions: BufWriter<File>,
    equity: BufWriter<File>,
    markouts: BufWriter<File>,
    stats: Stats,
    summary: Summary,
}

impl Driver {
    /// `saved`: what the stats go on from.
    fn new(cfg: &InstanceCfg, core: InstanceCore, saved: Option<Totals>, dir: &Path) -> anyhow::Result<Self> {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        let create = |name: &str| {
            let path = dir.join(name);
            File::create(&path).map(BufWriter::new).with_context(|| format!("create {}", path.display()))
        };
        let mut fills = create("fills.csv")?;
        writeln!(fills, "ts,client_id,instrument,side,price,qty,role,fee,remaining")?;
        let mut equity = create("equity.csv")?;
        writeln!(equity, "ts,equity,realized,unrealized,fees,funding,equity_retail")?;
        let mut markouts = create("markouts.csv")?;
        writeln!(markouts, "fill_ts,client_id,fill_no,horizon_s,instrument,side,price,qty,mid,markout_bps")?;
        let stats = Stats::new(cfg, &core, saved);
        let summary = Summary {
            instance: cfg.id.clone(),
            strategy: cfg.strategy.clone(),
            digest: String::new(),
            live_digest: None,
            from: core.now(),
            to: core.now(),
            state: core.state().clone(),
            inputs: 0,
            holes: 0,
            orders: 0,
            refused: BTreeMap::new(),
            fills: 0,
            maker_fills: 0,
            notional: Decimal::ZERO,
            fees: Decimal::ZERO,
            deposit: cfg.deposit,
            equity: cfg.deposit,
            positions: BTreeMap::new(),
            stats: stats.report(core.account()),
        };
        Ok(Self { core, dir: dir.to_owned(), fills, decisions: create("decisions.log")?, equity, markouts, stats, summary })
    }

    /// One input, with a storage that always works.
    fn step(&mut self, input: Input) -> anyhow::Result<()> {
        let mut waiting = self.begin(input)?;
        while waiting {
            waiting = self.resume(&Denials::new(), Ok(()))?;
        }
        Ok(())
    }

    /// `true`: orders wait for [`Self::resume`].
    fn begin(&mut self, input: Input) -> anyhow::Result<bool> {
        self.summary.inputs += 1;
        self.stats.before(&input, &self.core);
        for p in self.stats.take_points() {
            self.point(&p)?;
        }
        for m in self.stats.take_markouts() {
            self.markout(&m)?;
        }
        let out = self.core.step(input)?;
        self.absorb(&out)
    }

    fn resume(&mut self, refused: &Denials, stored: Result<(), String>) -> anyhow::Result<bool> {
        let out = self.core.resume_screened(refused, stored)?;
        self.absorb(&out)
    }

    fn absorb(&mut self, out: &StepOut) -> anyhow::Result<bool> {
        self.stats.after(out, &self.core);
        for r in out.log.iter().filter(|r| r.kind != RecordKind::Input) {
            writeln!(self.decisions, "{}", r.line)?;
        }
        for r in &out.refused {
            *self.summary.refused.entry(r.code.clone()).or_default() += 1;
        }
        self.summary.orders += out.intents.len() as u64;
        for e in &out.executions {
            self.fill(e)?;
        }
        Ok(!out.intents.is_empty())
    }

    fn fill(&mut self, e: &ExecEvent) -> anyhow::Result<()> {
        let ExecKind::Fill(f) = &e.kind else { return Ok(()) };
        let s = &mut self.summary;
        s.fills += 1;
        s.maker_fills += u64::from(f.role == Role::Maker);
        s.fees += f.fee;
        if let Some(i) = self.core.account().exec().instrument(&e.instrument) {
            s.notional += i.notional(f.qty, f.price);
        }
        let ts = e.ts.to_rfc3339_opts(SecondsFormat::Micros, true);
        let side = if e.side == Side::Buy { "buy" } else { "sell" };
        let role = if f.role == Role::Maker { "maker" } else { "taker" };
        let row = [f.price, f.qty].map(|d| d.normalize().to_string()).join(",");
        writeln!(self.fills, "{ts},{},{},{side},{row},{role},{},{}", e.client_id, e.instrument, f.fee.normalize(), f.remaining.normalize())?;
        Ok(())
    }

    fn point(&mut self, p: &EquityPoint) -> anyhow::Result<()> {
        let numbers = [p.equity, p.realized, p.unrealized, p.fees, p.funding].map(|d| d.normalize().to_string()).join(",");
        let retail = p.equity_retail.map(|d| d.normalize().to_string()).unwrap_or_default();
        writeln!(self.equity, "{},{numbers},{retail}", p.ts.to_rfc3339_opts(SecondsFormat::Secs, true))?;
        Ok(())
    }

    fn markout(&mut self, m: &Markout) -> anyhow::Result<()> {
        let ts = m.fill_ts.to_rfc3339_opts(SecondsFormat::Micros, true);
        let numbers = [m.price, m.qty, m.mid, m.markout_bps].map(|d| d.normalize().to_string()).join(",");
        writeln!(self.markouts, "{ts},{},{},{},{},{},{numbers}", m.client_id, m.fill_no, m.horizon_s, m.instrument, m.side)?;
        Ok(())
    }

    fn finish(mut self) -> anyhow::Result<Summary> {
        self.point(&self.stats.point(self.core.account()))?;
        for file in [&mut self.fills, &mut self.decisions, &mut self.equity, &mut self.markouts] {
            file.flush()?;
        }
        let mut s = self.summary;
        // `orders` counted every intent so far; `warmup` ones never became intents.
        let turned_down: u64 = s.refused.iter().filter(|(code, _)| !matches!(code.as_str(), "warmup" | "stopped")).map(|(_, n)| n).sum();
        s.orders = s.orders.saturating_sub(turned_down);
        s.digest = self.core.digest();
        s.to = self.core.now();
        s.state = self.core.state().clone();
        s.equity = self.core.account().equity();
        s.stats = self.stats.report(self.core.account());
        let positions = self.core.account().exec().positions();
        s.positions = positions.into_iter().filter(|p| !p.qty.is_zero()).map(|p| (p.instrument.to_string(), p.qty)).collect();
        let path = self.dir.join("summary.json");
        fs::write(&path, serde_json::to_string_pretty(&s)? + "\n").with_context(|| format!("write {}", path.display()))?;
        Ok(s)
    }
}

/// Replays a capture file into `out`. With `expected`, refuses a capture of a
/// different config. The caller compares [`Summary::digest`] with
/// [`Summary::live_digest`].
///
/// A run that went on from an earlier one starts from [`capture::Header::start`].
/// Its fills, orders and refusals in the summary are those of the capture, its
/// account and [`Summary::stats`] go on from what was before.
///
/// # Errors
/// A damaged capture, one whose strategy was warmed up, a config this build no
/// longer accepts, a state it does not take, or a file error.
pub fn replay_capture(path: &Path, expected: Option<&InstanceCfg>, out: &Path) -> anyhow::Result<Summary> {
    let (header, mut frames) = capture::open(path)?;
    let cfg = header.instance;
    ensure!(expected.is_none_or(|e| *e == cfg), "{} was made with a different config of {:?}", path.display(), cfg.id);
    ensure!(!header.warmed_up, "{}: the strategy saw recorded history before the capture, which does not hold it", path.display());
    let mut account = build_account(&cfg, &header.instruments, header.fees, header.created_at)?;
    let mut strategy = registry::build(&cfg)?;
    if let Some(start) = &header.start {
        start.apply(&mut account, strategy.as_mut(), header.created_at).map_err(anyhow::Error::msg)?;
    }
    let core = InstanceCore::new(&cfg, account, strategy, header.generation, header.created_at)?;
    let mut driver = Driver::new(&cfg, core, header.start.and_then(|s| s.stats), out)?;
    while let Some(frame) = frames.next_frame()? {
        match frame {
            Frame::Input(input) => {
                let quotes_stopped = matches!(input.kind, InputKind::Stale { .. });
                driver.summary.holes += u64::from(quotes_stopped);
                driver.begin(input)?;
            }
            Frame::Storage(error) => {
                driver.resume(&Denials::new(), error.map_or(Ok(()), Err))?;
            }
            Frame::Screened { refused, error } => {
                driver.resume(&refused, error.map_or(Ok(()), Err))?;
            }
            Frame::End { digest } => {
                driver.summary.live_digest = Some(digest);
                break;
            }
        }
    }
    driver.finish()
}

/// Window of a history replay: the strategy starts at `from - warmup` with its
/// orders muted and trades in `[from, to)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub warmup: Duration,
}

impl Window {
    /// First instant of data needed.
    #[must_use]
    pub fn start(&self) -> DateTime<Utc> {
        self.from - self.warmup
    }
}

#[derive(Debug)]
struct Quotes {
    last: DateTime<Utc>,
    /// Fed by books; then BBO updates no longer count.
    depth: bool,
    stale: bool,
}

/// Finds instruments whose quotes stopped. Trades do not count: a book older
/// than the limit is stale even while prints arrive.
#[derive(Debug)]
pub struct StaleWatch {
    after: Duration,
    quotes: BTreeMap<InstrumentId, Quotes>,
}

impl StaleWatch {
    /// Quotes older than `after` are stale.
    #[must_use]
    pub const fn new(after: Duration) -> Self {
        Self { after, quotes: BTreeMap::new() }
    }

    /// Notes a market event received at `now`. The live host passes a monotonic
    /// clock here and to [`Self::check`], so a jump of the host clock neither
    /// hides nor invents a hole.
    pub fn observe(&mut self, event: &MdEvent, now: DateTime<Utc>) {
        let depth = match event.payload {
            MdPayload::Book(_) => true,
            MdPayload::Bbo(_) => false,
            _ => return,
        };
        if let Some(q) = self.quotes.get_mut(&event.instrument) {
            if depth || !q.depth {
                *q = Quotes { last: now, depth, stale: false };
            }
        } else {
            self.quotes.insert(event.instrument.clone(), Quotes { last: now, depth, stale: false });
        }
    }

    /// Instruments that went stale since the last call, once per hole. One that
    /// never had a quote is not reported: the core does not trust it yet.
    pub fn check(&mut self, now: DateTime<Utc>) -> Vec<InstrumentId> {
        let after = self.after;
        self.quotes
            .iter_mut()
            .filter(|(_, q)| !q.stale && now - q.last > after)
            .map(|(id, q)| {
                q.stale = true;
                id.clone()
            })
            .collect()
    }
}

/// Replays recorded rows through one instance.
pub struct HistoryHost {
    driver: Driver,
    window: Window,
    warming: bool,
    next_tick: DateTime<Utc>,
    watch: StaleWatch,
}

impl HistoryHost {
    /// Builds the instance and starts it at [`Window::start`].
    ///
    /// # Errors
    /// An empty window, an invalid config or a file error in `out`.
    pub fn new(
        cfg: &InstanceCfg,
        catalog: &[Instrument],
        schedules: BTreeMap<String, FeeSchedule>,
        window: &Window,
        out: &Path,
    ) -> anyhow::Result<Self> {
        ensure!(window.from < window.to, "the window ends before it starts");
        ensure!(window.warmup >= Duration::zero(), "negative warmup");
        let start = window.start();
        let account = build_account(cfg, catalog, schedules, start)?;
        let core = InstanceCore::new(cfg, account, registry::build(cfg)?, GENERATION, start)?;
        let mut host = Self {
            driver: Driver::new(cfg, core, None, out)?,
            window: *window,
            warming: window.warmup > Duration::zero(),
            next_tick: start + Duration::milliseconds(TICK_MS),
            watch: StaleWatch::new(Duration::milliseconds(cfg.stale_ms.into())),
        };
        host.step(start, InputKind::Start { warmup: host.warming })?;
        Ok(host)
    }

    /// The instance, for inspection.
    #[must_use]
    pub const fn core(&self) -> &InstanceCore {
        &self.driver.core
    }

    /// Feeds rows in the order of [`super::source_pf::order_rows`]; rows outside
    /// the window are ignored.
    ///
    /// # Errors
    /// A file error.
    pub fn feed(&mut self, rows: Vec<Timed>) -> anyhow::Result<()> {
        for row in rows {
            self.row(row.at, InputKind::Market(row.event))?;
        }
        Ok(())
    }

    /// Like [`Self::feed`], for rows of [`super::source_md::MdSource`]:
    /// recorded regimes reach the strategy as [`super::Event::Regime`].
    ///
    /// # Errors
    /// A file error.
    pub fn feed_rows(&mut self, rows: Vec<MdRow>) -> anyhow::Result<()> {
        for row in rows {
            let kind = match row.item {
                Item::Market(event) => InputKind::Market(event),
                Item::Regime { regime, confidence } => InputKind::Regime { regime, confidence },
            };
            self.row(row.at, kind)?;
        }
        Ok(())
    }

    fn row(&mut self, at: DateTime<Utc>, kind: InputKind) -> anyhow::Result<()> {
        if at < self.window.start() || at >= self.window.to {
            return Ok(());
        }
        self.advance(at)?;
        if let InputKind::Market(event) = &kind {
            self.watch.observe(event, at);
        }
        self.step(at, kind)
    }

    /// Runs to the end of the window, stops the strategy and writes the summary.
    /// A position stays open and is marked to the last price.
    ///
    /// # Errors
    /// A file error.
    pub fn finish(mut self) -> anyhow::Result<Summary> {
        self.advance(self.window.to)?;
        self.step(self.window.to, InputKind::Stop)?;
        self.step(self.window.to + Duration::seconds(DRAIN_SECS), InputKind::Tick)?;
        self.driver.finish()
    }

    /// Everything the clock causes up to and including `to`.
    fn advance(&mut self, to: DateTime<Utc>) -> anyhow::Result<()> {
        while self.next_tick <= to {
            let now = self.next_tick;
            self.next_tick = now + Duration::milliseconds(TICK_MS);
            for instrument in self.watch.check(now) {
                self.driver.summary.holes += 1;
                self.step(now, InputKind::Stale { instrument, reason: "no quotes".into() })?;
            }
            if self.warming && now >= self.window.from {
                self.warming = false;
                self.step(now, InputKind::EndWarmup)?;
            }
            self.step(now, InputKind::Tick)?;
        }
        Ok(())
    }

    fn step(&mut self, at: DateTime<Utc>, kind: InputKind) -> anyhow::Result<()> {
        self.driver.step(Input { at, kind })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::account::Account;
    use crate::platform::runtime::capture::{Caps, Capture, Header};
    use crate::platform::runtime::restore::StartState;
    use crate::platform::runtime::testkit::{book, btc, cfg, drive, input, instrument, schedules, t, trade};
    use rust_decimal_macros::dec;
    use shared_core::market::{Bbo, BookSnapshot};
    use shared_core::types::Regime;

    fn event(payload: MdPayload) -> MdEvent {
        MdEvent { instrument: btc(), ts_exchange: t(0), ts_local: t(0), payload }
    }

    fn bbo() -> MdEvent {
        event(MdPayload::Bbo(Bbo { bid: dec!(1), bid_size: dec!(1), ask: dec!(2), ask_size: dec!(1) }))
    }

    #[test]
    fn should_report_each_hole_once_and_only_after_a_first_quote() {
        let mut w = StaleWatch::new(Duration::seconds(5));
        assert!(w.check(t(60_000)).is_empty());
        w.observe(&bbo(), t(60_000));
        assert!(w.check(t(65_000)).is_empty());
        assert_eq!(w.check(t(65_001)), [btc()]);
        assert!(w.check(t(70_000)).is_empty());
        w.observe(&bbo(), t(70_000));
        assert_eq!(w.check(t(76_000)), [btc()]);
    }

    #[test]
    fn should_not_let_bbo_updates_hide_a_dead_book_stream() {
        let mut w = StaleWatch::new(Duration::seconds(5));
        w.observe(&event(MdPayload::Book(BookSnapshot { bids: vec![], asks: vec![], sequence: None })), t(0));
        w.observe(&bbo(), t(4_000));
        assert_eq!(w.check(t(5_100)), [btc()]);
    }

    /// The probe of generation 1, stopped by a crash when its entry of 2 is
    /// filled by half and the exit not yet at the venue, and what the next
    /// generation finds of it.
    fn crashed() -> StartState {
        let cfg = cfg(50);
        let mut core = InstanceCore::new(&cfg, account(), registry::build(&cfg).unwrap(), 1, t(0)).unwrap();
        let mut stats = Stats::new(&cfg, &core, None);
        drive(&mut core, input(0, InputKind::Start { warmup: false }));
        drive(&mut core, book(1, dec!(100), dec!(100.1)));
        drive(&mut core, input(30_000, InputKind::Tick));
        drive(&mut core, input(30_050, InputKind::Tick));
        let fill = trade(30_100, dec!(99.9), dec!(1), Side::Sell);
        stats.before(&fill, &core);
        let out = drive(&mut core, fill);
        stats.after(&out, &core);
        let exec = core.account().exec();
        let state = StartState {
            positions: exec.positions(),
            open_orders: exec.open_orders().into_iter().filter(|o| o.filled_qty > Decimal::ZERO).collect(),
            marks: BTreeMap::from([(btc().to_string(), dec!(100.05))]),
            day: None,
            equity: Some(core.account().equity()),
            peak_equity: Some(dec!(10_500)),
            state: Some(core.snapshot().unwrap()),
            stats: Some(stats.totals().clone()),
        };
        assert!(!state.positions[0].qty.is_zero() && !state.open_orders.is_empty(), "{state:?}");
        state
    }

    fn account() -> Account {
        build_account(&cfg(50), &[instrument()], schedules(), t(0)).unwrap()
    }

    /// Plays the host of generation 2 after [`crashed`] and captures it.
    fn restarted(path: &Path, state: &StartState) -> (Header, String) {
        let (cfg, now) = (cfg(50), t(40_000));
        let (mut account, mut strategy) = (account(), registry::build(&cfg).unwrap());
        state.apply(&mut account, strategy.as_mut(), now).unwrap();
        let mut core = InstanceCore::new(&cfg, account, strategy, 2, now).unwrap();
        let mut header = Header::new(&cfg, 2, now, vec![instrument()], schedules(), "test");
        header.start = Some(state.clone());
        let mut cap = Capture::create(path, &header, Caps { max_bytes: u64::MAX, max_time: Duration::days(1) }).unwrap();
        let rows = (41..120).flat_map(|s| [input(s * 1_000, InputKind::Tick), book(s * 1_000 + 1, dec!(101), dec!(101.1))]);
        for input in std::iter::once(input(40_000, InputKind::Start { warmup: false })).chain(rows) {
            cap.push(&Frame::Input(input.clone())).unwrap();
            let mut out = core.step(input).unwrap();
            while !out.intents.is_empty() {
                cap.push(&Frame::Storage(None)).unwrap();
                out = core.resume(Ok(())).unwrap();
            }
        }
        cap.finish(&core.digest()).unwrap();
        (header, core.digest())
    }

    #[test]
    fn should_replay_a_restored_run_to_the_digest_of_the_live_one() {
        let dir = std::env::temp_dir().join(format!("mm-replay-{}-restored", std::process::id()));
        let path = dir.join("live.cap");
        let state = crashed();
        let (header, digest) = restarted(&path, &state);
        assert_eq!(capture::open(&path).unwrap().0, header, "the file holds the whole start state");
        let s = replay_capture(&path, None, &dir.join("out")).unwrap();
        fs::remove_dir_all(dir).unwrap();

        assert_eq!((s.digest.as_str(), s.live_digest.as_deref()), (digest.as_str(), Some(digest.as_str())));
        assert!(s.fills > 0 && s.positions.is_empty(), "it closed what it had found: {s:?}");
        let before = state.stats.unwrap();
        assert_eq!(s.stats.fills, before.fills + s.fills, "the stats go on as the live ones do");
    }

    #[test]
    fn should_refuse_a_capture_whose_strategy_saw_history_before_it() {
        let dir = std::env::temp_dir().join(format!("mm-replay-{}-warmed", std::process::id()));
        let path = dir.join("live.cap");
        let header = Header { warmed_up: true, ..Header::new(&cfg(0), 1, t(0), vec![instrument()], schedules(), "test") };
        let cap = Capture::create(&path, &header, Caps { max_bytes: u64::MAX, max_time: Duration::days(1) }).unwrap();
        cap.finish("0").unwrap();
        let err = replay_capture(&path, None, &dir.join("out")).unwrap_err().to_string();
        fs::remove_dir_all(dir).unwrap();
        assert!(err.contains("history"), "{err}");
    }

    /// Summary and decision log of one minute fed by `feed`.
    fn replayed(name: &str, feed: impl FnOnce(&mut HistoryHost)) -> (Summary, String) {
        let window = Window { from: t(0), to: t(60_000), warmup: Duration::zero() };
        let out = std::env::temp_dir().join(format!("mm-replay-{}-{name}", std::process::id()));
        let mut host = HistoryHost::new(&cfg(0), &[instrument()], schedules(), &window, &out).unwrap();
        feed(&mut host);
        let summary = host.finish().unwrap();
        let log = fs::read_to_string(out.join("decisions.log")).unwrap();
        fs::remove_dir_all(out).unwrap();
        (summary, log)
    }

    /// The probe buys 2 at 100 after 30 s, is filled at once and sells at the
    /// next bid; both fills are 0.05 better or worse than the mid.
    #[test]
    fn should_put_the_stats_into_the_outputs() {
        let window = Window { from: t(0), to: t(90_000), warmup: Duration::zero() };
        let out = std::env::temp_dir().join(format!("mm-replay-{}-stats", std::process::id()));
        let mut host = HistoryHost::new(&cfg(0), &[instrument()], schedules(), &window, &out).unwrap();
        let rows = (0..90).flat_map(|i| [book(i * 1_000, dec!(100), dec!(100.1)), trade(i * 1_000 + 500, dec!(99.9), dec!(5), Side::Sell)]);
        let rows = rows.map(|input| match input.kind {
            InputKind::Market(event) => Timed { at: input.at, event },
            other => panic!("{other:?}"),
        });
        host.feed(rows.collect()).unwrap();
        let s = host.finish().unwrap();
        let read = |name: &str| fs::read_to_string(out.join(name)).unwrap();

        assert_eq!((s.stats.orders, s.stats.fills, s.stats.maker_fills), (s.orders, s.fills, s.maker_fills));
        assert!(s.maker_fills > 0, "{s:?}");
        assert_eq!((s.stats.pnl, s.stats.fees), (s.equity - s.deposit, s.fees));
        assert_eq!((s.stats.unattributed, s.stats.equity_retail), (Decimal::ZERO, Some(s.equity)));
        let stored: Summary = serde_json::from_str(&read("summary.json")).unwrap();
        assert_eq!(stored, s);

        let equity = read("equity.csv");
        let rows: Vec<Vec<&str>> = equity.lines().skip(1).map(|l| l.split(',').collect()).collect();
        assert_eq!(rows.iter().map(|r| r[0]).collect::<Vec<_>>(), ["2027-01-15T08:00:00Z", "2027-01-15T08:01:00Z"]);
        assert_eq!(rows[1][1].parse::<Decimal>().unwrap(), s.equity, "the last row is the end");
        let markouts = read("markouts.csv");
        let measured: u64 = s.stats.markouts.values().map(|m| m.fills).sum();
        assert_eq!(markouts.lines().count() as u64, measured + 1);
        assert!(markouts.contains(",BUY,100,2,100.05,5\n"), "{markouts}");
        fs::remove_dir_all(out).unwrap();
    }

    /// The only difference is the recorded regime, and a strategy that does not
    /// use regimes decides the same with it.
    #[test]
    fn should_replay_md_rows_like_timed_rows_and_deliver_regimes() {
        let at = |i: i64| t(i * 1_000);
        let quotes = || (0..70).map(|i| (at(i), bbo()));
        let rows = || quotes().map(|(at, event)| MdRow { at, item: Item::Market(event) });
        let regime = |i| MdRow { at: at(i), item: Item::Regime { regime: Regime::Chaotic, confidence: 0.5 } };

        let timed = replayed("timed", |h| h.feed(quotes().map(|(at, event)| Timed { at, event }).collect()).unwrap());
        let outside = replayed("rows", |h| h.feed_rows([regime(-1)].into_iter().chain(rows()).chain([regime(60)]).collect()).unwrap());
        assert_eq!(outside, timed, "regimes outside the window are dropped");

        let (with, log) = replayed("regime", |h| h.feed_rows([regime(0)].into_iter().chain(rows()).collect()).unwrap());
        assert_eq!((with.inputs, &log), (timed.0.inputs + 1, &timed.1));
        assert_ne!(with.digest, timed.0.digest, "it is an input like any other");
    }

    /// LEAD-01 end to end through the replay host: 60 s of a slow follower (MEXC book every 500 ms) and a leader (the
    /// perp's prints) that moves 450 ms earlier, twice (up at 20 s, down at 40 s), with a print through the stale quote
    /// in between each time; `mm_pro` with the lead part off and on.
    mod lead01 {
        use super::*;
        use shared_core::market::{BookSnapshot, InstrumentId, MdEvent, MdPayload, TradePrint};
        use shared_core::types::Level;

        const MEXC: &str = "mexc_spot:ETHUSDT:spot";
        const LEAD: &str = "binance_usdm:ETHUSDT:perp";
        const LEAD_ON: &str = "lead_enabled: true, lead_move_bps: \"2\", lead_hold_ms: 1000";

        fn id(s: &str) -> InstrumentId {
            s.parse().unwrap()
        }

        fn mm_pro(ids: &[&str], params: &str) -> InstanceCfg {
            let venues: Vec<&str> = ids.iter().map(|i| i.split(':').next().unwrap()).collect();
            let each = |v: &str| venues.iter().map(|n| format!("{n}: {v}")).collect::<Vec<_>>().join(", ");
            InstanceCfg::from_yaml(&format!(
                "id: t\nstrategy: mm_pro\ninstruments: {ids:?}\nfee_tier: {{ {} }}\nlatency: {{ {} }}\n\
                 limits: {{ max_open_orders: 40, max_venue_orders: 20 }}\nparams: {{ regime_source: recorded, {params} }}\n",
                each("retail"),
                each("{ order_ms: 0, cancel_ms: 0 }"),
            ))
            .unwrap()
        }

        fn meta(s: &str) -> Instrument {
            Instrument { id: id(s), base: "ETH".into(), tick_size: dec!(0.01), lot_size: dec!(0.0001), funding_interval_h: None, ..instrument() }
        }

        fn row(ms: i64, on: &str, payload: MdPayload) -> MdRow {
            MdRow { at: t(ms), item: Item::Market(MdEvent { instrument: id(on), ts_exchange: t(ms), ts_local: t(ms), payload }) }
        }

        fn print(ms: i64, on: &str, price: Decimal, aggressor: Side, id: &str) -> MdRow {
            row(ms, on, MdPayload::Trade(TradePrint { price, qty: dec!(1), aggressor, trade_id: id.into() }))
        }

        /// Follower rows only, or with the leader's prints merged in (by arrival).
        fn rows(with_leader: bool) -> Vec<MdRow> {
            let moved = |ms: i64, from: i64| if (from..from + 20_000).contains(&ms) { dec!(2004.05) } else { dec!(2000.05) };
            let mut out = Vec::new();
            for ms in (0..60_000).step_by(100) {
                if ms % 500 == 0 {
                    let mid = moved(ms, 20_500);
                    let side = |sign: Decimal| vec![Level::new(mid + sign * dec!(0.04), dec!(5.1234)), Level::new(mid + sign * dec!(1), dec!(5.1234))];
                    out.push(row(ms, MEXC, MdPayload::Book(BookSnapshot { bids: side(dec!(-1)), asks: side(dec!(1)), sequence: None })));
                }
                match ms {
                    20_200 => out.push(print(ms, MEXC, dec!(2003), Side::Buy, "up")),
                    40_200 => out.push(print(ms, MEXC, dec!(2001), Side::Sell, "down")),
                    _ => {}
                }
                if with_leader && ms >= 1_000 {
                    out.push(print(ms + 50, LEAD, moved(ms + 50, 20_000), Side::Buy, &ms.to_string()));
                }
            }
            out.sort_by_key(|r| r.at);
            out
        }

        fn replay(name: &str, ids: &[&str], params: &str, with_leader: bool) -> (Summary, String) {
            let cfg = mm_pro(ids, params);
            let catalog: Vec<_> = cfg.instruments.iter().map(|i| meta(&i.to_string())).collect();
            let window = Window { from: t(0), to: t(60_000), warmup: Duration::zero() };
            let out = std::env::temp_dir().join(format!("mm-lead01-{}-{name}", std::process::id()));
            let mut host = HistoryHost::new(&cfg, &catalog, schedules(), &window, &out).unwrap();
            host.feed_rows(rows(with_leader)).unwrap();
            let summary = host.finish().unwrap();
            let log = fs::read_to_string(out.join("decisions.log")).unwrap();
            fs::remove_dir_all(out).unwrap();
            (summary, log)
        }

        #[test]
        fn should_reproduce_the_run_with_the_flag_off_and_avoid_both_stale_fills_with_it_on() {
            let (base, base_log) = replay("base", &[MEXC], "", false);
            assert_eq!(base.fills, 2, "the ask is lifted at 20.2 s and the bid hit at 40.2 s: {base:?}");
            // Flag off: the same run, to the digest and the decision log.
            let (off, off_log) = replay("off", &[MEXC], "lead_enabled: false", false);
            assert_eq!((off, off_log), (base.clone(), base_log));
            // Flag off with the leader's rows in the feed: they reach no strategy, nothing traded changes.
            let (fed, _) = replay("fed", &[MEXC], "lead_enabled: false", true);
            assert_eq!((fed.orders, fed.fills, fed.notional, fed.equity, &fed.refused), (base.orders, base.fills, base.notional, base.equity, &base.refused));
            // Flag on: each side is pulled 450 ms before the follower moves; neither stale quote is filled.
            let (on, log) = replay("on", &[MEXC, LEAD], LEAD_ON, true);
            assert_eq!(on.fills, 0, "{on:?}");
            assert!(on.equity > base.equity, "{} vs {}", on.equity, base.equity);
            let counters: String = log.lines().filter(|l| l.contains("mm_pro counters")).collect();
            assert!(counters.contains(r#"lead_pulls\":[1,1]"#), "{counters}");
        }
    }
}
