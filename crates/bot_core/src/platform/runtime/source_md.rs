//! Replay source over `md_book` / `md_trades` / `signals`, the recording of
//! the `bot` (F3-14). Schema `public` is the live tables (30-day retention),
//! `golden` the frozen windows of F3-01.
//!
//! Arrival rules are those of `bin/backtest.rs`, so a replay sees what the
//! `backtest` sees: a book arrives at its `ts`, a print at its `recv_ts` (with
//! the exchange `ts` as its own time), a regime at its `ts`. Rows are selected
//! by `ts`; one arriving after its chunk (Coinbase re-sends old prints on a
//! reconnect) waits for the chunk of its arrival and is dropped if it comes
//! after the window. At equal times: books, then prints, then regimes, each in
//! the order of the query.
//!
//! The host clock ran behind the exchange for a part of the recording, so a
//! print can be received "before" its own `ts` and come with a chunk that starts
//! later. The `backtest` hands it over at once, at the simulated time it has
//! reached; here [`MdRow::at`] is raised to that time, so it never goes back. Only
//! rows next to a chunk boundary are affected: parity needs its chunk
//! ([`BACKTEST_CHUNK_MINS`]).

use std::str::FromStr;

use anyhow::{anyhow, Context};
use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use shared_core::market::{BookSnapshot, InstrumentId, MdEvent, MdPayload, TradePrint};
use shared_core::types::{Level, Regime, Side, Venue};
use sqlx::{PgConnection, Row as _};

use super::source_pf::Timed;
use crate::platform::connectors::legacy_spot::venue_name;

/// Default `--chunk-mins` of the `backtest`.
pub const BACKTEST_CHUNK_MINS: i64 = 30;

/// Where the recording is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schema {
    Public,
    Golden,
}

impl Schema {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Golden => "golden",
        }
    }
}

impl FromStr for Schema {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "public" => Ok(Self::Public),
            "golden" => Ok(Self::Golden),
            other => Err(anyhow!("schema must be public or golden, got {other:?}")),
        }
    }
}

/// Which pair of tables is read: the three core venues of `md_*`, or the
/// extra venues of `mdx_*` (MM-V01, MEXC), same columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tables {
    Core,
    Extra,
}

impl Tables {
    const fn book(self) -> &'static str {
        match self {
            Self::Core => "md_book",
            Self::Extra => "mdx_book",
        }
    }

    const fn trades(self) -> &'static str {
        match self {
            Self::Core => "md_trades",
            Self::Extra => "mdx_trades",
        }
    }
}

impl FromStr for Tables {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "core" => Ok(Self::Core),
            "mdx" => Ok(Self::Extra),
            other => Err(anyhow!("md tables must be core or mdx, got {other:?}")),
        }
    }
}

/// One replayed row.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Market(MdEvent),
    /// The regime the live `bot` published; its spread / size multipliers come
    /// from the consumer's config, as in `backtest`.
    Regime { regime: Regime, confidence: f64 },
}

/// A row and the time it reaches the strategy.
#[derive(Debug, Clone, PartialEq)]
pub struct MdRow {
    pub at: DateTime<Utc>,
    pub item: Item,
}

impl MdRow {
    /// The market event in the form of [`super::replay::HistoryHost::feed`].
    #[must_use]
    pub fn into_timed(self) -> Option<Timed> {
        match self.item {
            Item::Market(event) => Some(Timed { at: self.at, event }),
            Item::Regime { .. } => None,
        }
    }
}

/// Instrument of a recorded venue name, if it was asked for. The three core
/// venues map through [`venue_name`]; any other recorded name (`mexc`) is the
/// venue `<name>_spot`.
fn instrument<'a>(ids: &'a [InstrumentId], recorded: &str) -> Option<&'a InstrumentId> {
    if let Some(venue) = Venue::ALL.into_iter().find(|v| v.as_str().eq_ignore_ascii_case(recorded)) {
        return ids.iter().find(|i| i.venue.as_str() == venue_name(venue));
    }
    let name = format!("{}_spot", recorded.to_ascii_lowercase());
    ids.iter().find(|i| i.venue.as_str() == name)
}

fn side(s: &str) -> Option<Side> {
    match s.to_ascii_uppercase().as_str() {
        "BUY" => Some(Side::Buy),
        "SELL" => Some(Side::Sell),
        _ => None,
    }
}

