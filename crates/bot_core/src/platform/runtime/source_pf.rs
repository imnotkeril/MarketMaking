//! Replay source over the `pf_*` tables (migration 021).
//!
//! Rows become [`MdEvent`]s at the **runtime clock**: receive time + measured
//! venue offset (`pf_clock`), as the live host computes it. Tables without
//! `ts_local` (funding, mark, open interest) use the exchange time.
//!
//! The order is total (time, stream, venue, symbol, then sequence / trade id,
//! see [`order_rows`]), so it depends neither on the query plan nor on the
//! chunk size.
//!
//! Known limits of the recording: books are sampled to 1 s (live: 100 ms), and
//! BBO is written on change only. `pf_gaps` is empty for host downtime, so the
//! replay host finds holes from timestamps itself.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use anyhow::Context;
use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use shared_core::market::{
    Bbo, BookSnapshot, Funding, Instrument, InstrumentId, InstrumentStatus, Liquidation, Mark, MdEvent, MdPayload,
    OpenInterest, Stream, StreamGap, Subscription, TradePrint,
};
use shared_core::types::{Level, Side};
use sqlx::postgres::{PgConnectOptions, PgRow};
use sqlx::{ConnectOptions, FromRow, PgConnection, Row};

/// Two neighbouring offsets further apart than this are a clock jump, not drift.
const JUMP_MS: i64 = 250;

/// How far the runtime clock of a row may be behind its exchange time before
/// chunked loading could emit rows out of order.
const REORDER_MARGIN_SECS: i64 = 10;

/// Exact decimal of a recorded `double precision` value: the shortest text that
/// reads back as the same float is the decimal the recorder was given.
fn dec(x: f64) -> Option<Decimal> {
    x.is_finite().then(|| x.to_string().parse().ok()).flatten()
}

fn side(s: &str) -> Option<Side> {
    match s {
        "buy" => Some(Side::Buy),
        "sell" => Some(Side::Sell),
        _ => None,
    }
}

fn levels(px: &[f64], sz: &[f64]) -> Option<Vec<Level>> {
    if px.len() != sz.len() {
        return None;
    }
    px.iter().zip(sz).map(|(p, s)| Some(Level::new(dec(*p)?, dec(*s)?))).collect()
}

fn event(id: &InstrumentId, ts_exchange: DateTime<Utc>, ts_local: DateTime<Utc>, payload: MdPayload) -> MdEvent {
    MdEvent { instrument: id.clone(), ts_exchange, ts_local, payload }
}

/// Row of `pf_clock`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, FromRow)]
pub struct ClockRow {
    pub ts: DateTime<Utc>,
    pub venue: String,
    pub offset_ms: i64,
}

/// Row of `pf_book`.
#[derive(Debug, Clone, PartialEq, Deserialize, FromRow)]
pub struct BookRow {
    pub ts: DateTime<Utc>,
    pub ts_local: DateTime<Utc>,
    pub seq: Option<i64>,
    pub bid_px: Vec<f64>,
    pub bid_sz: Vec<f64>,
    pub ask_px: Vec<f64>,
    pub ask_sz: Vec<f64>,
}

impl BookRow {
    /// `None` for a row that is not a valid book.
    #[must_use]
    pub fn into_event(self, id: &InstrumentId) -> Option<MdEvent> {
        let book = BookSnapshot {
            bids: levels(&self.bid_px, &self.bid_sz)?,
            asks: levels(&self.ask_px, &self.ask_sz)?,
            sequence: self.seq.and_then(|s| u64::try_from(s).ok()),
        };
        Some(event(id, self.ts, self.ts_local, MdPayload::Book(book)))
    }
}

/// Row of `pf_trades`.
#[derive(Debug, Clone, PartialEq, Deserialize, FromRow)]
pub struct TradeRow {
    pub ts: DateTime<Utc>,
    pub ts_local: DateTime<Utc>,
    pub px: f64,
    pub qty: f64,
    pub side: String,
    pub trade_id: String,
}

impl TradeRow {
    /// `None` for a row that is not a valid print.
    #[must_use]
    pub fn into_event(self, id: &InstrumentId) -> Option<MdEvent> {
        let print = TradePrint { price: dec(self.px)?, qty: dec(self.qty)?, aggressor: side(&self.side)?, trade_id: self.trade_id };
        Some(event(id, self.ts, self.ts_local, MdPayload::Trade(print)))
    }
}

/// Measured `exchange - host` clock offsets per venue.
#[derive(Debug, Clone, Default)]
pub struct Offsets(BTreeMap<String, Vec<(DateTime<Utc>, i64)>>);

