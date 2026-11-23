//! Market-data recorder (F-13): raw public trades and top-N book snapshots per
//! venue into the `md_trades` / `md_book` hypertables (migration 015), for
//! replay and microstructure research.
//!
//! The recorder is a pure observer and stays off the trading path:
//! * the taps subscribe to `bus.trade_tx` / `bus.orderbook_tx` (broadcast
//!   receivers; a slow tap lags itself, never the producers);
//! * rows go through a bounded `mpsc` queue with `try_send`: when the writer
//!   (or the database) falls behind the row is DROPPED and counted, nothing
//!   ever awaits;
//! * the writer batches by size or time and writes with one multi-row INSERT
//!   per table per flush; a failed batch is dropped and counted, not retried.
//!
//! Books are sampled, not streamed: the tap keeps the latest book per venue
//! and emits one snapshot per venue every `snapshot_interval_ms`, only if the
//! book changed since the previous snapshot (consumers forward-fill).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::types::{Level, Orderbook, Side, Trade, Venue};
use sqlx::PgPool;
use tokio::sync::{broadcast, mpsc};
use tokio::time::MissedTickBehavior;
use tracing::{error, info, warn};

use crate::bus::Bus;
use crate::config::RecorderConfig;

/// Upper bound on one database write; a stuck write drops its batch.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Rows per INSERT statement (8 binds per row stays far below the 65535 limit).
const INSERT_CHUNK: usize = 1000;
/// How often the counters are logged.
const REPORT_EVERY: Duration = Duration::from_mins(1);

/// One recorded public trade (table `md_trades`).
#[derive(Debug, Clone, PartialEq)]
pub struct TradeRow {
    /// Exchange timestamp.
    pub ts: DateTime<Utc>,
    /// Local arrival time.
    pub recv_ts: DateTime<Utc>,
    pub venue: Venue,
    pub price: Decimal,
    pub size: Decimal,
    /// Aggressor side.
    pub side: Side,
    pub trade_id: String,
}

/// One recorded book snapshot (table `md_book`): best level first, bids
/// descending and asks ascending by price; the four arrays are index-aligned.
#[derive(Debug, Clone, PartialEq)]
pub struct BookRow {
    pub ts: DateTime<Utc>,
    pub recv_ts: DateTime<Utc>,
    pub venue: Venue,
    pub bid_px: Vec<Decimal>,
    pub bid_sz: Vec<Decimal>,
    pub ask_px: Vec<Decimal>,
    pub ask_sz: Vec<Decimal>,
}

/// A row travelling from a tap to the writer.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Trade(TradeRow),
    Book(BookRow),
}

/// Recorder counters, shared by the taps, the writer and the reporter.
#[derive(Debug, Default)]
pub struct RecorderStats {
    pub trades_written: AtomicU64,
    pub books_written: AtomicU64,
    /// Rows lost to a full queue, a lagging tap or a failed write.
    pub dropped: AtomicU64,
    pub write_errors: AtomicU64,
}

/// Producer side: non-blocking hand-off into the bounded queue.
#[derive(Clone)]
pub struct Recorder {
    tx: mpsc::Sender<Row>,
    stats: Arc<RecorderStats>,
}

impl Recorder {
    /// Builds the queue (`queue_cap` rows) and returns the producer handle
    /// plus the receiver for [`run_writer`].
    #[must_use]
    pub fn channel(queue_cap: usize) -> (Self, mpsc::Receiver<Row>, Arc<RecorderStats>) {
        let (tx, rx) = mpsc::channel(queue_cap.max(1));
        let stats = Arc::new(RecorderStats::default());
        (Self { tx, stats: Arc::clone(&stats) }, rx, stats)
    }

    /// Queues `row` without ever waiting; returns `false` (and counts a drop)
    /// when the queue is full or closed.
    pub fn offer(&self, row: Row) -> bool {
        if self.tx.try_send(row).is_ok() {
            true
        } else {
            self.stats.dropped.fetch_add(1, Ordering::Relaxed);
            false
        }
    }

