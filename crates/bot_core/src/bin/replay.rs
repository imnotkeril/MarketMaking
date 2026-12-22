//! `replay`: runs one strategy instance over recorded data (docs/plan.md F3-04).
//!
//! ```text
//! replay --capture FILE --out DIR [--instance FILE]
//! replay --instance FILE --from 2026-12-11T23:00:00Z --to 2026-12-12T00:00:00Z --out DIR \
//!        [--warmup-mins N] [--source pf] [--chunk-mins 10] [--db-url URL] [--fees config/fees]
//! replay --instance FILE --from T --to T --out DIR --source md [--md-schema public|golden] [--md-tables core|mdx] [--chunk-mins 30]
//!        [--lead-source pf]
//! replay --instance FILE --from T --to T --out DIR --scenarios config/fees/scenarios
//!        [--deposits 10000,100000,1000000] [--scale-params order_usd]
//! ```
//!
//! `--capture` replays the exact inputs of a live run and exits with an error
//! unless the digest equals the live one. `--from --to` replays the recorded
//! `pf_*` tables (`--db-url` or `DATABASE_URL`, read-only connection). Paper only:
//! nothing here can reach a venue.
//!
//! `--source md` replays what the `bot` recorded (`md_book`, `md_trades`) on the
//! three spot venues (`--md-tables mdx`: the MEXC recording of `record_mexc`); ticks and lots come from their public REST endpoints. A
//! strategy with the parameter `regime_source` gets the recorded regimes unless
//! its file says otherwise. `--lead-source pf` (LEAD-01) reads the instruments
//! that the md recording does not have (a leading perp) from `pf_*` and merges
//! them by arrival: md rows at their md time, pf rows at the runtime clock.
//!
//! `--scenarios` runs the same window once per deposit and fee tier and writes
//! `scenarios.md` / `scenarios.json` into `--out` (BIG-02).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, ensure, Context};
use bot_core::platform::connectors::{self, ConnectorConfig};
use bot_core::platform::fee_scenarios::{self, Plan, Runner};
use bot_core::platform::fees;
use bot_core::platform::runtime::replay::{replay_capture, HistoryHost, Summary, Window};
use bot_core::platform::runtime::source_md::{merge_until, MdRow, MdSource, Tables, BACKTEST_CHUNK_MINS};
use bot_core::platform::runtime::source_pf::{connect_read_only, load_instruments, PfSource, Timed};
use bot_core::platform::runtime::InstanceCfg;
use bot_core::platform::strategies::registry;
use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use shared_core::fees::FeeSchedule;
use shared_core::market::{Instrument, InstrumentId, Stream, Subscription};

const OPTIONS: [&str; 16] = [
    "instance", "capture", "from", "to", "warmup-mins", "out", "source", "chunk-mins", "db-url", "fees", "scenarios",
    "deposits", "scale-params", "md-schema", "md-tables", "lead-source",
];

/// Parameter that chooses between computed and recorded regimes.
const REGIME_SOURCE: &str = "regime_source";

/// Values of `--key value` options.
struct Args(BTreeMap<String, String>);

