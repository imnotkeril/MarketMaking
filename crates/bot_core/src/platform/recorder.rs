//! Recorder of public market data into the `pf_*` hypertables (migration 021).
//!
//! Every event first updates [`Dq`]; a [`Sampler`] then thins the busy
//! streams (books 1 s, BBO on change at most every 200 ms, mark 1 s, OI on
//! change at most every 10 s, funding on change or once a minute) and a
//! batched writer inserts rows every second. Trades, liquidations and gaps
//! are kept in full. A failed flush is logged and dropped: paper research
//! data, connectors never block on the database. Clock offsets of every
//! connector go to `pf_clock` once a minute.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use shared_core::market::{InstrumentId, MarketData, MdEvent, MdPayload, Stream};
use shared_core::types::{Level, Side};
use sqlx::{PgPool, Postgres, QueryBuilder};
use tokio::sync::mpsc;
use tracing::{info, warn};

use super::dq::Dq;

/// Same file the sqlx migrator embeds for `mm_bot` (idempotent, see its header).
const SCHEMA: &str = include_str!("../../../../migrations/20260101000021_platform.up.sql");
const FLUSH_EVERY: Duration = Duration::from_secs(1);
const CLOCK_EVERY: Duration = Duration::from_mins(1);
const CHUNK: usize = 1000;
const WRITER_QUEUE: usize = 200_000;

/// Applies the platform schema (idempotent).
///
/// # Errors
/// On any SQL error.
pub async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(SCHEMA).execute(pool).await.map(|_| ())
}

/// Sampling intervals per stream (host receive time).
#[derive(Debug, Clone)]
pub struct SampleCfg {
    pub book: Duration,
    pub bbo: Duration,
    pub mark: Duration,
    pub oi: Duration,
    /// Funding is written on change, and at least this often.
    pub funding_heartbeat: Duration,
}

impl Default for SampleCfg {
    fn default() -> Self {
        Self {
            book: Duration::from_secs(1),
            bbo: Duration::from_millis(200),
            mark: Duration::from_secs(1),
            oi: Duration::from_secs(10),
            funding_heartbeat: Duration::from_mins(1),
        }
    }
}

#[derive(Debug, Default)]
struct Last {
    at: Option<DateTime<Utc>>,
    /// Value fingerprint for change detection.
    value: Option<(Decimal, Decimal, Decimal, Decimal)>,
}

/// Decides which events become rows.
#[derive(Debug, Default)]
pub struct Sampler {
    cfg: SampleCfg,
    last: HashMap<(InstrumentId, Stream), Last>,
}

impl Sampler {
    #[must_use]
    pub fn new(cfg: SampleCfg) -> Self {
        Self { cfg, last: HashMap::new() }
    }

    /// `true` when the event should be written.
    pub fn accept(&mut self, ev: &MdEvent) -> bool {
        let z = Decimal::ZERO;
        let (stream, every, value, on_change) = match &ev.payload {
            MdPayload::Trade(_) | MdPayload::Liquidation(_) | MdPayload::Gap(_) => return true,
            MdPayload::Book(_) => (Stream::Book, self.cfg.book, None, false),
            MdPayload::Mark(_) => (Stream::Mark, self.cfg.mark, None, false),
            MdPayload::Bbo(b) => (Stream::Bbo, self.cfg.bbo, Some((b.bid, b.bid_size, b.ask, b.ask_size)), true),
            MdPayload::OpenInterest(o) => (Stream::OpenInterest, self.cfg.oi, Some((o.qty, z, z, z)), true),
            MdPayload::Funding(f) => {
                let t = f.funding_time.map_or(z, |t| Decimal::from(t.timestamp()));
                (Stream::Funding, Duration::ZERO, Some((f.rate, t, z, z)), true)
            }
        };
        let last = self.last.entry((ev.instrument.clone(), stream)).or_default();
        let elapsed = last.at.map(|t| (ev.ts_local - t).to_std().unwrap_or(Duration::ZERO));
        let due = elapsed.is_none_or(|e| e >= every);
        let changed = value != last.value;
        let write = if stream == Stream::Funding {
            changed || elapsed.is_none_or(|e| e >= self.cfg.funding_heartbeat)
        } else if on_change {
            due && changed
        } else {
            due
        };
        if write {
            last.at = Some(ev.ts_local);
            last.value = value;
        }
        write
    }
}