    /// Shared counters.
    #[must_use]
    pub fn stats(&self) -> &Arc<RecorderStats> {
        &self.stats
    }
}

/// Builds the stored snapshot of `book`: sorted best-first and cut to `depth`
/// levels per side (venue feeds are not guaranteed to deliver sorted levels).
#[must_use]
pub fn snapshot(book: &Orderbook, depth: usize, recv_ts: DateTime<Utc>) -> BookRow {
    let side = |levels: &[Level], bids: bool| -> (Vec<Decimal>, Vec<Decimal>) {
        let mut v: Vec<Level> = levels.to_vec();
        if bids {
            v.sort_by_key(|l| std::cmp::Reverse(l.price));
        } else {
            v.sort_by_key(|l| l.price);
        }
        v.truncate(depth);
        (v.iter().map(|l| l.price).collect(), v.iter().map(|l| l.size).collect())
    };
    let (bid_px, bid_sz) = side(&book.bids, true);
    let (ask_px, ask_sz) = side(&book.asks, false);
    BookRow { ts: book.timestamp, recv_ts, venue: book.venue, bid_px, bid_sz, ask_px, ask_sz }
}

/// Keeps the latest book per venue and hands out one snapshot per changed
/// venue each time it is drained (the tap drains it every snapshot interval).
#[derive(Debug)]
pub struct BookSampler {
    depth: usize,
    latest: HashMap<Venue, (Orderbook, bool)>,
}

impl BookSampler {
    #[must_use]
    pub fn new(depth: usize) -> Self {
        Self { depth, latest: HashMap::new() }
    }

    /// Remembers `book` as the venue's latest and marks it changed.
    pub fn update(&mut self, book: Orderbook) {
        self.latest.insert(book.venue, (book, true));
    }

    /// Snapshots of every venue whose book changed since the last drain,
    /// in `Venue::ALL` order.
    pub fn drain(&mut self, now: DateTime<Utc>) -> Vec<BookRow> {
        let depth = self.depth;
        let mut out = Vec::new();
        for venue in Venue::ALL {
            if let Some((book, dirty)) = self.latest.get_mut(&venue) {
                if *dirty {
                    *dirty = false;
                    out.push(snapshot(book, depth, now));
                }
            }
        }
        out
    }
}

/// Destination of the batches; [`PgSink`] in production, a mock in tests.
#[async_trait]
pub trait RowSink: Send + Sync {
    /// Writes one batch.
    ///
    /// # Errors
    /// A message describing the storage failure; the batch is then dropped.
    async fn write(&self, trades: &[TradeRow], books: &[BookRow]) -> Result<(), String>;
}

/// Batching knobs of [`run_writer`].
#[derive(Debug, Clone, Copy)]
pub struct WriterConfig {
    pub flush_interval: Duration,
    pub flush_max_rows: usize,
}

/// Drains `rx` into `sink`, flushing when `flush_max_rows` rows are pending
/// or every `flush_interval` (whichever comes first); flushes the remainder
/// and returns once every producer has dropped.
pub async fn run_writer<S: RowSink>(
    mut rx: mpsc::Receiver<Row>,
    sink: S,
    cfg: WriterConfig,
    stats: Arc<RecorderStats>,
) {
    let mut trades: Vec<TradeRow> = Vec::new();
    let mut books: Vec<BookRow> = Vec::new();
    let mut tick = tokio::time::interval(cfg.flush_interval);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    tick.tick().await; // the first tick is immediate: start the interval now
    loop {
        tokio::select! {
            row = rx.recv() => match row {
                Some(Row::Trade(t)) => trades.push(t),
                Some(Row::Book(b)) => books.push(b),
                None => {
                    flush(&sink, &mut trades, &mut books, &stats).await;
                    return;
                }
            },
            _ = tick.tick() => {
                flush(&sink, &mut trades, &mut books, &stats).await;
                continue;
            }
        }
        if trades.len() + books.len() >= cfg.flush_max_rows {
            flush(&sink, &mut trades, &mut books, &stats).await;
        }
    }
}