fn regime(s: &str) -> Option<Regime> {
    match s.to_ascii_uppercase().as_str() {
        "RANGING" => Some(Regime::Ranging),
        "TRENDING" => Some(Regime::Trending),
        "CHAOTIC" => Some(Regime::Chaotic),
        _ => None,
    }
}

fn levels(px: Vec<Decimal>, sz: Vec<Decimal>) -> Vec<Level> {
    px.into_iter().zip(sz).map(|(p, s)| Level::new(p, s)).collect()
}

fn book_row(id: &InstrumentId, ts: DateTime<Utc>, bids: Vec<Level>, asks: Vec<Level>) -> MdRow {
    let payload = MdPayload::Book(BookSnapshot { bids, asks, sequence: None });
    MdRow { at: ts, item: Item::Market(MdEvent { instrument: id.clone(), ts_exchange: ts, ts_local: ts, payload }) }
}

fn trade_row(id: &InstrumentId, ts: DateTime<Utc>, recv_ts: DateTime<Utc>, print: TradePrint) -> MdRow {
    let event = MdEvent { instrument: id.clone(), ts_exchange: ts, ts_local: recv_ts, payload: MdPayload::Trade(print) };
    MdRow { at: recv_ts, item: Item::Market(event) }
}

/// The loaded rows that arrive before `until`, in order of arrival (stable);
/// the rest wait in `carry`.
fn release(carry: &mut Vec<MdRow>, loaded: Vec<MdRow>, until: DateTime<Utc>) -> Vec<MdRow> {
    let mut all: Vec<MdRow> = carry.drain(..).chain(loaded).collect();
    all.sort_by_key(|r| r.at);
    let split = all.partition_point(|r| r.at < until);
    *carry = all.split_off(split);
    all
}

/// Raises every arrival to the time already reached (see the module docs).
fn never_back(rows: &mut [MdRow], reached: &mut DateTime<Utc>) {
    for r in rows {
        *reached = r.at.max(*reached);
        r.at = *reached;
    }
}

/// LEAD-01: the rows of both buffers that arrive before `until`, merged by
/// arrival (stable; at equal times the `md` row first); the rest stays. Each
/// buffer must already be in order of arrival.
#[must_use]
pub fn merge_until(md: &mut Vec<MdRow>, other: &mut Vec<Timed>, until: DateTime<Utc>) -> Vec<MdRow> {
    let a: Vec<MdRow> = md.drain(..md.partition_point(|r| r.at < until)).collect();
    let b: Vec<Timed> = other.drain(..other.partition_point(|r| r.at < until)).collect();
    let mut out = Vec::with_capacity(a.len() + b.len());
    let mut b = b.into_iter().peekable();
    for row in a {
        while let Some(t) = b.next_if(|t| t.at < row.at) {
            out.push(MdRow { at: t.at, item: Item::Market(t.event) });
        }
        out.push(row);
    }
    out.extend(b.map(|t| MdRow { at: t.at, item: Item::Market(t.event) }));
    out
}

/// Chunked loader of `[start, end)` of one trading symbol.
#[derive(Debug)]
pub struct MdSource {
    conn: PgConnection,
    schema: Schema,
    tables: Tables,
    /// The `bot`'s spelling, e.g. `ETH/USDT`.
    symbol: String,
    instruments: Vec<InstrumentId>,
    /// Also load the recorded regime.
    regimes: bool,
    next: DateTime<Utc>,
    end: DateTime<Utc>,
    chunk: Duration,
    carry: Vec<MdRow>,
    /// Latest arrival handed over.
    reached: DateTime<Utc>,
}

impl MdSource {
    /// `instruments`: at most one per venue (`binance_spot` ...); rows of the
    /// other venues are skipped. `start` includes the warmup. Open `conn` with
    /// [`super::source_pf::connect_read_only`].
    #[must_use]
    pub fn new(
        conn: PgConnection,
        schema: Schema,
        symbol: &str,
        instruments: Vec<InstrumentId>,
        regimes: bool,
        (start, end): (DateTime<Utc>, DateTime<Utc>),
        chunk: Duration,
    ) -> Self {
        let chunk = chunk.max(Duration::seconds(1));
        Self {
            conn,
            schema,
            tables: Tables::Core,
            symbol: symbol.to_string(),
            instruments,
            regimes,
            next: start,
            end,
            chunk,
            carry: Vec::new(),
            reached: start,
        }
    }