/// A row for the writer.
#[derive(Debug, Clone, PartialEq)]
pub enum PfRow {
    Event(MdEvent),
    Clock { ts: DateTime<Utc>, venue: String, offset_ms: i64 },
}

/// Runs the recorder until `rx` closes: DQ + sampling + batched writes, and
/// a clock-offset row per source every minute.
pub async fn run(pool: PgPool, mut rx: mpsc::Receiver<MdEvent>, dq: Arc<Dq>, sources: Vec<Arc<dyn MarketData>>, cfg: SampleCfg) {
    let (wtx, wrx) = mpsc::channel::<PfRow>(WRITER_QUEUE);
    let writer = tokio::spawn(run_writer(pool, wrx));
    let mut sampler = Sampler::new(cfg);
    let mut clock_tick = tokio::time::interval(CLOCK_EVERY);
    let mut dropped: u64 = 0;
    loop {
        tokio::select! {
            ev = rx.recv() => {
                let Some(ev) = ev else { break };
                dq.observe(&ev);
                if sampler.accept(&ev) && wtx.try_send(PfRow::Event(ev)).is_err() {
                    dropped += 1;
                    if dropped.is_power_of_two() {
                        warn!(dropped, "recorder writer queue full; rows dropped");
                    }
                }
            }
            _ = clock_tick.tick() => {
                let now = Utc::now();
                for s in &sources {
                    if let Some(offset_ms) = s.clock_offset_ms() {
                        dq.record_clock(s.venue().as_str(), offset_ms);
                        let _ = wtx.try_send(PfRow::Clock { ts: now, venue: s.venue().to_string(), offset_ms });
                    }
                }
            }
        }
    }
    drop(wtx);
    let _ = writer.await;
    info!("recorder stopped");
}

/// Batches rows by table and flushes every [`FLUSH_EVERY`].
pub async fn run_writer(pool: PgPool, mut rx: mpsc::Receiver<PfRow>) {
    let mut batch = Batch::default();
    let mut tick = tokio::time::interval(FLUSH_EVERY);
    loop {
        tokio::select! {
            r = rx.recv() => {
                let Some(r) = r else {
                    flush(&pool, std::mem::take(&mut batch)).await;
                    return;
                };
                batch.push(r);
            }
            _ = tick.tick() => {
                if !batch.is_empty() {
                    flush(&pool, std::mem::take(&mut batch)).await;
                }
            }
        }
    }
}

#[derive(Debug, Default)]
struct Batch {
    book: Vec<MdEvent>,
    bbo: Vec<MdEvent>,
    trades: Vec<MdEvent>,
    funding: Vec<MdEvent>,
    mark: Vec<MdEvent>,
    oi: Vec<MdEvent>,
    liq: Vec<MdEvent>,
    gaps: Vec<MdEvent>,
    clock: Vec<(DateTime<Utc>, String, i64)>,
}

impl Batch {
    fn push(&mut self, r: PfRow) {
        match r {
            PfRow::Clock { ts, venue, offset_ms } => self.clock.push((ts, venue, offset_ms)),
            PfRow::Event(e) => {
                let v = match e.payload {
                    MdPayload::Book(_) => &mut self.book,
                    MdPayload::Bbo(_) => &mut self.bbo,
                    MdPayload::Trade(_) => &mut self.trades,
                    MdPayload::Funding(_) => &mut self.funding,
                    MdPayload::Mark(_) => &mut self.mark,
                    MdPayload::OpenInterest(_) => &mut self.oi,
                    MdPayload::Liquidation(_) => &mut self.liq,
                    MdPayload::Gap(_) => &mut self.gaps,
                };
                v.push(e);
            }
        }
    }

    fn is_empty(&self) -> bool {
        [&self.book, &self.bbo, &self.trades, &self.funding, &self.mark, &self.oi, &self.liq, &self.gaps].iter().all(|v| v.is_empty())
            && self.clock.is_empty()
    }
}