impl Offsets {
    #[must_use]
    pub fn new(rows: Vec<ClockRow>) -> Self {
        let mut map: BTreeMap<String, Vec<(DateTime<Utc>, i64)>> = BTreeMap::new();
        for r in rows {
            map.entry(r.venue).or_default().push((r.ts, r.offset_ms));
        }
        for v in map.values_mut() {
            v.sort_unstable();
        }
        Self(map)
    }

    /// `true` when nothing was measured for `venue` (offset 0 is used).
    #[must_use]
    pub fn is_unknown(&self, venue: &str) -> bool {
        !self.0.contains_key(venue)
    }

    /// Runtime clock of a row received at `local`. Between two measurements the
    /// offset is interpolated, so drift never reorders rows. Across a jump of
    /// the host clock the moment of the jump is unknown: the measurement that
    /// lands closer to the exchange time of this row is used.
    #[must_use]
    pub fn runtime_clock(&self, venue: &str, local: DateTime<Utc>, exchange: DateTime<Utc>) -> DateTime<Utc> {
        let Some(points) = self.0.get(venue) else { return local };
        let next = points.partition_point(|(ts, _)| *ts <= local);
        let add = |ms: i64| local + Duration::milliseconds(ms);
        match (next.checked_sub(1).and_then(|i| points.get(i)), points.get(next)) {
            (None, None) => local,
            (Some((_, ms)), None) | (None, Some((_, ms))) => add(*ms),
            (Some((t0, a)), Some((t1, b))) if (a - b).abs() <= JUMP_MS => {
                let (done, span) = ((local - *t0).num_milliseconds(), (*t1 - *t0).num_milliseconds().max(1));
                // Microseconds keep the order of arrival within one millisecond.
                local + Duration::microseconds(a * 1_000 + (b - a) * 1_000 * done / span)
            }
            (Some((_, a)), Some((_, b))) => {
                let miss = |ms: i64| (add(ms) - exchange).abs();
                add(if miss(*a) <= miss(*b) { *a } else { *b })
            }
        }
    }
}

/// An event at its runtime-clock time.
#[derive(Debug, Clone, PartialEq)]
pub struct Timed {
    pub at: DateTime<Utc>,
    pub event: MdEvent,
}

fn by_payload(a: &MdEvent, b: &MdEvent) -> Ordering {
    match (&a.payload, &b.payload) {
        (MdPayload::Book(x), MdPayload::Book(y)) => x.sequence.cmp(&y.sequence),
        // Numeric ids have no leading zeros: shorter = older.
        (MdPayload::Trade(x), MdPayload::Trade(y)) => {
            (x.trade_id.len(), &x.trade_id).cmp(&(y.trade_id.len(), &y.trade_id))
        }
        _ => Ordering::Equal,
    }
}

/// Total order of rows; rows that still compare equal are identical. A gap
/// (no stream) sorts before the data that follows it.
fn compare(a: &Timed, b: &Timed) -> Ordering {
    let text = |t: &Timed| serde_json::to_string(&t.event).unwrap_or_default();
    (a.at, a.event.stream(), &a.event.instrument, a.event.ts_exchange)
        .cmp(&(b.at, b.event.stream(), &b.event.instrument, b.event.ts_exchange))
        .then_with(|| by_payload(&a.event, &b.event))
        .then_with(|| text(a).cmp(&text(b)))
}

/// Stamps rows with the runtime clock and puts them into the total order.
#[must_use]
pub fn order_rows(events: Vec<MdEvent>, clock: &Offsets) -> Vec<Timed> {
    let mut out: Vec<Timed> = events
        .into_iter()
        .map(|event| {
            let at = match event.stream() {
                // Recorded without a receive time.
                Some(Stream::Funding | Stream::Mark | Stream::OpenInterest) => event.ts_exchange,
                _ => clock.runtime_clock(event.instrument.venue.as_str(), event.ts_local, event.ts_exchange),
            };
            Timed { at, event }
        })
        .collect();
    out.sort_by(compare);
    out
}

/// Opens a connection that cannot write.
///
/// # Errors
/// A bad URL or a connection error.
pub async fn connect_read_only(url: &str) -> anyhow::Result<PgConnection> {
    let opts: PgConnectOptions = url.parse().context("database url")?;
    opts.options([("default_transaction_read_only", "on")]).connect().await.context("database connection")
}