async fn flush<S: RowSink>(
    sink: &S,
    trades: &mut Vec<TradeRow>,
    books: &mut Vec<BookRow>,
    stats: &RecorderStats,
) {
    if trades.is_empty() && books.is_empty() {
        return;
    }
    let (nt, nb) = (trades.len() as u64, books.len() as u64);
    match tokio::time::timeout(WRITE_TIMEOUT, sink.write(trades, books)).await {
        Ok(Ok(())) => {
            stats.trades_written.fetch_add(nt, Ordering::Relaxed);
            stats.books_written.fetch_add(nb, Ordering::Relaxed);
        }
        Ok(Err(err)) => {
            stats.write_errors.fetch_add(1, Ordering::Relaxed);
            stats.dropped.fetch_add(nt + nb, Ordering::Relaxed);
            error!(error = %err, rows = nt + nb, "market-data batch not recorded");
        }
        Err(_) => {
            stats.write_errors.fetch_add(1, Ordering::Relaxed);
            stats.dropped.fetch_add(nt + nb, Ordering::Relaxed);
            error!(rows = nt + nb, "market-data batch write timed out; not recorded");
        }
    }
    trades.clear();
    books.clear();
}

/// `md_trades` / `md_book` writer for one trading symbol.
pub struct PgSink {
    pool: PgPool,
    symbol: String,
}

impl PgSink {
    #[must_use]
    pub fn new(pool: PgPool, symbol: String) -> Self {
        Self { pool, symbol }
    }
}

fn side_str(side: Side) -> &'static str {
    match side {
        Side::Buy => "BUY",
        Side::Sell => "SELL",
    }
}

#[async_trait]
impl RowSink for PgSink {
    async fn write(&self, trades: &[TradeRow], books: &[BookRow]) -> Result<(), String> {
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
        for chunk in trades.chunks(INSERT_CHUNK) {
            let mut qb = sqlx::QueryBuilder::new(
                "INSERT INTO md_trades (ts, recv_ts, symbol, venue, price, size, side, trade_id) ",
            );
            qb.push_values(chunk, |mut b, t| {
                b.push_bind(t.ts)
                    .push_bind(t.recv_ts)
                    .push_bind(self.symbol.as_str())
                    .push_bind(t.venue.as_str())
                    .push_bind(t.price)
                    .push_bind(t.size)
                    .push_bind(side_str(t.side))
                    .push_bind(t.trade_id.as_str());
            });
            qb.build().execute(&mut *tx).await.map_err(|e| e.to_string())?;
        }
        for chunk in books.chunks(INSERT_CHUNK) {
            let mut qb = sqlx::QueryBuilder::new(
                "INSERT INTO md_book (ts, recv_ts, symbol, venue, bid_px, bid_sz, ask_px, ask_sz) ",
            );
            qb.push_values(chunk, |mut b, r| {
                b.push_bind(r.ts)
                    .push_bind(r.recv_ts)
                    .push_bind(self.symbol.as_str())
                    .push_bind(r.venue.as_str())
                    .push_bind(&r.bid_px)
                    .push_bind(&r.bid_sz)
                    .push_bind(&r.ask_px)
                    .push_bind(&r.ask_sz);
            });
            qb.build().execute(&mut *tx).await.map_err(|e| e.to_string())?;
        }
        tx.commit().await.map_err(|e| e.to_string())
    }
}