impl Args {
    fn parse(raw: impl Iterator<Item = String>) -> anyhow::Result<Self> {
        let mut map = BTreeMap::new();
        let mut raw = raw;
        while let Some(arg) = raw.next() {
            let key = arg.strip_prefix("--").filter(|k| OPTIONS.contains(k)).ok_or_else(|| anyhow!("unknown argument {arg:?}"))?;
            let value = raw.next().ok_or_else(|| anyhow!("--{key} needs a value"))?;
            ensure!(map.insert(key.to_owned(), value).is_none(), "--{key} given twice");
        }
        let history = [
            "from", "to", "warmup-mins", "source", "chunk-mins", "db-url", "fees", "scenarios", "deposits", "scale-params", "md-schema", "md-tables",
            "lead-source",
        ];
        if map.contains_key("capture") {
            if let Some(k) = history.iter().find(|k| map.contains_key(**k)) {
                bail!("--{k} does not apply to --capture");
            }
        }
        if !map.contains_key("scenarios") {
            if let Some(k) = ["deposits", "scale-params"].iter().find(|k| map.contains_key(**k)) {
                bail!("--{k} needs --scenarios");
            }
        }
        if map.contains_key("md-schema") && map.get("source").is_none_or(|s| s != "md") {
            bail!("--md-schema needs --source md");
        }
        if map.contains_key("md-tables") && map.get("source").is_none_or(|s| s != "md") {
            bail!("--md-tables needs --source md");
        }
        if map.get("md-tables").is_some_and(|t| t != "core") && map.get("md-schema").is_some_and(|s| s != "public") {
            bail!("--md-tables mdx has only the public schema");
        }
        if map.contains_key("lead-source") && map.get("source").is_none_or(|s| s != "md") {
            bail!("--lead-source needs --source md");
        }
        if map.get("lead-source").is_some_and(|s| s != "pf") {
            bail!("--lead-source must be pf");
        }
        if map.contains_key("lead-source") && map.contains_key("scenarios") {
            bail!("--lead-source does not apply to --scenarios");
        }
        Ok(Self(map))
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    fn need(&self, key: &str) -> anyhow::Result<&str> {
        self.get(key).ok_or_else(|| anyhow!("--{key} is required"))
    }

    fn time(&self, key: &str) -> anyhow::Result<DateTime<Utc>> {
        let v = self.need(key)?;
        v.parse().with_context(|| format!("--{key}: bad timestamp {v:?}"))
    }

    fn minutes(&self, key: &str, default: u32) -> anyhow::Result<Duration> {
        let mins = self.get(key).map_or(Ok(default), |v| v.parse().with_context(|| format!("--{key} must be a whole number")))?;
        Ok(Duration::minutes(mins.into()))
    }

    fn db_url(&self) -> anyhow::Result<String> {
        match self.get("db-url") {
            Some(url) => Ok(url.to_owned()),
            None => std::env::var("DATABASE_URL").map_err(|_| anyhow!("--db-url or DATABASE_URL is required")),
        }
    }

    /// Comma-separated values of `key`.
    fn list(&self, key: &str) -> Vec<String> {
        self.get(key).map_or_else(Vec::new, |v| v.split(',').map(|x| x.trim().to_owned()).collect())
    }

    fn deposits(&self) -> anyhow::Result<Vec<Decimal>> {
        if self.get("deposits").is_none() {
            return Ok(fee_scenarios::DEPOSITS.into_iter().map(Decimal::from).collect());
        }
        self.list("deposits").iter().map(|v| v.parse().with_context(|| format!("--deposits: bad number {v:?}"))).collect()
    }

    fn instance(&self) -> anyhow::Result<Option<InstanceCfg>> {
        let Some(path) = self.get("instance") else { return Ok(None) };
        let text = std::fs::read_to_string(path).with_context(|| format!("read {path}"))?;
        Ok(Some(InstanceCfg::from_yaml(&text).with_context(|| path.to_owned())?))
    }
}

/// Where the rows come from.
enum Source {
    Pf(PfSource),
    Md(MdSource),
    /// md rows with the leader's pf rows merged in (LEAD-01).
    MdLead(Box<MdLead>),
}

/// An md source and a pf source of the instruments it does not have.
struct MdLead {
    md: MdSource,
    pf: PfSource,
    md_buf: Vec<MdRow>,
    pf_buf: Vec<Timed>,
    done: bool,
}

impl MdLead {
    /// Merged rows up to where both sources are complete; `None` at the end.
    async fn next_chunk(&mut self) -> anyhow::Result<Option<Vec<MdRow>>> {
        if self.done {
            return Ok(None);
        }
        match self.md.next_chunk().await? {
            Some(rows) => self.md_buf.extend(rows),
            None => self.done = true,
        }
        let due = self.md.frontier();
        while self.pf.frontier() < due {
            match self.pf.next_chunk().await? {
                Some(rows) => self.pf_buf.extend(rows),
                None => break,
            }
        }
        Ok(Some(merge_until(&mut self.md_buf, &mut self.pf_buf, due.min(self.pf.frontier()))))
    }
}

/// Rows of one chunk.
enum Rows {
    Pf(Vec<Timed>),
    Md(Vec<MdRow>),
}

impl Source {
    async fn next_chunk(&mut self) -> anyhow::Result<Option<Rows>> {
        Ok(match self {
            Self::Pf(s) => s.next_chunk().await?.map(Rows::Pf),
            Self::Md(s) => s.next_chunk().await?.map(Rows::Md),
            Self::MdLead(s) => s.next_chunk().await?.map(Rows::Md),
        })
    }
}

/// A recorded window, opened for reading.
struct Recorded {
    cfg: InstanceCfg,
    window: Window,
    schedules: BTreeMap<String, FeeSchedule>,
    catalog: Vec<Instrument>,
    source: Source,
}

async fn open(args: &Args) -> anyhow::Result<Recorded> {
    let kind = args.get("source").unwrap_or("pf");
    ensure!(matches!(kind, "pf" | "md"), "--source must be pf or md, got {kind:?}");
    let mut cfg = args.instance()?.ok_or_else(|| anyhow!("--instance is required"))?;
    let window = Window { from: args.time("from")?, to: args.time("to")?, warmup: args.minutes("warmup-mins", cfg.warmup_mins)? };
    let schedules = fees::load_dir(Path::new(args.get("fees").unwrap_or("config/fees")))?;
    let span = (window.start(), window.to);
    let subscriptions = registry::build(&cfg)?.subscriptions();

    if kind == "md" {
        let tables: Tables = args.get("md-tables").unwrap_or("core").parse()?;
        let (subscriptions, lead) = if args.get("lead-source").is_some() { split_lead(subscriptions, tables) } else { (subscriptions, Vec::new()) };
        check_streams(&subscriptions, tables)?;
        let schema = args.get("md-schema").unwrap_or("public").parse()?;
        let regimes = recorded_regimes(&mut cfg, args.get("scenarios").is_some());
        let lead_ids: Vec<InstrumentId> = lead.iter().flat_map(|s| s.instruments.iter().cloned()).collect();
        let md_ids: Vec<InstrumentId> = cfg.instruments.iter().filter(|i| !lead_ids.contains(i)).cloned().collect();
        let mut catalog = venue_catalog(&md_ids).await?;
        let chunk = args.minutes("chunk-mins", u32::try_from(BACKTEST_CHUNK_MINS)?)?;
        let conn = connect_read_only(&args.db_url()?).await?;
        let md = MdSource::new(conn, schema, &pair(&catalog)?, cfg.instruments.clone(), regimes, span, chunk).with_tables(tables);
        if lead.is_empty() {
            return Ok(Recorded { cfg, window, schedules, catalog, source: Source::Md(md) });
        }
        let mut conn = connect_read_only(&args.db_url()?).await?;
        catalog.extend(load_instruments(&mut conn, &lead_ids).await?);
        let pf = PfSource::new(conn, &lead, span, chunk).await?;
        for venue in pf.venues_without_clock() {
            eprintln!("warning: no clock offset recorded for {venue}; its receive times are used as they are");
        }
        let source = Source::MdLead(Box::new(MdLead { md, pf, md_buf: Vec::new(), pf_buf: Vec::new(), done: false }));
        return Ok(Recorded { cfg, window, schedules, catalog, source });
    }
    let mut conn = connect_read_only(&args.db_url()?).await?;
    let catalog = load_instruments(&mut conn, &cfg.instruments).await?;
    let source = PfSource::new(conn, &subscriptions, span, args.minutes("chunk-mins", 10)?).await?;
    for venue in source.venues_without_clock() {
        eprintln!("warning: no clock offset recorded for {venue}; its receive times are used as they are");
    }
    Ok(Recorded { cfg, window, schedules, catalog, source: Source::Pf(source) })
}

/// Venues of an md recording.
const fn recorded_venues(tables: Tables) -> &'static [&'static str] {
    if matches!(tables, Tables::Extra) { &["mexc_spot"] } else { &["binance_spot", "coinbase_spot", "kraken_spot"] }
}