/// Catalog metadata of `ids` (`platform_instruments`).
///
/// # Errors
/// A database error, or an instrument that is not in the catalog.
pub async fn load_instruments(conn: &mut PgConnection, ids: &[InstrumentId]) -> anyhow::Result<Vec<Instrument>> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let r = sqlx::query(
            "SELECT base, quote, settle, tick_size, lot_size, min_notional, contract_size, funding_interval_h, listed_at
             FROM platform_instruments WHERE venue = $1 AND symbol = $2 AND kind = $3",
        )
        .bind(id.venue.as_str())
        .bind(&id.symbol)
        .bind(id.kind.as_str())
        .fetch_optional(&mut *conn)
        .await
        .context("platform_instruments")?
        .with_context(|| format!("{id} is not in platform_instruments"))?;
        out.push(Instrument {
            id: id.clone(),
            base: r.try_get("base")?,
            quote: r.try_get("quote")?,
            settle: r.try_get("settle")?,
            tick_size: r.try_get("tick_size")?,
            lot_size: r.try_get("lot_size")?,
            min_notional: r.try_get("min_notional")?,
            contract_size: r.try_get("contract_size")?,
            funding_interval_h: r.try_get::<Option<i32>, _>("funding_interval_h")?.and_then(|h| u32::try_from(h).ok()),
            // It was trading when the rows were recorded, whatever it is today.
            status: InstrumentStatus::Trading,
            listed_at: r.try_get("listed_at")?,
        });
    }
    Ok(out)
}

type Span = (DateTime<Utc>, DateTime<Utc>);

/// Chunked loader of `[from, to)` for the subscribed streams.
#[derive(Debug)]
pub struct PfSource {
    conn: PgConnection,
    subs: Vec<(InstrumentId, Vec<Stream>)>,
    clock: Offsets,
    next: DateTime<Utc>,
    to: DateTime<Utc>,
    chunk: Duration,
    /// Loaded rows that a row of the next chunk could still precede.
    held: Vec<Timed>,
    /// Everything before this was returned already.
    released: DateTime<Utc>,
    late: u64,
    bad: u64,
}

impl PfSource {
    /// Loads the clock offsets; market rows follow with [`Self::next_chunk`].
    ///
    /// # Errors
    /// A database error.
    pub async fn new(
        mut conn: PgConnection,
        subscriptions: &[Subscription],
        (from, to): Span,
        chunk: Duration,
    ) -> anyhow::Result<Self> {
        let mut wanted: BTreeMap<InstrumentId, Vec<Stream>> = BTreeMap::new();
        for s in subscriptions {
            for id in &s.instruments {
                let streams = wanted.entry(id.clone()).or_default();
                streams.extend(&s.streams);
                streams.sort_unstable();
                streams.dedup();
            }
        }
        let venues: Vec<String> = wanted.keys().map(|i| i.venue.to_string()).collect();
        let pad = Duration::minutes(10);
        let rows = sqlx::query_as::<_, ClockRow>(
            "SELECT ts, venue, offset_ms FROM pf_clock WHERE venue = ANY($1) AND ts >= $2 AND ts < $3",
        )
        .bind(venues)
        .bind(from - pad)
        .bind(to + pad)
        .fetch_all(&mut conn)
        .await
        .context("load pf_clock")?;
        Ok(Self {
            conn,
            subs: wanted.into_iter().collect(),
            clock: Offsets::new(rows),
            next: from,
            to,
            chunk: chunk.max(Duration::seconds(1)),
            held: Vec::new(),
            released: DateTime::<Utc>::MIN_UTC,
            late: 0,
            bad: 0,
        })
    }

    /// Venues without a single clock measurement around the window.
    #[must_use]
    pub fn venues_without_clock(&self) -> Vec<String> {
        let mut v: Vec<String> = self.subs.iter().map(|(i, _)| i.venue.to_string()).collect();
        v.dedup();
        v.retain(|venue| self.clock.is_unknown(venue));
        v
    }

    /// Rows that came too late for the total order (runtime clock further behind
    /// the exchange time than the reorder margin). Not 0: do not trust the run.
    #[must_use]
    pub const fn late_rows(&self) -> u64 {
        self.late
    }

    /// Rows skipped because a value is unusable.
    #[must_use]
    pub const fn bad_rows(&self) -> u64 {
        self.bad
    }

    /// Every row before this time has been handed out (LEAD-01: merging with
    /// another source); the end of time once nothing is left.
    #[must_use]
    pub fn frontier(&self) -> DateTime<Utc> {
        if self.next >= self.to && self.held.is_empty() { DateTime::<Utc>::MAX_UTC } else { self.released }
    }