fn f(d: Decimal) -> f64 {
    d.to_f64().unwrap_or(f64::NAN)
}

fn side(s: Side) -> &'static str {
    match s {
        Side::Buy => "buy",
        Side::Sell => "sell",
    }
}

fn arrays(levels: &[Level]) -> (Vec<f64>, Vec<f64>) {
    levels.iter().map(|l| (f(l.price), f(l.size))).unzip()
}

async fn exec(pool: &PgPool, table: &str, mut qb: QueryBuilder<'_, Postgres>) {
    if let Err(err) = qb.build().execute(pool).await {
        warn!(table, error = %err, "recorder insert failed; rows dropped");
    }
}

/// Builds `INSERT INTO <table> (<cols>) VALUES ...` for events and runs it in chunks.
macro_rules! insert_events {
    ($pool:expr, $rows:expr, $table:literal, $cols:literal, |$s:ident, $e:ident| $bind:block) => {
        for chunk in $rows.chunks(CHUNK) {
            let mut qb = QueryBuilder::new(concat!("INSERT INTO ", $table, " (", $cols, ") "));
            qb.push_values(chunk, |mut $s, $e: &MdEvent| $bind);
            exec($pool, $table, qb).await;
        }
    };
}

#[allow(clippy::too_many_lines)]
async fn flush(pool: &PgPool, b: Batch) {
    let id = |e: &MdEvent| (e.instrument.venue.to_string(), e.instrument.symbol.clone());
    insert_events!(pool, b.book, "pf_book", "ts, ts_local, venue, symbol, seq, bid_px, bid_sz, ask_px, ask_sz", |s, e| {
        if let MdPayload::Book(bk) = &e.payload {
            let (v, sym) = id(e);
            let ((bp, bs), (ap, az)) = (arrays(&bk.bids), arrays(&bk.asks));
            let seq = bk.sequence.and_then(|q| i64::try_from(q).ok());
            s.push_bind(e.ts_exchange).push_bind(e.ts_local).push_bind(v).push_bind(sym).push_bind(seq);
            s.push_bind(bp).push_bind(bs).push_bind(ap).push_bind(az);
        }
    });
    insert_events!(pool, b.bbo, "pf_bbo", "ts, ts_local, venue, symbol, bid, bid_sz, ask, ask_sz", |s, e| {
        if let MdPayload::Bbo(q) = &e.payload {
            let (v, sym) = id(e);
            s.push_bind(e.ts_exchange).push_bind(e.ts_local).push_bind(v).push_bind(sym);
            s.push_bind(f(q.bid)).push_bind(f(q.bid_size)).push_bind(f(q.ask)).push_bind(f(q.ask_size));
        }
    });
    insert_events!(pool, b.trades, "pf_trades", "ts, ts_local, venue, symbol, px, qty, side, trade_id", |s, e| {
        if let MdPayload::Trade(t) = &e.payload {
            let (v, sym) = id(e);
            s.push_bind(e.ts_exchange).push_bind(e.ts_local).push_bind(v).push_bind(sym);
            s.push_bind(f(t.price)).push_bind(f(t.qty)).push_bind(side(t.aggressor)).push_bind(t.trade_id.clone());
        }
    });
    insert_events!(pool, b.funding, "pf_funding", "ts, venue, symbol, rate, funding_time, predicted", |s, e| {
        if let MdPayload::Funding(x) = &e.payload {
            let (v, sym) = id(e);
            s.push_bind(e.ts_exchange).push_bind(v).push_bind(sym).push_bind(f(x.rate)).push_bind(x.funding_time).push_bind(x.predicted);
        }
    });
    insert_events!(pool, b.mark, "pf_mark", "ts, venue, symbol, mark, index_px", |s, e| {
        if let MdPayload::Mark(m) = &e.payload {
            let (v, sym) = id(e);
            s.push_bind(e.ts_exchange).push_bind(v).push_bind(sym).push_bind(f(m.mark)).push_bind(m.index.map(f));
        }
    });
    insert_events!(pool, b.oi, "pf_oi", "ts, venue, symbol, qty, notional", |s, e| {
        if let MdPayload::OpenInterest(o) = &e.payload {
            let (v, sym) = id(e);
            s.push_bind(e.ts_exchange).push_bind(v).push_bind(sym).push_bind(f(o.qty)).push_bind(o.notional.map(f));
        }
    });
    insert_events!(pool, b.liq, "pf_liquidations", "ts, ts_local, venue, symbol, side, px, qty", |s, e| {
        if let MdPayload::Liquidation(l) = &e.payload {
            let (v, sym) = id(e);
            s.push_bind(e.ts_exchange).push_bind(e.ts_local).push_bind(v).push_bind(sym);
            s.push_bind(side(l.side)).push_bind(f(l.price)).push_bind(f(l.qty));
        }
    });
    insert_events!(pool, b.gaps, "pf_gaps", "ts, venue, symbol, stream, reason", |s, e| {
        if let MdPayload::Gap(g) = &e.payload {
            let (v, sym) = id(e);
            s.push_bind(e.ts_local).push_bind(v).push_bind(sym).push_bind(g.stream.as_str()).push_bind(g.reason.clone());
        }
    });
    for chunk in b.clock.chunks(CHUNK) {
        let mut qb = QueryBuilder::new("INSERT INTO pf_clock (ts, venue, offset_ms) ");
        qb.push_values(chunk, |mut s, (ts, v, o)| {
            s.push_bind(*ts).push_bind(v.clone()).push_bind(*o);
        });
        exec(pool, "pf_clock", qb).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::market::{Bbo, BookSnapshot, Funding, Mark, OpenInterest, StreamGap, TradePrint};

    fn ev(ms: i64, payload: MdPayload) -> MdEvent {
        let t = DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap();
        MdEvent { instrument: "bybit_linear:BTCUSDT:perp".parse().unwrap(), ts_exchange: t, ts_local: t, payload }
    }

    fn bbo(bid: Decimal) -> MdPayload {
        MdPayload::Bbo(Bbo { bid, bid_size: dec!(1), ask: bid + dec!(1), ask_size: dec!(1) })
    }

    fn accepted(s: &mut Sampler, evs: &[MdEvent]) -> Vec<i64> {
        evs.iter().filter(|e| s.accept(e)).map(|e| e.ts_local.timestamp_millis() - 1_800_000_000_000).collect()
    }

    #[test]
    fn schema_is_the_migration_file_and_idempotent() {
        assert!(SCHEMA.contains("CREATE TABLE IF NOT EXISTS pf_book"));
        for line in SCHEMA.lines().map(str::trim) {
            if line.starts_with("CREATE TABLE") || line.starts_with("CREATE INDEX") {
                assert!(line.contains("IF NOT EXISTS"), "{line}");
            }
            if line.starts_with("SELECT create_hypertable") || line.starts_with("SELECT add_") {
                assert!(line.contains("if_not_exists => TRUE"), "{line}");
            }
        }
    }

    #[test]
    fn should_sample_books_and_marks_to_one_second() {
        let mut s = Sampler::default();
        let book = || MdPayload::Book(BookSnapshot { bids: vec![], asks: vec![], sequence: None });
        let evs: Vec<MdEvent> = [0, 100, 999, 1000, 1500, 2100].iter().map(|ms| ev(*ms, book())).collect();
        assert_eq!(accepted(&mut s, &evs), vec![0, 1000, 2100]);
        let marks: Vec<MdEvent> = [0, 400, 1200].iter().map(|ms| ev(*ms, MdPayload::Mark(Mark { mark: dec!(1), index: None }))).collect();
        assert_eq!(accepted(&mut s, &marks), vec![0, 1200]);
    }

    #[test]
    fn should_write_bbo_only_on_change_and_at_most_every_200ms() {
        let mut s = Sampler::new(SampleCfg::default());
        let evs = vec![ev(0, bbo(dec!(10))), ev(50, bbo(dec!(11))), ev(250, bbo(dec!(11))), ev(500, bbo(dec!(11))), ev(800, bbo(dec!(12)))];
        assert_eq!(accepted(&mut s, &evs), vec![0, 250, 800]);
    }

    #[test]
    fn should_write_funding_on_change_or_heartbeat_and_keep_all_trades() {
        let mut s = Sampler::new(SampleCfg::default());
        let fund = |r| MdPayload::Funding(Funding { rate: r, funding_time: None, predicted: true });
        let evs = vec![ev(0, fund(dec!(0.0001))), ev(1000, fund(dec!(0.0001))), ev(2000, fund(dec!(0.0002))), ev(62_000, fund(dec!(0.0002)))];
        assert_eq!(accepted(&mut s, &evs), vec![0, 2000, 62_000]);
        let oi = |q| MdPayload::OpenInterest(OpenInterest { qty: q, notional: None });
        assert_eq!(accepted(&mut s, &[ev(0, oi(dec!(5))), ev(11_000, oi(dec!(5))), ev(12_000, oi(dec!(6)))]), vec![0, 12_000]);
        let trade = || MdPayload::Trade(TradePrint { price: dec!(1), qty: dec!(1), aggressor: Side::Buy, trade_id: "1".into() });
        let gap = MdPayload::Gap(StreamGap { stream: Stream::Book, reason: "x".into() });
        assert_eq!(accepted(&mut s, &[ev(0, trade()), ev(0, trade()), ev(0, gap)]), vec![0, 0, 0]);
    }

    #[test]
    fn should_route_rows_to_tables() {
        let mut b = Batch::default();
        assert!(b.is_empty());
        b.push(PfRow::Event(ev(0, bbo(dec!(1)))));
        b.push(PfRow::Clock { ts: Utc::now(), venue: "okx_swap".into(), offset_ms: 4475 });
        assert_eq!((b.bbo.len(), b.clock.len(), b.book.len()), (1, 1, 0));
        assert!(!b.is_empty());
        assert_eq!(arrays(&[Level::new(dec!(1.5), dec!(2))]), (vec![1.5], vec![2.0]));
    }

    /// `PF_TEST_DATABASE_URL=postgres://... cargo test -p bot_core --lib platform::recorder -- --ignored`
    #[tokio::test]
    #[ignore = "needs a TimescaleDB"]
    async fn should_write_every_table() {
        let url = std::env::var("PF_TEST_DATABASE_URL").expect("PF_TEST_DATABASE_URL");
        let pool = PgPool::connect(&url).await.unwrap();
        ensure_schema(&pool).await.unwrap();
        ensure_schema(&pool).await.unwrap();
        let book = MdPayload::Book(BookSnapshot { bids: vec![Level::new(dec!(1), dec!(2))], asks: vec![Level::new(dec!(3), dec!(4))], sequence: Some(7) });
        let payloads = vec![
            book,
            bbo(dec!(1)),
            MdPayload::Trade(TradePrint { price: dec!(1), qty: dec!(1), aggressor: Side::Sell, trade_id: "t1".into() }),
            MdPayload::Funding(Funding { rate: dec!(0.0001), funding_time: Some(Utc::now()), predicted: true }),
            MdPayload::Mark(Mark { mark: dec!(1), index: Some(dec!(1)) }),
            MdPayload::OpenInterest(OpenInterest { qty: dec!(5), notional: None }),
            MdPayload::Liquidation(shared_core::market::Liquidation { side: Side::Sell, price: dec!(1), qty: dec!(1) }),
            MdPayload::Gap(StreamGap { stream: Stream::Trades, reason: "test".into() }),
        ];
        let mut b = Batch::default();
        for p in payloads {
            b.push(PfRow::Event(ev(0, p)));
        }
        b.push(PfRow::Clock { ts: Utc::now(), venue: "bybit_linear".into(), offset_ms: 1 });
        flush(&pool, b).await;
        for t in ["pf_book", "pf_bbo", "pf_trades", "pf_funding", "pf_mark", "pf_oi", "pf_liquidations", "pf_gaps", "pf_clock"] {
            let n: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {t}")).fetch_one(&pool).await.unwrap();
            assert!(n >= 1, "{t} empty");
        }
    }
}