/// `--lead-source pf`: the subscriptions split into what the md recording has
/// and the rest (read from `pf_*`), instrument by instrument.
fn split_lead(subscriptions: Vec<Subscription>, tables: Tables) -> (Vec<Subscription>, Vec<Subscription>) {
    let recorded = recorded_venues(tables);
    let (mut md, mut lead) = (Vec::new(), Vec::new());
    for sub in subscriptions {
        let (have, other): (Vec<_>, Vec<_>) = sub.instruments.into_iter().partition(|i| recorded.contains(&i.venue.as_str()));
        if !have.is_empty() {
            md.push(Subscription { instruments: have, streams: sub.streams.clone() });
        }
        if !other.is_empty() {
            lead.push(Subscription { instruments: other, streams: sub.streams });
        }
    }
    (md, lead)
}

/// The `bot` recorded books and prints of its three spot venues (`md_*`), the
/// MM-V01 recorder those of MEXC (`mdx_*`), nothing else.
fn check_streams(subscriptions: &[Subscription], tables: Tables) -> anyhow::Result<()> {
    let recorded = recorded_venues(tables);
    for sub in subscriptions {
        if let Some(id) = sub.instruments.iter().find(|i| !recorded.contains(&i.venue.as_str())) {
            bail!("--source md has no recording of {id}");
        }
        if let Some(s) = sub.streams.iter().find(|s| !matches!(s, Stream::Book | Stream::Trades)) {
            bail!("--source md has no stream {s}");
        }
    }
    Ok(())
}