/// Trade tap: every public trade (our own paper fills excluded) goes to the
/// recorder; broadcast lag is counted as dropped rows.
async fn trade_tap(mut rx: broadcast::Receiver<Trade>, rec: Recorder) {
    loop {
        match rx.recv().await {
            Ok(t) if !t.is_our_fill => {
                rec.offer(Row::Trade(TradeRow {
                    ts: t.timestamp,
                    recv_ts: Utc::now(),
                    venue: t.venue,
                    price: t.price,
                    size: t.size,
                    side: t.side,
                    trade_id: t.trade_id,
                }));
            }
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(n)) => {
                rec.stats.dropped.fetch_add(n, Ordering::Relaxed);
            }
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

/// Book tap: remembers the latest book per venue, emits snapshots on a timer.
async fn book_tap(mut rx: broadcast::Receiver<Orderbook>, rec: Recorder, cfg: RecorderConfig) {
    let mut sampler = BookSampler::new(cfg.depth);
    let mut tick = tokio::time::interval(Duration::from_millis(cfg.snapshot_interval_ms));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            book = rx.recv() => match book {
                Ok(b) => sampler.update(b),
                // Only the newest book per venue matters; a lag loses nothing.
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            },
            _ = tick.tick() => {
                for row in sampler.drain(Utc::now()) {
                    rec.offer(Row::Book(row));
                }
            }
        }
    }
}

