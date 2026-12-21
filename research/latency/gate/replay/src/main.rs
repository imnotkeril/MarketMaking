//! LAT-05 replay: one `mm` instance over one block of prepped LAT-02 rows.
//!
//! ```text
//! lat05_replay --instance FILE --rows FILE.rows.gz --from T --to T --warmup-mins N \
//!              --latency-ms L --catalog FILE.json --out DIR [--queue cancels_behind|pro_rata]
//! ```
//!
//! `--latency-ms L` sets the `binance_spot` latency of the instance: market data L/2 (rounded
//! down), order and cancel the rest, so the paper venue waits exactly L from the event the
//! strategy reacted to until the order or cancel works. Rows come on the exchange's time axis
//! (see ../prep.py); `at` never goes back (as in `source_md`). `--catalog` caches the venue's
//! instrument metadata (public REST, fetched once when the file is missing). `--queue` sets the
//! paper queue model (MM-Q1, `paper_queue` of the instance; default: the instance's, else
//! `cancels_behind`). Paper only.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::str::FromStr;

use anyhow::{anyhow, bail, ensure, Context};
use bot_core::platform::connectors::{self, ConnectorConfig};
use bot_core::platform::fees;
use bot_core::platform::runtime::replay::{HistoryHost, Window};
use bot_core::platform::runtime::source_md::{Item, MdRow};
use bot_core::platform::runtime::{InstanceCfg, LatencyCfg};
use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use shared_core::market::{BookSnapshot, Instrument, InstrumentId, MdEvent, MdPayload, TradePrint};
use shared_core::types::{Level, Side};

const CHUNK: usize = 50_000;

fn args() -> anyhow::Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    let mut raw = std::env::args().skip(1);
    while let Some(k) = raw.next() {
        let key = k.strip_prefix("--").ok_or_else(|| anyhow!("unexpected {k}"))?.to_owned();
        let v = raw.next().ok_or_else(|| anyhow!("--{key} needs a value"))?;
        map.insert(key, v);
    }
    Ok(map)
}

fn need<'a>(a: &'a BTreeMap<String, String>, k: &str) -> anyhow::Result<&'a str> {
    a.get(k).map(String::as_str).ok_or_else(|| anyhow!("--{k} is required"))
}

fn us(t: i64) -> anyhow::Result<DateTime<Utc>> {
    DateTime::from_timestamp_micros(t).ok_or_else(|| anyhow!("bad time {t}"))
}

fn levels(s: &str) -> anyhow::Result<Vec<Level>> {
    s.split('|')
        .map(|l| {
            let (p, q) = l.split_once(';').ok_or_else(|| anyhow!("bad level {l}"))?;
            Ok(Level::new(Decimal::from_str(p)?, Decimal::from_str(q)?))
        })
        .collect()
}

fn parse(line: &str, id: &InstrumentId) -> anyhow::Result<(i64, MdEvent)> {
    let f: Vec<&str> = line.split(',').collect();
    match f.first().copied() {
        Some("B") if f.len() == 4 => {
            let at: i64 = f[1].parse()?;
            let t = us(at)?;
            let payload = MdPayload::Book(BookSnapshot { bids: levels(f[2])?, asks: levels(f[3])?, sequence: None });
            Ok((at, MdEvent { instrument: id.clone(), ts_exchange: t, ts_local: t, payload }))
        }
        Some("T") if f.len() == 7 => {
            let at: i64 = f[1].parse()?;
            let aggressor = if f[5] == "S" { Side::Sell } else { Side::Buy };
            let print = TradePrint {
                price: Decimal::from_str(f[3])?,
                qty: Decimal::from_str(f[4])?,
                aggressor,
                trade_id: f[6].to_owned(),
            };
            Ok((at, MdEvent { instrument: id.clone(), ts_exchange: us(f[2].parse()?)?, ts_local: us(at)?, payload: MdPayload::Trade(print) }))
        }
        _ => bail!("bad row {line}"),
    }
}

async fn catalog(path: &Path, id: &InstrumentId) -> anyhow::Result<Vec<Instrument>> {
    if let Ok(text) = std::fs::read_to_string(path) {
        return Ok(serde_json::from_str(&text)?);
    }
    let listed = connectors::build(&id.venue, ConnectorConfig::default())?.instruments().await?;
    let one = listed.into_iter().find(|i| i.id == *id).ok_or_else(|| anyhow!("{id} is not listed"))?;
    let out = vec![one];
    std::fs::write(path, serde_json::to_string_pretty(&out)?)?;
    Ok(out)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let a = args()?;
    let mut cfg = InstanceCfg::from_yaml(&std::fs::read_to_string(need(&a, "instance")?)?).map_err(|e| anyhow!("{e:?}"))?;
    ensure!(cfg.instruments.len() == 1, "one instrument (binance_spot) expected");
    let id = cfg.instruments[0].clone();
    if let Some(q) = a.get("queue") {
        cfg.paper_queue = serde_json::from_value(serde_json::Value::String(q.clone())).map_err(|e| anyhow!("--queue {q}: {e}"))?;
    }
    let lat: u32 = need(&a, "latency-ms")?.parse()?;
    let md = lat / 2;
    cfg.latency.insert(id.venue.clone(), LatencyCfg { order_ms: lat - md, cancel_ms: lat - md, market_data_ms: md });
    let parse_t = |k: &str| -> anyhow::Result<DateTime<Utc>> { Ok(need(&a, k)?.parse::<DateTime<Utc>>()?) };
    let window = Window {
        from: parse_t("from")?,
        to: parse_t("to")?,
        warmup: Duration::minutes(need(&a, "warmup-mins")?.parse()?),
    };
    let cat = catalog(Path::new(need(&a, "catalog")?), &id).await?;
    let schedules = fees::load_dir(Path::new(a.get("fees").map_or("config/fees", String::as_str)))?;
    let out = Path::new(need(&a, "out")?);
    std::fs::create_dir_all(out)?;
    let mut host = HistoryHost::new(&cfg, &cat, schedules, &window, out)?;

    let file = std::fs::File::open(need(&a, "rows")?).context("rows")?;
    let reader = BufReader::with_capacity(1 << 20, flate2::read::MultiGzDecoder::new(file));
    let mut chunk = Vec::with_capacity(CHUNK);
    let mut reached = i64::MIN;
    let (mut rows, mut raised) = (0_u64, 0_u64);
    for line in reader.lines() {
        let line = line?;
        let (at, event) = parse(&line, &id)?;
        if at < reached {
            raised += 1;
        }
        reached = reached.max(at);
        chunk.push(MdRow { at: us(reached)?, item: Item::Market(event) });
        rows += 1;
        if chunk.len() == CHUNK {
            host.feed_rows(std::mem::take(&mut chunk))?;
        }
    }
    host.feed_rows(chunk)?;
    let summary = host.finish()?;
    let mut v = serde_json::to_value(&summary)?;
    v["lat05"] = serde_json::json!({ "latency_ms": lat, "rows": rows, "raised": raised, "queue": cfg.paper_queue });
    std::fs::write(out.join("summary.json"), serde_json::to_string_pretty(&v)? + "\n")?;
    println!("{}", serde_json::to_string(&v["lat05"])?);
    Ok(())
}