/// Switches a strategy that has the choice to recorded regimes, unless its file
/// decides. Returns whether they are needed. A scenario run takes market rows
/// only, so there the choice stays with the file and its default.
fn recorded_regimes(cfg: &mut InstanceCfg, scenarios: bool) -> bool {
    let has_choice = registry::find(&cfg.strategy).is_some_and(|e| (e.meta)().params.iter().any(|p| p.name == REGIME_SOURCE));
    if has_choice && !scenarios && !cfg.params.contains_key(REGIME_SOURCE) {
        cfg.params.insert(REGIME_SOURCE.into(), "recorded".into());
    }
    has_choice && cfg.params.get(REGIME_SOURCE).is_some_and(|v| v == "recorded")
}

/// Today's metadata of `ids` from the venues themselves.
async fn venue_catalog(ids: &[InstrumentId]) -> anyhow::Result<Vec<Instrument>> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let listed = connectors::build(&id.venue, ConnectorConfig::default())?.instruments().await?;
        out.push(listed.into_iter().find(|i| i.id == *id).ok_or_else(|| anyhow!("{id} is not listed by its venue"))?);
    }
    Ok(out)
}

/// The one pair of the catalog in the spelling of the recording, e.g. `ETH/USDT`.
fn pair(catalog: &[Instrument]) -> anyhow::Result<String> {
    let mut pairs = catalog.iter().map(|i| format!("{}/{}", i.base, i.quote));
    let first = pairs.next().context("no instruments")?;
    ensure!(pairs.all(|p| p == first), "--source md replays one pair");
    Ok(first)
}

fn check_rows(source: &Source) -> anyhow::Result<()> {
    let source = match source {
        Source::Pf(s) => s,
        Source::MdLead(s) => &s.pf,
        Source::Md(_) => return Ok(()),
    };
    if source.bad_rows() > 0 {
        eprintln!("warning: {} unusable rows skipped", source.bad_rows());
    }
    ensure!(source.late_rows() == 0, "{} rows came out of order: clock offsets are wrong, do not use this run", source.late_rows());
    Ok(())
}

async fn history(args: &Args, out: &Path) -> anyhow::Result<Summary> {
    let Recorded { cfg, window, schedules, catalog, mut source } = open(args).await?;
    let mut host = HistoryHost::new(&cfg, &catalog, schedules, &window, out)?;
    while let Some(rows) = source.next_chunk().await? {
        match rows {
            Rows::Pf(rows) => host.feed(rows)?,
            Rows::Md(rows) => host.feed_rows(rows)?,
        }
    }
    let summary = host.finish()?;
    check_rows(&source)?;
    Ok(summary)
}