    /// Next rows in total order (may be empty); `None` after the last ones.
    ///
    /// # Errors
    /// A database error.
    pub async fn next_chunk(&mut self) -> anyhow::Result<Option<Vec<Timed>>> {
        if self.next >= self.to {
            let rest = std::mem::take(&mut self.held);
            return Ok((!rest.is_empty()).then_some(rest));
        }
        let span = (self.next, (self.next + self.chunk).min(self.to));
        let mut events = Vec::new();
        for (id, streams) in &self.subs {
            for stream in streams {
                let (rows, bad) = load(&mut self.conn, id, *stream, span).await.with_context(|| format!("load {stream}"))?;
                events.extend(rows);
                self.bad += bad;
            }
            events.extend(load_gaps(&mut self.conn, id, streams, span).await.context("load pf_gaps")?);
        }
        self.next = span.1;
        let rows = order_rows(events, &self.clock);
        self.late += rows.partition_point(|r| r.at < self.released) as u64;
        self.held.extend(rows);
        self.held.sort_by(compare);
        self.released = span.1 - Duration::seconds(REORDER_MARGIN_SECS);
        let later = self.held.split_off(self.held.partition_point(|r| r.at < self.released));
        Ok(Some(std::mem::replace(&mut self.held, later)))
    }
}

/// Columns and table of one stream.
const fn sql(stream: Stream) -> &'static str {
    match stream {
        Stream::Book => {
            "SELECT ts, ts_local, seq, bid_px, bid_sz, ask_px, ask_sz FROM pf_book
             WHERE venue = $1 AND symbol = $2 AND ts >= $3 AND ts < $4"
        }
        Stream::Bbo => {
            "SELECT ts, ts_local, bid, bid_sz, ask, ask_sz FROM pf_bbo
             WHERE venue = $1 AND symbol = $2 AND ts >= $3 AND ts < $4"
        }
        Stream::Trades => {
            "SELECT ts, ts_local, px, qty, side, trade_id FROM pf_trades
             WHERE venue = $1 AND symbol = $2 AND ts >= $3 AND ts < $4"
        }
        Stream::Funding => {
            "SELECT ts, rate, funding_time, predicted FROM pf_funding
             WHERE venue = $1 AND symbol = $2 AND ts >= $3 AND ts < $4"
        }
        Stream::Mark => {
            "SELECT ts, mark, index_px FROM pf_mark
             WHERE venue = $1 AND symbol = $2 AND ts >= $3 AND ts < $4"
        }
        Stream::OpenInterest => {
            "SELECT ts, qty, notional FROM pf_oi
             WHERE venue = $1 AND symbol = $2 AND ts >= $3 AND ts < $4"
        }
        Stream::Liquidations => {
            "SELECT ts, ts_local, side, px, qty FROM pf_liquidations
             WHERE venue = $1 AND symbol = $2 AND ts >= $3 AND ts < $4"
        }
    }
}

/// Events of one stream and the number of unusable rows.
async fn load(conn: &mut PgConnection, id: &InstrumentId, stream: Stream, (from, to): Span) -> anyhow::Result<(Vec<MdEvent>, u64)> {
    let rows = sqlx::query(sql(stream)).bind(id.venue.as_str()).bind(&id.symbol).bind(from).bind(to).fetch_all(conn).await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in &rows {
        out.extend(decode(r, id, stream)?);
    }
    let bad = (rows.len() - out.len()) as u64;
    Ok((out, bad))
}

/// `Ok(None)`: the row has an unusable value.
fn decode(r: &PgRow, id: &InstrumentId, stream: Stream) -> Result<Option<MdEvent>, sqlx::Error> {
    let num = |col: &str| r.try_get::<f64, _>(col).map(dec);
    let opt = |col: &str| r.try_get::<Option<f64>, _>(col).map(|v| v.and_then(dec));
    let ts: DateTime<Utc> = r.try_get("ts")?;
    let payload = match stream {
        Stream::Book => return Ok(BookRow::from_row(r)?.into_event(id)),
        Stream::Trades => return Ok(TradeRow::from_row(r)?.into_event(id)),
        Stream::Bbo => match (num("bid")?, num("bid_sz")?, num("ask")?, num("ask_sz")?) {
            (Some(bid), Some(bid_size), Some(ask), Some(ask_size)) => Some(MdPayload::Bbo(Bbo { bid, bid_size, ask, ask_size })),
            _ => None,
        },
        Stream::Funding => {
            let (funding_time, predicted) = (r.try_get("funding_time")?, r.try_get("predicted")?);
            num("rate")?.map(|rate| MdPayload::Funding(Funding { rate, funding_time, predicted }))
        }
        Stream::Mark => {
            let index = opt("index_px")?;
            num("mark")?.map(|mark| MdPayload::Mark(Mark { mark, index }))
        }
        Stream::OpenInterest => {
            let notional = opt("notional")?;
            num("qty")?.map(|qty| MdPayload::OpenInterest(OpenInterest { qty, notional }))
        }
        Stream::Liquidations => match (side(r.try_get("side")?), num("px")?, num("qty")?) {
            (Some(side), Some(price), Some(qty)) => Some(MdPayload::Liquidation(Liquidation { side, price, qty })),
            _ => None,
        },
    };
    let ts_local = if matches!(stream, Stream::Bbo | Stream::Liquidations) { r.try_get("ts_local")? } else { ts };
    Ok(payload.map(|p| event(id, ts, ts_local, p)))
}