    /// Reads `mdx_book` / `mdx_trades` instead of `md_*` (schema `public` only).
    #[must_use]
    pub const fn with_tables(mut self, tables: Tables) -> Self {
        self.tables = tables;
        self
    }

    /// Every row arriving before this time has been handed out (LEAD-01:
    /// merging with another source); the end of time after the window.
    #[must_use]
    pub fn frontier(&self) -> DateTime<Utc> {
        if self.next >= self.end { DateTime::<Utc>::MAX_UTC } else { self.next }
    }

    /// Next rows in order of arrival (may be empty); `None` after the window.
    ///
    /// # Errors
    /// A database error.
    pub async fn next_chunk(&mut self) -> anyhow::Result<Option<Vec<MdRow>>> {
        if self.next >= self.end {
            return Ok(None);
        }
        let until = (self.next + self.chunk).min(self.end);
        let loaded = self.load(self.next, until).await?;
        self.next = until;
        let mut rows = release(&mut self.carry, loaded, until);
        never_back(&mut rows, &mut self.reached);
        Ok(Some(rows))
    }

    /// Rows with `ts` in `[from, to)`: books, then prints, then regimes.
    async fn load(&mut self, from: DateTime<Utc>, to: DateTime<Utc>) -> anyhow::Result<Vec<MdRow>> {
        let schema = self.schema.as_str();
        let (book_t, trades_t) = (self.tables.book(), self.tables.trades());
        let books = format!(
            "SELECT ts, venue, bid_px, bid_sz, ask_px, ask_sz FROM {schema}.{book_t}
             WHERE symbol = $1 AND ts >= $2 AND ts < $3 ORDER BY ts, venue"
        );
        let trades = format!(
            "SELECT ts, recv_ts, venue, price, size, side, trade_id FROM {schema}.{trades_t}
             WHERE symbol = $1 AND ts >= $2 AND ts < $3
             ORDER BY recv_ts, ts, venue, length(trade_id), trade_id, price, size, side"
        );
        let mut out = Vec::new();
        for r in sqlx::query(&books).bind(&self.symbol).bind(from).bind(to).fetch_all(&mut self.conn).await.context("md_book")? {
            let Some(id) = instrument(&self.instruments, r.try_get("venue")?) else { continue };
            let bids = levels(r.try_get("bid_px")?, r.try_get("bid_sz")?);
            let asks = levels(r.try_get("ask_px")?, r.try_get("ask_sz")?);
            out.push(book_row(id, r.try_get("ts")?, bids, asks));
        }
        for r in sqlx::query(&trades).bind(&self.symbol).bind(from).bind(to).fetch_all(&mut self.conn).await.context("md_trades")? {
            let (Some(id), Some(aggressor)) = (instrument(&self.instruments, r.try_get("venue")?), side(r.try_get("side")?))
            else {
                continue;
            };
            let print = TradePrint { price: r.try_get("price")?, qty: r.try_get("size")?, aggressor, trade_id: r.try_get("trade_id")? };
            out.push(trade_row(id, r.try_get("ts")?, r.try_get("recv_ts")?, print));
        }
        if self.regimes {
            let sql = format!(
                "SELECT ts, regime, confidence::float8 AS confidence FROM {schema}.signals
                 WHERE symbol = $1 AND ts >= $2 AND ts < $3 AND regime IS NOT NULL
                 ORDER BY ts, regime, confidence"
            );
            for r in sqlx::query(&sql).bind(&self.symbol).bind(from).bind(to).fetch_all(&mut self.conn).await.context("signals")? {
                let Some(regime) = regime(r.try_get("regime")?) else { continue };
                let confidence = r.try_get::<Option<f64>, _>("confidence")?.unwrap_or(1.0);
                out.push(MdRow { at: r.try_get("ts")?, item: Item::Regime { regime, confidence } });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::runtime::source_pf::connect_read_only;
    use crate::platform::runtime::testkit::t;
    use rust_decimal_macros::dec;

    fn ids() -> Vec<InstrumentId> {
        ["binance_spot:ETHUSDT:spot", "coinbase_spot:ETH-USDT:spot", "kraken_spot:ETH/USDT:spot"]
            .into_iter()
            .map(|s| s.parse().unwrap())
            .collect()
    }

    fn print(id: &str) -> TradePrint {
        TradePrint { price: dec!(1), qty: dec!(1), aggressor: Side::Sell, trade_id: id.into() }
    }

    fn times(rows: &[MdRow]) -> Vec<DateTime<Utc>> {
        rows.iter().map(|r| r.at).collect()
    }

    #[test]
    fn should_merge_two_sources_by_arrival_and_keep_what_is_not_due() {
        let book = |ms| book_row(&ids()[0], t(ms), vec![], vec![]);
        let lead: InstrumentId = "binance_usdm:ETHUSDT:perp".parse().unwrap();
        let timed = |ms| Timed { at: t(ms), event: MdEvent { instrument: lead.clone(), ts_exchange: t(ms), ts_local: t(ms), payload: MdPayload::Trade(print("p")) } };
        let mut md = vec![book(10), book(20), book(30), book(50)];
        let mut pf = vec![timed(5), timed(20), timed(25), timed(40), timed(60)];
        let out = merge_until(&mut md, &mut pf, t(45));
        assert_eq!(times(&out), [5, 10, 20, 20, 25, 30, 40].map(t));
        let lead_at = |r: &MdRow| matches!(&r.item, Item::Market(e) if e.instrument == lead);
        assert!(!lead_at(&out[2]) && lead_at(&out[3]), "md row first at equal times");
        assert_eq!((times(&md), pf.iter().map(|r| r.at).collect::<Vec<_>>()), (vec![t(50)], vec![t(60)]));
        assert_eq!(times(&merge_until(&mut md, &mut pf, DateTime::<Utc>::MAX_UTC)), [50, 60].map(t));
        assert!(md.is_empty() && pf.is_empty());
    }

    #[test]
    fn should_map_recorded_venues_to_the_asked_instruments() {
        let ids = ids();
        for (recorded, want) in [("binance", 0), ("COINBASE", 1), ("Kraken", 2)] {
            assert_eq!(instrument(&ids, recorded), Some(&ids[want]));
        }
        assert_eq!(instrument(&ids, "bybit"), None);
        assert_eq!(instrument(&ids[..1], "kraken"), None, "not asked for");
        assert_eq!((side("buy"), side("SELL"), side("?")), (Some(Side::Buy), Some(Side::Sell), None));
    }

    #[test]
    fn should_map_the_extra_venue_and_pick_its_tables() {
        let mexc: Vec<InstrumentId> = vec!["mexc_spot:BTCUSDT:spot".parse().unwrap()];
        assert_eq!(instrument(&mexc, "mexc"), Some(&mexc[0]));
        assert_eq!(instrument(&mexc, "MEXC"), Some(&mexc[0]));
        assert_eq!(instrument(&mexc, "binance"), None);
        assert_eq!(instrument(&ids(), "mexc"), None, "not asked for");
        assert_eq!((Tables::Core.book(), Tables::Core.trades()), ("md_book", "md_trades"));
        assert_eq!((Tables::Extra.book(), Tables::Extra.trades()), ("mdx_book", "mdx_trades"));
        assert_eq!("mdx".parse::<Tables>().unwrap(), Tables::Extra);
        assert!("md_book; drop".parse::<Tables>().is_err());
    }

    #[test]
    fn should_stamp_books_at_ts_and_prints_at_their_arrival() {
        let id = &ids()[0];
        let book = book_row(id, t(10), vec![], vec![]).into_timed().unwrap();
        assert_eq!((book.at, book.event.ts_exchange, book.event.ts_local), (t(10), t(10), t(10)));
        let trade = trade_row(id, t(10), t(250), print("1")).into_timed().unwrap();
        assert_eq!((trade.at, trade.event.ts_exchange, trade.event.ts_local), (t(250), t(10), t(250)));
        let regime = MdRow { at: t(0), item: Item::Regime { regime: Regime::Chaotic, confidence: 1.0 } };
        assert_eq!(regime.into_timed(), None);
    }

    #[test]
    fn should_hold_late_prints_for_the_chunk_of_their_arrival_and_drop_the_rest() {
        let id = &ids()[1];
        let row = |ts, recv, n| trade_row(id, t(ts), t(recv), print(n));
        let mut carry = Vec::new();
        // Chunk [0, 30): one print re-sent at 95, one that arrives after the window.
        let first = release(&mut carry, vec![row(5, 95, "a"), row(10, 10, "b"), row(20, 500, "late")], t(30));
        assert_eq!(times(&first), [t(10)]);
        assert!(release(&mut carry, vec![], t(90)).is_empty());
        let last = release(&mut carry, vec![row(100, 100, "c"), row(91, 91, "d")], t(120));
        assert_eq!(times(&last), [t(91), t(95), t(100)]);
        assert_eq!(carry.len(), 1, "after the window: never emitted");
    }

    #[test]
    fn should_hand_over_a_print_received_before_its_chunk_at_the_time_reached() {
        let id = &ids()[0];
        let mut reached = t(0);
        let mut first = vec![book_row(id, t(28), vec![], vec![])];
        never_back(&mut first, &mut reached);
        // Chunk [30, 60), host 20 behind the exchange.
        let mut next = release(&mut Vec::new(), vec![book_row(id, t(31), vec![], vec![]), trade_row(id, t(30), t(10), print("a"))], t(60));
        never_back(&mut next, &mut reached);
        assert_eq!(times(&next), [t(28), t(31)]);
        let event = next.remove(0).into_timed().unwrap().event;
        assert_eq!((event.ts_exchange, event.ts_local), (t(30), t(10)), "the recorded times stay");
    }

    #[test]
    fn should_keep_the_query_order_at_equal_times() {
        let id = &ids()[0];
        let regime = MdRow { at: t(5), item: Item::Regime { regime: Regime::Ranging, confidence: 1.0 } };
        let loaded = vec![book_row(id, t(5), vec![], vec![]), trade_row(id, t(5), t(5), print("9")), regime];
        let out = release(&mut Vec::new(), loaded.clone(), t(6));
        assert_eq!(out, loaded);
    }

    #[test]
    fn should_accept_only_the_two_schemas() {
        assert_eq!("golden".parse::<Schema>().unwrap(), Schema::Golden);
        assert_eq!("public".parse::<Schema>().unwrap().as_str(), "public");
        assert!("public; drop".parse::<Schema>().is_err());
    }

    /// Counts of a window, to set against the `books N trades M` line of
    /// `backtest` (its `--from` minus warmup). Read-only. Env: `MD_URL`,
    /// `MD_SCHEMA`, `MD_SYMBOL`, `MD_FROM`, `MD_TO` (RFC 3339).
    #[tokio::test]
    #[ignore = "needs the recording"]
    async fn count_window() {
        let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
        let ts = |k: &str| DateTime::parse_from_rfc3339(&env(k)).unwrap().with_timezone(&Utc);
        let symbol = env("MD_SYMBOL");
        let native = [symbol.replace('/', ""), symbol.replace('/', "-"), symbol.clone()];
        let ids = Venue::ALL
            .into_iter()
            .zip(native)
            .map(|(v, s)| format!("{}:{s}:spot", venue_name(v)).parse().unwrap())
            .collect();
        let conn = connect_read_only(&env("MD_URL")).await.unwrap();
        let window = (ts("MD_FROM"), ts("MD_TO"));
        let mut src = MdSource::new(conn, env("MD_SCHEMA").parse().unwrap(), &symbol, ids, true, window, Duration::minutes(BACKTEST_CHUNK_MINS));
        let (mut books, mut trades, mut regimes) = (0u64, 0u64, 0u64);
        let mut last = DateTime::<Utc>::MIN_UTC;
        let (mut raised, mut behind) = (0u64, Duration::zero());
        while let Some(rows) = src.next_chunk().await.unwrap() {
            for r in rows {
                assert!(r.at >= last, "out of order");
                last = r.at;
                match r.item {
                    Item::Market(e) => {
                        raised += u64::from(r.at > e.ts_local);
                        behind = behind.max(e.ts_exchange - e.ts_local);
                        match e.payload {
                            MdPayload::Book(_) => books += 1,
                            _ => trades += 1,
                        }
                    }
                    Item::Regime { .. } => regimes += 1,
                }
            }
        }
        println!("books {books} trades {trades} regimes {regimes} | raised {raised}, host behind by up to {} ms", behind.num_milliseconds());
    }
}