async fn reporter(stats: Arc<RecorderStats>) {
    let mut tick = tokio::time::interval(REPORT_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    tick.tick().await;
    let (mut t0, mut b0, mut d0, mut e0) = (0, 0, 0, 0);
    loop {
        tick.tick().await;
        let t = stats.trades_written.load(Ordering::Relaxed);
        let b = stats.books_written.load(Ordering::Relaxed);
        let d = stats.dropped.load(Ordering::Relaxed);
        let e = stats.write_errors.load(Ordering::Relaxed);
        let dropped_now = d - d0;
        let line = (t - t0, b - b0, dropped_now, e - e0, t, b, d);
        if dropped_now > 0 {
            warn!(
                trades = line.0, books = line.1, dropped = line.2, write_errors = line.3,
                total_trades = line.4, total_books = line.5, total_dropped = line.6,
                "recorder last minute (rows were dropped)"
            );
        } else {
            info!(
                trades = line.0, books = line.1, dropped = line.2, write_errors = line.3,
                total_trades = line.4, total_books = line.5, total_dropped = line.6,
                "recorder last minute"
            );
        }
        (t0, b0, d0, e0) = (t, b, d, e);
    }
}

/// Starts the writer, both taps and the minute reporter on `bus`. Does
/// nothing (returns `None`) when `cfg.enabled` is false.
#[must_use]
pub fn spawn(pool: PgPool, bus: &Bus, cfg: &RecorderConfig, symbol: &str) -> Option<Recorder> {
    if !cfg.enabled {
        info!("market-data recorder disabled (recorder.enabled = false)");
        return None;
    }
    let (rec, rx, stats) = Recorder::channel(cfg.queue_cap);
    let writer_cfg = WriterConfig {
        flush_interval: Duration::from_millis(cfg.flush_interval_ms),
        flush_max_rows: cfg.flush_max_rows,
    };
    tokio::spawn(run_writer(rx, PgSink::new(pool, symbol.to_string()), writer_cfg, Arc::clone(&stats)));
    tokio::spawn(trade_tap(bus.trade_tx.subscribe(), rec.clone()));
    tokio::spawn(book_tap(bus.orderbook_tx.subscribe(), rec.clone(), cfg.clone()));
    tokio::spawn(reporter(stats));
    info!(
        %symbol, depth = cfg.depth, snapshot_ms = cfg.snapshot_interval_ms,
        flush_ms = cfg.flush_interval_ms, flush_rows = cfg.flush_max_rows, queue = cfg.queue_cap,
        "market-data recorder started"
    );
    Some(rec)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use rust_decimal_macros::dec;

    use super::*;

    fn trade(n: u32) -> Row {
        Row::Trade(TradeRow {
            ts: Utc::now(),
            recv_ts: Utc::now(),
            venue: Venue::Binance,
            price: dec!(100),
            size: dec!(1),
            side: Side::Buy,
            trade_id: n.to_string(),
        })
    }

    fn book_row() -> Row {
        Row::Book(BookRow {
            ts: Utc::now(),
            recv_ts: Utc::now(),
            venue: Venue::Kraken,
            bid_px: vec![dec!(99)],
            bid_sz: vec![dec!(1)],
            ask_px: vec![dec!(101)],
            ask_sz: vec![dec!(1)],
        })
    }

    #[derive(Clone, Default)]
    struct MockSink {
        /// `(trades, books)` per write call.
        batches: Arc<Mutex<Vec<(usize, usize)>>>,
    }

    impl MockSink {
        fn batches(&self) -> Vec<(usize, usize)> {
            self.batches.lock().expect("lock").clone()
        }
    }

    #[async_trait]
    impl RowSink for MockSink {
        async fn write(&self, trades: &[TradeRow], books: &[BookRow]) -> Result<(), String> {
            self.batches.lock().expect("lock").push((trades.len(), books.len()));
            Ok(())
        }
    }

    fn level(p: Decimal, s: Decimal) -> Level {
        Level { price: p, size: s }
    }

    fn start_writer(max_rows: usize, flush_ms: u64) -> (Recorder, MockSink, Arc<RecorderStats>) {
        let (rec, rx, stats) = Recorder::channel(64);
        let sink = MockSink::default();
        let cfg = WriterConfig { flush_interval: Duration::from_millis(flush_ms), flush_max_rows: max_rows };
        tokio::spawn(run_writer(rx, sink.clone(), cfg, Arc::clone(&stats)));
        (rec, sink, stats)
    }

    #[tokio::test(start_paused = true)]
    async fn flushes_when_the_batch_is_full() {
        let (rec, sink, stats) = start_writer(3, 3_600_000);
        for n in 0..3 {
            assert!(rec.offer(trade(n)));
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(sink.batches(), vec![(3, 0)]);
        assert_eq!(stats.trades_written.load(Ordering::Relaxed), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn holds_a_partial_batch_until_the_interval_elapses() {
        let (rec, sink, stats) = start_writer(1000, 500);
        rec.offer(trade(1));
        rec.offer(book_row());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(sink.batches().is_empty(), "flushed too early");
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(sink.batches(), vec![(1, 1)]);
        assert_eq!(stats.books_written.load(Ordering::Relaxed), 1);
        // An idle interval writes nothing.
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(sink.batches().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn flushes_the_remainder_when_producers_drop() {
        let (rec, sink, _stats) = start_writer(1000, 3_600_000);
        rec.offer(trade(1));
        drop(rec);
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(sink.batches(), vec![(1, 0)]);
    }

    #[tokio::test]
    async fn offer_drops_and_counts_instead_of_blocking_when_full() {
        // No consumer at all: the queue holds 2, the other 3 are dropped and
        // every call returns immediately (offer is a sync fn, it cannot wait).
        let (rec, _rx, stats) = Recorder::channel(2);
        let accepted = (0..5).filter(|n| rec.offer(trade(*n))).count();
        assert_eq!(accepted, 2);
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 3);
    }

    struct SlowSink;

    #[async_trait]
    impl RowSink for SlowSink {
        async fn write(&self, _t: &[TradeRow], _b: &[BookRow]) -> Result<(), String> {
            tokio::time::sleep(Duration::from_hours(1)).await;
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn producers_never_wait_on_a_stuck_writer() {
        let (rec, rx, stats) = Recorder::channel(4);
        let cfg = WriterConfig { flush_interval: Duration::from_millis(10), flush_max_rows: 1 };
        tokio::spawn(run_writer(rx, SlowSink, cfg, Arc::clone(&stats)));
        let mut accepted = 0;
        for n in 0..50 {
            if rec.offer(trade(n)) {
                accepted += 1;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        // The writer holds one stuck batch (<= 5 s timeout), the queue holds 4.
        assert!(accepted < 50, "queue never filled");
        assert!(stats.dropped.load(Ordering::Relaxed) >= 40);
    }

    struct FailingSink;

    #[async_trait]
    impl RowSink for FailingSink {
        async fn write(&self, _t: &[TradeRow], _b: &[BookRow]) -> Result<(), String> {
            Err("db down".to_string())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_write_drops_the_batch_and_counts_it() {
        let (rec, rx, stats) = Recorder::channel(16);
        let cfg = WriterConfig { flush_interval: Duration::from_millis(10), flush_max_rows: 2 };
        tokio::spawn(run_writer(rx, FailingSink, cfg, Arc::clone(&stats)));
        rec.offer(trade(1));
        rec.offer(trade(2));
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 2);
        assert_eq!(stats.write_errors.load(Ordering::Relaxed), 1);
        assert_eq!(stats.trades_written.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn snapshot_sorts_best_first_and_cuts_to_depth() {
        // 25 levels per side delivered in scrambled order.
        let bids: Vec<Level> = [3, 17, 1, 25, 9, 20, 2, 14, 7, 22, 5, 11, 24, 4, 18, 8, 13, 21, 6, 16, 10, 23, 12, 19, 15]
            .iter()
            .map(|i| level(Decimal::from(1000 - i), Decimal::from(*i)))
            .collect();
        let asks: Vec<Level> = bids.iter().rev().map(|l| level(Decimal::from(2000) - l.price, l.size)).collect();
        let book = Orderbook { venue: Venue::Coinbase, bids, asks, timestamp: Utc::now(), sequence: 7 };

        let row = snapshot(&book, 20, Utc::now());
        assert_eq!(row.venue, Venue::Coinbase);
        assert_eq!((row.bid_px.len(), row.bid_sz.len(), row.ask_px.len(), row.ask_sz.len()), (20, 20, 20, 20));
        assert_eq!(row.bid_px[0], dec!(999));
        assert_eq!(row.bid_px[19], dec!(980));
        assert!(row.bid_px.windows(2).all(|w| w[0] > w[1]), "bids must descend");
        assert!(row.ask_px.windows(2).all(|w| w[0] < w[1]), "asks must ascend");
        assert_eq!(row.ask_px[0], dec!(1001));
        // Sizes stay aligned with their prices (size i was priced 1000 - i).
        assert_eq!(row.bid_sz[0], dec!(1));
        assert_eq!(row.bid_sz[19], dec!(20));
    }

    #[test]
    fn snapshot_of_a_thin_book_keeps_what_exists() {
        let book = Orderbook {
            venue: Venue::Kraken,
            bids: vec![level(dec!(10), dec!(1))],
            asks: vec![],
            timestamp: Utc::now(),
            sequence: 1,
        };
        let row = snapshot(&book, 20, Utc::now());
        assert_eq!(row.bid_px.len(), 1);
        assert!(row.ask_px.is_empty() && row.ask_sz.is_empty());
    }

    #[test]
    fn sampler_emits_the_latest_book_once_per_change() {
        let mk = |venue, p: Decimal| Orderbook {
            venue,
            bids: vec![level(p, dec!(1))],
            asks: vec![level(p + dec!(1), dec!(1))],
            timestamp: Utc::now(),
            sequence: 0,
        };
        let mut s = BookSampler::new(20);
        s.update(mk(Venue::Kraken, dec!(10)));
        s.update(mk(Venue::Binance, dec!(50)));
        s.update(mk(Venue::Binance, dec!(51)));
        let rows = s.drain(Utc::now());
        // One row per venue, Venue::ALL order, newest Binance book wins.
        assert_eq!(rows.iter().map(|r| r.venue).collect::<Vec<_>>(), vec![Venue::Binance, Venue::Kraken]);
        assert_eq!(rows[0].bid_px, vec![dec!(51)]);
        // Nothing changed -> nothing emitted.
        assert!(s.drain(Utc::now()).is_empty());
        s.update(mk(Venue::Kraken, dec!(11)));
        assert_eq!(s.drain(Utc::now()).len(), 1);
    }
}