/// Recorded gaps of the subscribed streams; their `ts` is the receive time.
async fn load_gaps(conn: &mut PgConnection, id: &InstrumentId, streams: &[Stream], (from, to): Span) -> anyhow::Result<Vec<MdEvent>> {
    let rows: Vec<(DateTime<Utc>, String, String)> =
        sqlx::query_as("SELECT ts, stream, reason FROM pf_gaps WHERE venue = $1 AND symbol = $2 AND ts >= $3 AND ts < $4")
            .bind(id.venue.as_str())
            .bind(&id.symbol)
            .bind(from)
            .bind(to)
            .fetch_all(conn)
            .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(ts, name, reason)| {
            let stream = *streams.iter().find(|s| s.as_str() == name)?;
            Some(event(id, ts, ts, MdPayload::Gap(StreamGap { stream, reason })))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::runtime::testkit::{btc, t};
    use rust_decimal_macros::dec;

    fn offsets(points: &[(i64, i64)]) -> Offsets {
        Offsets::new(points.iter().map(|(ms, o)| ClockRow { ts: t(*ms), venue: "binance_usdm".into(), offset_ms: *o }).collect())
    }

    fn trade(exchange: i64, local: i64, id: &str) -> MdEvent {
        let print = TradePrint { price: dec!(1), qty: dec!(1), aggressor: Side::Buy, trade_id: id.into() };
        event(&btc(), t(exchange), t(local), MdPayload::Trade(print))
    }

    #[test]
    fn should_restore_recorded_floats_exactly() {
        for (x, want) in [(46833.1, dec!(46833.1)), (0.002, dec!(0.002)), (1e-8, dec!(0.00000001)), (0.0, dec!(0))] {
            assert_eq!(super::dec(x), Some(want));
        }
        assert_eq!(super::dec(f64::NAN), None);
    }

    #[test]
    fn should_interpolate_drift_and_hold_the_edges() {
        let c = offsets(&[(0, 100), (60_000, 160)]);
        let clock = |ms| c.runtime_clock("binance_usdm", t(ms), t(ms));
        assert_eq!(clock(-5_000), t(-4_900));
        assert_eq!(clock(30_000), t(30_130));
        assert_eq!(clock(90_000), t(90_160));
        assert_eq!(c.runtime_clock("gate", t(5), t(5)), t(5));
        assert!(c.is_unknown("gate"));
    }

    #[test]
    fn should_keep_the_order_of_arrival_when_the_host_clock_jumps() {
        // The host is 1.8 s behind and is synced at t = 30 s; the recorder notices at 60 s.
        let c = offsets(&[(0, 1_800), (60_000, 0)]);
        let rows = vec![trade(29_900, 28_200, "1"), trade(30_100, 30_200, "2"), trade(30_150, 30_250, "3")];
        let out = order_rows(rows, &c);
        assert_eq!(out.iter().map(|r| r.at).collect::<Vec<_>>(), [t(30_000), t(30_200), t(30_250)]);
    }

    #[test]
    fn should_order_ties_by_stream_then_numeric_trade_id() {
        let gap = event(&btc(), t(5), t(5), MdPayload::Gap(StreamGap { stream: Stream::Trades, reason: "reconnect".into() }));
        let book = event(&btc(), t(5), t(5), MdPayload::Book(BookSnapshot { bids: vec![], asks: vec![], sequence: None }));
        let want = [gap.clone(), book.clone(), trade(5, 5, "9"), trade(5, 5, "10")];
        let out = order_rows(vec![trade(5, 5, "10"), book, trade(5, 5, "9"), gap], &Offsets::default());
        assert_eq!(out.into_iter().map(|r| r.event).collect::<Vec<_>>(), want);
    }

    #[test]
    fn should_refuse_a_damaged_book_row() {
        let (ts, ts_local) = (t(0), t(0));
        let row = BookRow { ts, ts_local, seq: None, bid_px: vec![1.0, 0.9], bid_sz: vec![1.0], ask_px: vec![], ask_sz: vec![] };
        assert_eq!(row.into_event(&btc()), None);
    }
}
