//! `replay`: runs one strategy instance over recorded data (docs/plan.md F3-04).
//!
//! ```text
//! replay --capture FILE --out DIR [--instance FILE]
//! replay --instance FILE --from 2026-12-11T23:00:00Z --to 2026-12-12T00:00:00Z --out DIR \
//!        [--warmup-mins N] [--source pf] [--chunk-mins 10] [--db-url URL] [--fees config/fees]
//! replay --instance FILE --from T --to T --out DIR --scenarios config/fees/scenarios
//!        [--deposits 10000,100000,1000000] [--scale-params order_usd]
//! ```
//!
//! `--capture` replays the exact inputs of a live run and exits with an error
//! unless the digest equals the live one. `--from --to` replays the recorded
//! `pf_*` tables (`--db-url` or `DATABASE_URL`, read-only connection). Paper only:
//! nothing here can reach a venue.
//!
//! `--scenarios` runs the same window once per deposit and fee tier and writes
//! `scenarios.md` / `scenarios.json` into `--out` (BIG-02).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, ensure, Context};
use bot_core::platform::fee_scenarios::{self, Plan, Runner};
use bot_core::platform::fees;
use bot_core::platform::runtime::replay::{replay_capture, HistoryHost, Summary, Window};
use bot_core::platform::runtime::source_pf::{connect_read_only, load_instruments, PfSource};
use bot_core::platform::runtime::InstanceCfg;
use bot_core::platform::strategies::registry;
use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use shared_core::fees::FeeSchedule;
use shared_core::market::Instrument;

const OPTIONS: [&str; 13] = [
    "instance", "capture", "from", "to", "warmup-mins", "out", "source", "chunk-mins", "db-url", "fees", "scenarios",
    "deposits", "scale-params",
];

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
        let history =
            ["from", "to", "warmup-mins", "source", "chunk-mins", "db-url", "fees", "scenarios", "deposits", "scale-params"];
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

/// A recorded window, opened for reading.
struct Recorded {
    cfg: InstanceCfg,
    window: Window,
    schedules: BTreeMap<String, FeeSchedule>,
    catalog: Vec<Instrument>,
    source: PfSource,
}

async fn open(args: &Args) -> anyhow::Result<Recorded> {
    match args.get("source").unwrap_or("pf") {
        "pf" => {}
        "md" => bail!("--source md is not implemented yet (task F3-14)"),
        other => bail!("--source must be pf or md, got {other:?}"),
    }
    let cfg = args.instance()?.ok_or_else(|| anyhow!("--instance is required"))?;
    let window = Window { from: args.time("from")?, to: args.time("to")?, warmup: args.minutes("warmup-mins", cfg.warmup_mins)? };
    let schedules = fees::load_dir(Path::new(args.get("fees").unwrap_or("config/fees")))?;
    let subscriptions = registry::build(&cfg)?.subscriptions();

    let mut conn = connect_read_only(&args.db_url()?).await?;
    let catalog = load_instruments(&mut conn, &cfg.instruments).await?;
    let source = PfSource::new(conn, &subscriptions, (window.start(), window.to), args.minutes("chunk-mins", 10)?).await?;
    for venue in source.venues_without_clock() {
        eprintln!("warning: no clock offset recorded for {venue}; its receive times are used as they are");
    }
    Ok(Recorded { cfg, window, schedules, catalog, source })
}

fn check_rows(source: &PfSource) -> anyhow::Result<()> {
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
        host.feed(rows)?;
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
    let mut runner = Runner::new(&cfg, &catalog, schedules, &plan, &window, out)?;
    while let Some(rows) = source.next_chunk().await? {
        runner.feed(&rows)?;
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
}