/// The deposit x tier table over one window.
async fn scenarios(args: &Args, dir: &Path, out: &Path) -> anyhow::Result<String> {
    let Recorded { cfg, window, schedules, catalog, mut source } = open(args).await?;
    let venues = cfg.instruments.iter().map(|i| i.venue.clone()).collect();
    let plan = Plan {
        dir: dir.to_owned(),
        deposits: args.deposits()?,
        money_params: args.list("scale-params"),
        day_volumes: fee_scenarios::load_day_volumes(&mut connect_read_only(&args.db_url()?).await?, &venues).await?,
    };
    if let Some(v) = cfg.params.get(REGIME_SOURCE) {
        ensure!(v != "recorded", "--scenarios feeds market rows only: {REGIME_SOURCE} must be computed");
    }
    let mut runner = Runner::new(&cfg, &catalog, schedules, &plan, &window, out)?;
    while let Some(rows) = source.next_chunk().await? {
        match rows {
            Rows::Pf(rows) => runner.feed(&rows)?,
            Rows::Md(rows) => runner.feed(&rows.into_iter().filter_map(MdRow::into_timed).collect::<Vec<_>>())?,
        }
    }
    let results = runner.finish()?;
    check_rows(&source)?;
    let table = fee_scenarios::report(&cfg, &window, &results);
    std::fs::write(out.join("scenarios.md"), &table).context("write scenarios.md")?;
    std::fs::write(out.join("scenarios.json"), serde_json::to_string_pretty(&results)? + "\n").context("write scenarios.json")?;
    Ok(table)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse(std::env::args().skip(1))?;
    let out = PathBuf::from(args.need("out")?);
    if let Some(dir) = args.get("scenarios") {
        println!("{}", scenarios(&args, Path::new(dir), &out).await?);
        return Ok(());
    }
    let summary = if let Some(path) = args.get("capture") {
        replay_capture(Path::new(path), args.instance()?.as_ref(), &out)?
    } else {
        history(&args, &out).await?
    };
    println!("{}", serde_json::to_string_pretty(&summary)?);
    if args.get("capture").is_some() {
        let live = summary.live_digest.as_deref().ok_or_else(|| anyhow!("the capture was cut: it has no live digest to compare"))?;
        ensure!(summary.digest == live, "digest {} differs from the live digest {live}", summary.digest);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> anyhow::Result<Args> {
        Args::parse(args.iter().map(ToString::to_string))
    }

    #[test]
    fn should_refuse_unknown_repeated_and_mixed_options() {
        for (args, hint) in [
            (&["--form", "x"][..], "--form"),
            (&["--from"][..], "needs a value"),
            (&["--out", "a", "--out", "b"][..], "twice"),
            (&["--capture", "a", "--from", "b"][..], "does not apply"),
            (&["--capture", "a", "--scenarios", "b"][..], "does not apply"),
            (&["--deposits", "1"][..], "needs --scenarios"),
            (&["--md-schema", "golden"][..], "needs --source md"),
            (&["--md-schema", "golden", "--source", "pf"][..], "needs --source md"),
            (&["--capture", "a", "--source", "md", "--md-schema", "golden"][..], "does not apply"),
            (&["--md-tables", "mdx"][..], "needs --source md"),
            (&["--source", "md", "--md-tables", "mdx", "--md-schema", "golden"][..], "only the public schema"),
            (&["--lead-source", "pf"][..], "needs --source md"),
            (&["--source", "md", "--lead-source", "md"][..], "must be pf"),
            (&["--source", "md", "--lead-source", "pf", "--scenarios", "d"][..], "does not apply"),
        ] {
            let err = parse(args).err().expect("refused").to_string();
            assert!(err.contains(hint), "{err}");
        }
    }

    #[test]
    fn should_read_times_and_minutes() {
        let a = parse(&["--from", "2026-12-11T23:00:00Z", "--warmup-mins", "30"]).unwrap();
        assert_eq!(a.time("from").unwrap().to_rfc3339(), "2026-12-11T23:00:00+00:00");
        assert_eq!(a.minutes("warmup-mins", 0).unwrap(), Duration::minutes(30));
        assert_eq!(a.minutes("chunk-mins", 10).unwrap(), Duration::minutes(10));
        assert!(a.time("to").is_err());
    }

    #[test]
    fn should_read_deposits_and_default_to_the_three_of_the_table() {
        let deposits = |args: &[&str]| parse(args).unwrap().deposits();
        assert_eq!(deposits(&["--scenarios", "d"]).unwrap(), [10_000, 100_000, 1_000_000].map(Decimal::from));
        assert_eq!(deposits(&["--scenarios", "d", "--deposits", "5, 7"]).unwrap(), [5, 7].map(Decimal::from));
        assert!(deposits(&["--scenarios", "d", "--deposits", "5,x"]).is_err());
    }

    fn instance(file: &str) -> InstanceCfg {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/strategies").join(file);
        InstanceCfg::from_yaml(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn should_replay_recorded_regimes_unless_the_file_decides() {
        let choice = |cfg: &InstanceCfg| cfg.params.get(REGIME_SOURCE).cloned();
        let mut mm = instance("mm-eth.yaml");
        assert!(!recorded_regimes(&mut mm, true), "a scenario run computes them");
        assert_eq!(choice(&mm), None);
        assert!(recorded_regimes(&mut mm, false));
        assert_eq!(choice(&mm), Some("recorded".into()));
        assert!(registry::build(&mm).is_ok());
        mm.params.insert(REGIME_SOURCE.into(), "computed".into());
        assert!(!recorded_regimes(&mut mm, false));
        assert_eq!(choice(&mm), Some("computed".into()));
        let mut probe = instance("probe-a.yaml");
        assert!(!recorded_regimes(&mut probe, false));
        assert!(probe.params.is_empty(), "a strategy without the choice is left alone");
    }

    #[test]
    fn should_refuse_what_the_md_recording_does_not_have() {
        let subscriptions = |file| registry::build(&instance(file)).unwrap().subscriptions();
        assert!(check_streams(&subscriptions("mm-btc.yaml"), Tables::Core).is_ok());
        assert!(check_streams(&subscriptions("probe-a.yaml"), Tables::Core).unwrap_err().to_string().contains("binance_usdm"));
        assert!(check_streams(&subscriptions("mm-btc.yaml"), Tables::Extra).unwrap_err().to_string().contains("binance_spot"));
        let mut mexc = subscriptions("mm-btc.yaml");
        mexc[0].instruments = vec!["mexc_spot:BTCUSDT:spot".parse().unwrap()];
        assert!(check_streams(&mexc, Tables::Extra).is_ok());
        assert!(check_streams(&mexc, Tables::Core).is_err());
        let mut marks = subscriptions("mm-eth.yaml");
        marks[0].streams.push(Stream::Mark);
        assert!(check_streams(&marks, Tables::Core).unwrap_err().to_string().contains("no stream"));
    }

    #[test]
    fn should_read_the_leader_from_pf_and_the_rest_from_the_md_recording() {
        let cfg = InstanceCfg::from_yaml(
            "id: t\nstrategy: mm_pro\ninstruments: [mexc_spot:BTCUSDT:spot, binance_usdm:BTCUSDT:perp]\n\
             fee_tier: { mexc_spot: retail, binance_usdm: retail }\n\
             latency: { mexc_spot: { order_ms: 125, cancel_ms: 125 }, binance_usdm: { order_ms: 0, cancel_ms: 0 } }\n\
             params: { lead_enabled: true }\n",
        )
        .unwrap();
        let subscriptions = registry::build(&cfg).unwrap().subscriptions();
        assert!(check_streams(&subscriptions, Tables::Extra).unwrap_err().to_string().contains("binance_usdm"), "without --lead-source");
        let (md, lead) = split_lead(subscriptions, Tables::Extra);
        assert!(check_streams(&md, Tables::Extra).is_ok());
        assert_eq!(md[0].instruments, cfg.instruments[..1]);
        assert_eq!((lead.len(), &lead[0].instruments[..], &lead[0].streams[..]), (1, &cfg.instruments[1..], &[Stream::Trades][..]));
    }

    #[test]
    fn should_name_the_pair_as_the_recording_does() {
        let coin = |base: &str| Instrument { base: base.into(), ..bot_core::platform::runtime::testkit::instrument() };
        assert_eq!(pair(&[coin("ETH"), coin("ETH")]).unwrap(), "ETH/USDT");
        assert!(pair(&[coin("ETH"), coin("BTC")]).is_err());
        assert!(pair(&[]).is_err());
    }
}
