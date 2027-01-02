//! `demo_replay`: a self-contained demo that needs no database, no network and no Docker.
//!
//! It replays 4 minutes of recorded BTCUSDT perpetual market data (one JSON row per line,
//! the same fixture the replay acceptance test uses) through the paper strategy runtime,
//! twice, and shows that the same input gives the same decisions, fills and digest.
//! Paper only: nothing here can reach a venue.
//!
//! ```text
//! demo_replay [--data FILE] [--out DIR]
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use bot_core::platform::runtime::replay::{HistoryHost, Summary, Window};
use bot_core::platform::runtime::source_pf::{order_rows, BookRow, ClockRow, Offsets, Timed, TradeRow};
use bot_core::platform::runtime::testkit::{instrument, schedules};
use bot_core::platform::runtime::InstanceCfg;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use shared_core::market::{InstrumentId, MdEvent};

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Row {
    Clock(ClockRow),
    Book(BookRow),
    Trade(TradeRow),
}

fn at(s: &str) -> DateTime<Utc> {
    s.parse().expect("valid timestamp")
}

fn load(path: &Path) -> Result<(Vec<MdEvent>, Offsets)> {
    let id: InstrumentId = "binance_usdm:BTCUSDT:perp".parse().context("instrument id")?;
    let (mut events, mut clock) = (Vec::new(), Vec::new());
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    for (n, line) in text.lines().enumerate() {
        match serde_json::from_str(line).with_context(|| format!("line {}", n + 1))? {
            Row::Clock(r) => clock.push(r),
            Row::Book(r) => events.push(r.into_event(&id).with_context(|| format!("line {}: bad row", n + 1))?),
            Row::Trade(r) => events.push(r.into_event(&id).with_context(|| format!("line {}: bad row", n + 1))?),
        }
    }
    if events.is_empty() {
        bail!("no market rows in {}", path.display());
    }
    Ok((events, Offsets::new(clock)))
}

fn cfg(every_secs: u32) -> Result<InstanceCfg> {
    InstanceCfg::from_yaml(&format!(
        "id: demo-probe\nstrategy: probe\nparams: {{ every_secs: {every_secs}, cancel_after_secs: 9 }}\n\
         instruments: [\"binance_usdm:BTCUSDT:perp\"]\nfee_tier: {{ binance_usdm: retail }}\n\
         latency: {{ binance_usdm: {{ order_ms: 50, cancel_ms: 50 }} }}\n"
    ))
    .map_err(|e| anyhow::anyhow!("{e}"))
}

fn run(out: &Path, every_secs: u32, rows: Vec<Timed>) -> Result<Summary> {
    let _ = fs::remove_dir_all(out);
    let window = Window { from: at("2026-12-11T23:16:00Z"), to: at("2026-12-11T23:20:00Z"), warmup: Duration::zero() };
    let mut host = HistoryHost::new(&cfg(every_secs)?, &[instrument()], schedules(), &window, out)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    host.feed(rows).map_err(|e| anyhow::anyhow!("{e}"))?;
    host.finish().map_err(|e| anyhow::anyhow!("{e}"))
}

fn main() -> Result<()> {
    let mut data = PathBuf::from("sample_data/btcusdt_4min.jsonl");
    let mut out = PathBuf::from("demo_output");
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--data" => data = PathBuf::from(args.next().context("--data needs a file")?),
            "--out" => out = PathBuf::from(args.next().context("--out needs a directory")?),
            other => bail!("unknown argument {other}; usage: demo_replay [--data FILE] [--out DIR]"),
        }
    }
    let (events, clock) = load(&data)?;
    println!("MarketMaking demo_replay (paper only, no database, no network)");
    println!("input: {} market rows from {}", events.len(), data.display());

    let timed = || order_rows(events.clone(), &clock);
    let a = run(&out.join("run_a"), 10, timed())?;
    let b = run(&out.join("run_b"), 10, timed())?;
    let c = run(&out.join("run_c_other_param"), 11, timed())?;

    println!("run A (every 10 s): orders {}, fills {}, digest {}", a.orders, a.fills, a.digest);
    println!("run B (same input): orders {}, fills {}, digest {}", b.orders, b.fills, b.digest);
    println!("run C (every 11 s): orders {}, fills {}, digest {}", c.orders, c.fills, c.digest);
    if a != b || fs::read_to_string(out.join("run_a/fills.csv"))? != fs::read_to_string(out.join("run_b/fills.csv"))? {
        bail!("FAIL: the same input gave different results");
    }
    if a.digest == c.digest {
        bail!("FAIL: the digest did not react to a changed parameter");
    }
    println!("OK: A and B are identical (decisions, fills, digest); C differs because a parameter changed.");
    println!("Files written to {} (fills.csv, decisions.log, summary.json per run).", out.display());
    Ok(())
}
