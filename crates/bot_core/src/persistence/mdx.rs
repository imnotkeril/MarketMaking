//! MM-V01 public market-data recorder for a venue outside the three of
//! `md_book` / `md_trades`: MEXC spot (maker fee 0), into `mdx_book` /
//! `mdx_trades` (migration 030, same columns as migration 015).
//!
//! PUBLIC WEBSOCKET ONLY: the one socket subscribes to two public channels
//! per symbol (`spot@public.limit.depth.v3.api.pb`, `spot@public.aggre.deals.v3.api.pb`);
//! there is no key, signature, account or order code here. MEXC serves
//! protobuf only, so [`parse_binary`] reads the three messages it needs
//! straight from the wire format (field numbers of
//! <https://github.com/mexcdevelop/websocket-proto>).
//!
//! Books are partial snapshots (top N per side, pushed by the venue about
//! twice a second on BTCUSDT): the sampler keeps the latest per symbol and
//! writes it every interval, only if it changed. Trades are kept in full.
//! A failed batch is logged and dropped; nothing blocks the socket.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use rust_decimal::Decimal;
use sqlx::{PgPool, QueryBuilder};
use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;
use tokio_tungstenite::tungstenite::Message;
use tracing::{error, info, warn};

/// Same file the sqlx migrator embeds (idempotent, see its header).
const SCHEMA: &str = include_str!("../../../../migrations/20260101000030_mdx.up.sql");
/// Public market-data endpoint; one connection lives at most 24 h.
pub const WS_URL: &str = "wss://wbs-api.mexc.com/ws";
/// Venue name stored in the `venue` column.
pub const VENUE: &str = "mexc";
const PING_EVERY: Duration = Duration::from_secs(20);
/// MEXC drops a silent subscription after one minute.
const STALL: Duration = Duration::from_secs(45);
/// Planned reconnect before the 24 h cut.
const ROTATE: Duration = Duration::from_hours(23);
const FLUSH_EVERY: Duration = Duration::from_secs(1);
const CHUNK: usize = 1000;
const QUEUE: usize = 100_000;
const REPORT_EVERY: Duration = Duration::from_mins(1);

/// Applies the `mdx_*` schema (idempotent).
///
/// # Errors
/// On any SQL error.
pub async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(SCHEMA).execute(pool).await.map(|_| ())
}

/// `BTCUSDT` -> `BTC/USDT` (the spelling of `md_book`); other names stay as they are.
#[must_use]
pub fn pretty_symbol(native: &str) -> String {
    for quote in ["USDT", "USDC", "BTC", "ETH"] {
        if let Some(base) = native.strip_suffix(quote).filter(|b| !b.is_empty()) {
            return format!("{base}/{quote}");
        }
    }
    native.to_owned()
}

/// One recorded trade (table `mdx_trades`).
#[derive(Debug, Clone, PartialEq)]
pub struct TradeRow {
    pub ts: DateTime<Utc>,
    pub recv_ts: DateTime<Utc>,
    pub symbol: String,
    pub price: Decimal,
    pub size: Decimal,
    /// Aggressor side: `BUY` | `SELL`.
    pub side: &'static str,
    pub trade_id: String,
}

/// One recorded book snapshot (table `mdx_book`): best level first.
#[derive(Debug, Clone, PartialEq)]
pub struct BookRow {
    pub ts: DateTime<Utc>,
    pub recv_ts: DateTime<Utc>,
    pub symbol: String,
    pub bid_px: Vec<Decimal>,
    pub bid_sz: Vec<Decimal>,
    pub ask_px: Vec<Decimal>,
    pub ask_sz: Vec<Decimal>,
}

/// One decoded trade of a deals message.
#[derive(Debug, Clone, PartialEq)]
pub struct Deal {
    pub price: Decimal,
    pub size: Decimal,
    /// `tradeType`: 1 = buy (taker bought), 2 = sell.
    pub side: &'static str,
    pub time_ms: i64,
    pub trade_id: String,
}

/// A decoded public message.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    /// Partial book: `(price, size)`, bids best (highest) first, asks best (lowest) first.
    Depth { symbol: String, send_ms: i64, bids: Vec<(Decimal, Decimal)>, asks: Vec<(Decimal, Decimal)> },
    Deals { symbol: String, send_ms: i64, deals: Vec<Deal> },
    /// Subscription answer / pong / a channel we did not ask for.
    Other,
}

// ---------------------------------------------------------------- protobuf

/// Wire value of one field.
enum Wire<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

struct Reader<'a> {
    buf: &'a [u8],
}

impl<'a> Reader<'a> {
    fn varint(&mut self) -> Result<u64, String> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = self.buf.split_first().ok_or("truncated varint")?;
            self.buf = rest;
            value |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err("varint too long".into())
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if n > self.buf.len() {
            return Err("truncated field".into());
        }
        let (head, rest) = self.buf.split_at(n);
        self.buf = rest;
        Ok(head)
    }

    /// Next `(field number, value)`; `None` at the end.
    fn field(&mut self) -> Result<Option<(u64, Wire<'a>)>, String> {
        if self.buf.is_empty() {
            return Ok(None);
        }
        let tag = self.varint()?;
        let value = match tag & 7 {
            0 => Wire::Varint(self.varint()?),
            1 => {
                self.take(8)?;
                Wire::Fixed
            }
            2 => {
                let len = usize::try_from(self.varint()?).map_err(|_| "field too long")?;
                Wire::Bytes(self.take(len)?)
            }
            5 => {
                self.take(4)?;
                Wire::Fixed
            }
            other => return Err(format!("unsupported wire type {other}")),
        };
        Ok(Some((tag >> 3, value)))
    }
}

fn utf8(b: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(b).map_err(|_| "invalid utf-8".to_owned())
}

fn dec(b: &[u8]) -> Result<Decimal, String> {
    let s = utf8(b)?;
    s.parse().map_err(|_| format!("bad number {s:?}"))
}

fn signed(v: u64) -> i64 {
    i64::from_ne_bytes(v.to_ne_bytes())
}

fn level(b: &[u8]) -> Result<(Decimal, Decimal), String> {
    let (mut price, mut size) = (None, None);
    let mut r = Reader { buf: b };
    while let Some((n, v)) = r.field()? {
        match (n, v) {
            (1, Wire::Bytes(x)) => price = Some(dec(x)?),
            (2, Wire::Bytes(x)) => size = Some(dec(x)?),
            _ => {}
        }
    }
    Ok((price.ok_or("level without price")?, size.ok_or("level without quantity")?))
}

type Levels = Vec<(Decimal, Decimal)>;

fn depth_body(b: &[u8]) -> Result<(Levels, Levels), String> {
    let (mut asks, mut bids) = (Vec::new(), Vec::new());
    let mut r = Reader { buf: b };
    while let Some((n, v)) = r.field()? {
        match (n, v) {
            (1, Wire::Bytes(x)) => asks.push(level(x)?),
            (2, Wire::Bytes(x)) => bids.push(level(x)?),
            _ => {}
        }
    }
    // The venue sends best first; sort anyway, a row must never depend on it.
    bids.sort_by_key(|l| std::cmp::Reverse(l.0));
    asks.sort_by_key(|l| l.0);
    Ok((bids, asks))
}

fn deal(b: &[u8]) -> Result<Deal, String> {
    let (mut price, mut size, mut kind, mut time, mut id) = (None, None, 0u64, 0i64, String::new());
    let mut r = Reader { buf: b };
    while let Some((n, v)) = r.field()? {
        match (n, v) {
            (1, Wire::Bytes(x)) => price = Some(dec(x)?),
            (2, Wire::Bytes(x)) => size = Some(dec(x)?),
            (3, Wire::Varint(x)) => kind = x,
            (4, Wire::Varint(x)) => time = signed(x),
            (5, Wire::Bytes(x)) => utf8(x)?.clone_into(&mut id),
            _ => {}
        }
    }
    let side = match kind {
        1 => "BUY",
        2 => "SELL",
        other => return Err(format!("unknown tradeType {other}")),
    };
    Ok(Deal { price: price.ok_or("deal without price")?, size: size.ok_or("deal without quantity")?, side, time_ms: time, trade_id: id })
}

/// Field numbers of `PushDataV3ApiWrapper`.
const F_CHANNEL: u64 = 1;
const F_SYMBOL: u64 = 3;
const F_SEND_TIME: u64 = 6;
const F_LIMIT_DEPTHS: u64 = 303;
const F_AGGRE_DEALS: u64 = 314;

/// Decodes one binary frame.
///
/// # Errors
/// A malformed or unexpected message; the caller counts it and goes on.
pub fn parse_binary(b: &[u8]) -> Result<Frame, String> {
    let (mut channel, mut symbol, mut send_ms) = (String::new(), String::new(), 0i64);
    let (mut depth, mut deals) = (None, None);
    let mut r = Reader { buf: b };
    while let Some((n, v)) = r.field()? {
        match (n, v) {
            (F_CHANNEL, Wire::Bytes(x)) => utf8(x)?.clone_into(&mut channel),
            (F_SYMBOL, Wire::Bytes(x)) => utf8(x)?.clone_into(&mut symbol),
            (F_SEND_TIME, Wire::Varint(x)) => send_ms = signed(x),
            (F_LIMIT_DEPTHS, Wire::Bytes(x)) => depth = Some(depth_body(x)?),
            (F_AGGRE_DEALS, Wire::Bytes(x)) => {
                let mut list = Vec::new();
                let mut inner = Reader { buf: x };
                while let Some((n, v)) = inner.field()? {
                    if let (1, Wire::Bytes(d)) = (n, v) {
                        list.push(deal(d)?);
                    }
                }
                deals = Some(list);
            }
            _ => {}
        }
    }
    if symbol.is_empty() {
        // The symbol is also the second-to-last part of the channel name.
        channel.split('@').find(|p| p.ends_with("USDT") || p.ends_with("USDC")).unwrap_or("").clone_into(&mut symbol);
    }
    match (depth, deals) {
        (Some((bids, asks)), None) if !symbol.is_empty() => Ok(Frame::Depth { symbol, send_ms, bids, asks }),
        (None, Some(deals)) if !symbol.is_empty() => Ok(Frame::Deals { symbol, send_ms, deals }),
        (None, None) => Ok(Frame::Other),
        _ => Err("message without symbol or with two bodies".into()),
    }
}

/// Text frames carry the subscription answer (`{"id":0,"code":0,"msg":...}`) and
/// the pong. Returns an error text for a refused subscription.
///
/// # Errors
/// The venue refused a request (`code != 0`).
pub fn parse_text(t: &str) -> Result<Frame, String> {
    let v: serde_json::Value = serde_json::from_str(t).map_err(|e| format!("bad text frame: {e}"))?;
    match v.get("code").and_then(serde_json::Value::as_i64) {
        Some(0) | None => Ok(Frame::Other),
        Some(code) => Err(format!("venue answered code {code}: {}", v.get("msg").and_then(|m| m.as_str()).unwrap_or(""))),
    }
}

// ----------------------------------------------------------------- sampling

fn from_ms(ms: i64, fallback: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap_or(fallback)
}

/// Keeps the latest book per symbol and hands out one row per changed symbol
/// each time it is drained.
#[derive(Debug, Default)]
pub struct BookSampler {
    latest: HashMap<String, (BookRow, bool)>,
}

impl BookSampler {
    /// Remembers `row`; it counts as changed only when its levels differ from the last one.
    pub fn update(&mut self, row: BookRow) {
        let same = |a: &BookRow, b: &BookRow| {
            (&a.bid_px, &a.bid_sz, &a.ask_px, &a.ask_sz) == (&b.bid_px, &b.bid_sz, &b.ask_px, &b.ask_sz)
        };
        match self.latest.get_mut(&row.symbol) {
            Some((old, dirty)) => {
                *dirty |= !same(old, &row);
                *old = row;
            }
            None => {
                self.latest.insert(row.symbol.clone(), (row, true));
            }
        }
    }

    /// Rows of the symbols that changed since the last drain, by symbol.
    pub fn drain(&mut self) -> Vec<BookRow> {
        let mut out: Vec<BookRow> = self
            .latest
            .values_mut()
            .filter_map(|(row, dirty)| std::mem::take(dirty).then(|| row.clone()))
            .collect();
        out.sort_by(|a, b| a.symbol.cmp(&b.symbol));
        out
    }
}

/// What a frame turns into.
#[derive(Debug, Default)]
pub struct Rows {
    pub trades: Vec<TradeRow>,
    pub book: Option<BookRow>,
}

/// Rows of a decoded frame received at `recv_ts`; `depth` levels per side are kept.
#[must_use]
pub fn rows(frame: Frame, recv_ts: DateTime<Utc>, depth: usize) -> Rows {
    let mut out = Rows::default();
    match frame {
        Frame::Depth { symbol, send_ms, mut bids, mut asks } => {
            bids.truncate(depth);
            asks.truncate(depth);
            out.book = Some(BookRow {
                ts: from_ms(send_ms, recv_ts),
                recv_ts,
                symbol: pretty_symbol(&symbol),
                bid_px: bids.iter().map(|l| l.0).collect(),
                bid_sz: bids.iter().map(|l| l.1).collect(),
                ask_px: asks.iter().map(|l| l.0).collect(),
                ask_sz: asks.iter().map(|l| l.1).collect(),
            });
        }
        Frame::Deals { symbol, send_ms, deals } => {
            let symbol = pretty_symbol(&symbol);
            out.trades = deals
                .into_iter()
                .map(|d| TradeRow {
                    ts: from_ms(if d.time_ms > 0 { d.time_ms } else { send_ms }, recv_ts),
                    recv_ts,
                    symbol: symbol.clone(),
                    price: d.price,
                    size: d.size,
                    side: d.side,
                    trade_id: d.trade_id,
                })
                .collect();
        }
        Frame::Other => {}
    }
    out
}

// ------------------------------------------------------------------ storage

/// Writes one batch in one transaction.
///
/// # Errors
/// A message describing the storage failure.
pub async fn write(pool: &PgPool, trades: &[TradeRow], books: &[BookRow]) -> Result<(), String> {
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    for chunk in trades.chunks(CHUNK) {
        let mut qb = QueryBuilder::new("INSERT INTO mdx_trades (ts, recv_ts, symbol, venue, price, size, side, trade_id) ");
        qb.push_values(chunk, |mut b, t| {
            b.push_bind(t.ts)
                .push_bind(t.recv_ts)
                .push_bind(t.symbol.as_str())
                .push_bind(VENUE)
                .push_bind(t.price)
                .push_bind(t.size)
                .push_bind(t.side)
                .push_bind(t.trade_id.as_str());
        });
        qb.build().execute(&mut *tx).await.map_err(|e| e.to_string())?;
    }
    for chunk in books.chunks(CHUNK) {
        let mut qb = QueryBuilder::new("INSERT INTO mdx_book (ts, recv_ts, symbol, venue, bid_px, bid_sz, ask_px, ask_sz) ");
        qb.push_values(chunk, |mut b, r| {
            b.push_bind(r.ts)
                .push_bind(r.recv_ts)
                .push_bind(r.symbol.as_str())
                .push_bind(VENUE)
                .push_bind(&r.bid_px)
                .push_bind(&r.bid_sz)
                .push_bind(&r.ask_px)
                .push_bind(&r.ask_sz);
        });
        qb.build().execute(&mut *tx).await.map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())
}

/// Counters, logged once a minute.
#[derive(Debug, Default, Clone, Copy)]
struct Stats {
    trades: u64,
    books: u64,
    bad: u64,
    dropped: u64,
    reconnects: u64,
}

/// Symbols recorded when neither `MDX_SYMBOLS` nor `MDX_SYMBOLS_FILE` names any.
pub const DEFAULT_SYMBOLS: &str = "BTCUSDT,ETHUSDT";

/// Native symbols from a list: entries separated by commas, blanks or new
/// lines, `#` starts a comment to the end of its line. Spellings `BTCUSDT`,
/// `btcusdt`, `BTC/USDT`, `BTC_USDT` and `BTC-USDT` all give `BTCUSDT`. The
/// order is kept and repeats are dropped.
#[must_use]
pub fn parse_symbols(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default();
        for entry in line.split(|c: char| c == ',' || c.is_whitespace()).filter(|e| !e.is_empty()) {
            let native: String = entry.chars().filter(|c| !matches!(c, '/' | '_' | '-')).collect::<String>().to_ascii_uppercase();
            if !out.contains(&native) {
                out.push(native);
            }
        }
    }
    out
}

/// Settings of [`run`].
#[derive(Debug, Clone)]
pub struct Config {
    /// Native uppercase symbols, e.g. `BTCUSDT`.
    pub symbols: Vec<String>,
    /// Levels per side in the channel: 5, 10 or 20.
    pub depth: usize,
    pub snapshot_every: Duration,
}

impl Config {
    /// Reads and validates the settings through `var` (an environment
    /// lookup) and `read` (a file reader). Symbols: `MDX_SYMBOLS` when it is
    /// set and not blank, otherwise the file named by `MDX_SYMBOLS_FILE` (one
    /// list for the repo and the container, e.g. `config/mdx_symbols.txt`),
    /// otherwise [`DEFAULT_SYMBOLS`]. `MDX_DEPTH` (default 20) and
    /// `MDX_SNAPSHOT_MS` (default 250) as before.
    ///
    /// # Errors
    /// An unreadable symbols file, a number that does not parse, or a
    /// setting [`Config::validate`] refuses.
    pub fn from_env(var: impl Fn(&str) -> Option<String>, read: impl Fn(&str) -> std::io::Result<String>) -> Result<Self, String> {
        let set = |k: &str| var(k).filter(|v| !v.trim().is_empty());
        let symbols = match (set("MDX_SYMBOLS"), set("MDX_SYMBOLS_FILE")) {
            (Some(list), _) => parse_symbols(&list),
            (None, Some(path)) => parse_symbols(&read(path.trim()).map_err(|e| format!("MDX_SYMBOLS_FILE {path}: {e}"))?),
            (None, None) => parse_symbols(DEFAULT_SYMBOLS),
        };
        let number = |k: &str, default: u64| -> Result<u64, String> {
            set(k).map_or(Ok(default), |v| v.trim().parse().map_err(|_| format!("{k} must be a number, got {v:?}")))
        };
        let cfg = Self {
            symbols,
            depth: usize::try_from(number("MDX_DEPTH", 20)?).map_err(|e| e.to_string())?,
            snapshot_every: Duration::from_millis(number("MDX_SNAPSHOT_MS", 250)?),
        };
        cfg.validate()?;
        Ok(cfg)
    }

    /// The channels of the one subscription message (2 per symbol, the limit is 30).
    #[must_use]
    pub fn channels(&self) -> Vec<String> {
        self.symbols
            .iter()
            .flat_map(|s| {
                [format!("spot@public.limit.depth.v3.api.pb@{s}@{}", self.depth), format!("spot@public.aggre.deals.v3.api.pb@100ms@{s}")]
            })
            .collect()
    }

    /// # Errors
    /// An empty or oversized symbol list, a bad depth or interval.
    pub fn validate(&self) -> Result<(), String> {
        if self.symbols.is_empty() || self.channels().len() > 30 {
            return Err("1 to 15 symbols".into());
        }
        if let Some(s) = self.symbols.iter().find(|s| s.is_empty() || !s.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())) {
            return Err(format!("symbol {s:?} must be upper case, e.g. BTCUSDT"));
        }
        if let Some((i, s)) = self.symbols.iter().enumerate().find(|(i, s)| self.symbols[..*i].contains(s)) {
            return Err(format!("symbol {s} listed twice (entry {})", i + 1));
        }
        if ![5, 10, 20].contains(&self.depth) {
            return Err("depth must be 5, 10 or 20".into());
        }
        if self.snapshot_every < Duration::from_millis(50) {
            return Err("snapshot interval must be >= 50 ms".into());
        }
        Ok(())
    }
}

/// Records until `stop` resolves: socket loop with reconnects, sampler, batched writer.
pub async fn run(cfg: Config, pool: PgPool, stop: impl std::future::Future<Output = ()>) {
    let (tx, rx) = mpsc::channel::<Rows>(QUEUE);
    let writer = tokio::spawn(write_loop(rx, pool.clone()));
    tokio::pin!(stop);
    let mut backoff = Duration::from_secs(1);
    let mut stats = Stats::default();
    loop {
        let started = tokio::time::Instant::now();
        let session = session(&cfg, &tx, &mut stats);
        tokio::select! {
            () = &mut stop => break,
            res = session => {
                let lived = started.elapsed();
                backoff = if lived > Duration::from_mins(1) { Duration::from_secs(1) } else { (backoff * 2).min(Duration::from_mins(1)) };
                stats.reconnects += 1;
                match res {
                    Ok(()) => info!("planned reconnect"),
                    Err(e) => warn!(error = %e, lived_s = lived.as_secs(), retry_s = backoff.as_secs(), "mexc socket lost"),
                }
            }
        }
        tokio::select! {
            () = &mut stop => break,
            () = tokio::time::sleep(backoff) => {}
        }
    }
    drop(tx);
    let _ = writer.await;
    info!("mexc recorder stopped");
}

async fn session(cfg: &Config, out: &mpsc::Sender<Rows>, stats: &mut Stats) -> Result<(), String> {
    let (mut ws, _) = tokio_tungstenite::connect_async(WS_URL).await.map_err(|e| e.to_string())?;
    let sub = serde_json::json!({ "method": "SUBSCRIPTION", "params": cfg.channels() });
    ws.send(Message::text(sub.to_string())).await.map_err(|e| e.to_string())?;
    info!(channels = cfg.channels().len(), "mexc socket subscribed");
    let opened = tokio::time::Instant::now();
    let mut sampler = BookSampler::default();
    let mut sample = tokio::time::interval(cfg.snapshot_every);
    let mut ping = tokio::time::interval(PING_EVERY);
    let mut report = tokio::time::interval(REPORT_EVERY);
    for t in [&mut sample, &mut ping, &mut report] {
        t.set_missed_tick_behavior(MissedTickBehavior::Delay);
    }
    loop {
        tokio::select! {
            msg = tokio::time::timeout(STALL, ws.next()) => {
                let msg = msg.map_err(|_| "no data for 45 s".to_owned())?.ok_or("socket closed")?.map_err(|e| e.to_string())?;
                let recv = Utc::now();
                let frame = match msg {
                    Message::Binary(b) => parse_binary(&b),
                    Message::Text(t) => parse_text(t.as_str()),
                    Message::Close(c) => return Err(format!("closed by the venue: {c:?}")),
                    _ => Ok(Frame::Other),
                };
                match frame {
                    Ok(f) => {
                        let r = rows(f, recv, cfg.depth);
                        if let Some(b) = r.book {
                            sampler.update(b);
                        }
                        if !r.trades.is_empty() {
                            stats.trades += r.trades.len() as u64;
                            if out.try_send(Rows { trades: r.trades, book: None }).is_err() {
                                stats.dropped += 1;
                            }
                        }
                    }
                    Err(e) => {
                        stats.bad += 1;
                        warn!(error = %e, "bad mexc message skipped");
                    }
                }
            }
            _ = sample.tick() => {
                for b in sampler.drain() {
                    stats.books += 1;
                    if out.try_send(Rows { trades: Vec::new(), book: Some(b) }).is_err() {
                        stats.dropped += 1;
                    }
                }
            }
            _ = ping.tick() => {
                ws.send(Message::text(r#"{"method":"PING"}"#)).await.map_err(|e| e.to_string())?;
                if opened.elapsed() > ROTATE {
                    return Ok(());
                }
            }
            _ = report.tick() => {
                info!(trades = stats.trades, books = stats.books, bad = stats.bad, dropped = stats.dropped, reconnects = stats.reconnects, "mexc recorder counters");
            }
        }
    }
}

async fn write_loop(mut rx: mpsc::Receiver<Rows>, pool: PgPool) {
    let (mut trades, mut books) = (Vec::new(), Vec::new());
    let mut tick = tokio::time::interval(FLUSH_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            r = rx.recv() => if let Some(r) = r {
                trades.extend(r.trades);
                books.extend(r.book);
                if trades.len() + books.len() >= CHUNK {
                    flush(&pool, &mut trades, &mut books).await;
                }
            } else {
                flush(&pool, &mut trades, &mut books).await;
                return;
            },
            _ = tick.tick() => flush(&pool, &mut trades, &mut books).await,
        }
    }
}

async fn flush(pool: &PgPool, trades: &mut Vec<TradeRow>, books: &mut Vec<BookRow>) {
    if trades.is_empty() && books.is_empty() {
        return;
    }
    match tokio::time::timeout(Duration::from_secs(5), write(pool, trades, books)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => error!(error = %e, rows = trades.len() + books.len(), "mdx batch not recorded"),
        Err(_) => error!(rows = trades.len() + books.len(), "mdx batch write timed out; not recorded"),
    }
    trades.clear();
    books.clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn fixture(hex: &str) -> Vec<u8> {
        let hex = hex.trim();
        (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
    }

    const DEALS: &str = include_str!("mdx_fixtures/mexc_deals.hex");
    const DEPTH: &str = include_str!("mdx_fixtures/mexc_depth20.hex");

    #[test]
    fn should_decode_a_recorded_deals_frame() {
        let Frame::Deals { symbol, send_ms, deals } = parse_binary(&fixture(DEALS)).unwrap() else { panic!("not deals") };
        assert_eq!(symbol, "BTCUSDT");
        assert_eq!(send_ms, 1_797_811_188_700);
        assert_eq!(deals.len(), 5);
        assert_eq!((deals[0].price, deals[0].size, deals[0].side), (dec!(46438.57), dec!(0.04092057), "BUY"));
        assert_eq!((deals[1].price, deals[1].side), (dec!(46438.56), "SELL"));
        assert_eq!(deals[0].trade_id, "763484764865810432X0_763484764865810433X0");
        assert!(deals.iter().all(|d| d.time_ms > 1_700_000_000_000));
    }

    #[test]
    fn should_decode_a_recorded_20_level_book() {
        let Frame::Depth { symbol, send_ms, bids, asks } = parse_binary(&fixture(DEPTH)).unwrap() else { panic!("not depth") };
        assert_eq!(symbol, "BTCUSDT");
        assert!(send_ms > 1_700_000_000_000);
        assert_eq!((bids.len(), asks.len()), (20, 20));
        assert!(bids.windows(2).all(|w| w[0].0 > w[1].0), "bids descending");
        assert!(asks.windows(2).all(|w| w[0].0 < w[1].0), "asks ascending");
        assert!(bids[0].0 < asks[0].0, "not crossed");
        assert!(bids.iter().chain(&asks).all(|l| l.1 > Decimal::ZERO));
    }

    #[test]
    fn should_turn_frames_into_rows_in_the_md_book_spelling() {
        let recv = DateTime::from_timestamp_millis(1_800_000_000_000).unwrap();
        let book = rows(parse_binary(&fixture(DEPTH)).unwrap(), recv, 5).book.unwrap();
        assert_eq!((book.symbol.as_str(), book.bid_px.len(), book.ask_sz.len(), book.recv_ts), ("BTC/USDT", 5, 5, recv));
        assert!(book.bid_px[0] < book.ask_px[0]);
        let trades = rows(parse_binary(&fixture(DEALS)).unwrap(), recv, 20).trades;
        assert_eq!(trades.len(), 5);
        assert_eq!((trades[0].symbol.as_str(), trades[0].side), ("BTC/USDT", "BUY"));
        assert_eq!(trades[0].ts.timestamp_millis(), 1_797_811_188_669, "deal time, not receive time");
    }

    #[test]
    fn should_reject_truncated_and_unknown_messages() {
        let whole = fixture(DEALS);
        assert!(parse_binary(&whole[..whole.len() - 7]).is_err());
        assert!(parse_binary(&[0x0a]).is_err());
        assert_eq!(parse_binary(&[]).unwrap(), Frame::Other);
        // field 1 only: a channel name without body is ignored
        assert_eq!(parse_binary(&[0x0a, 0x01, b'x']).unwrap(), Frame::Other);
    }

    #[test]
    fn should_read_text_frames() {
        assert_eq!(parse_text(r#"{"id":0,"code":0,"msg":"spot@public.x"}"#), Ok(Frame::Other));
        assert_eq!(parse_text(r#"{"id":0,"code":0,"msg":"PONG"}"#), Ok(Frame::Other));
        assert!(parse_text(r#"{"id":0,"code":0,"msg":"Not Subscribed successfully! [x]"}"#).is_ok());
        assert!(parse_text(r#"{"code":100,"msg":"Invalid"}"#).unwrap_err().contains("100"));
        assert!(parse_text("nope").is_err());
    }

    #[test]
    fn should_spell_symbols_like_md_book() {
        assert_eq!(pretty_symbol("BTCUSDT"), "BTC/USDT");
        assert_eq!(pretty_symbol("ETHUSDC"), "ETH/USDC");
        assert_eq!(pretty_symbol("USDT"), "USDT");
    }

    fn book(symbol: &str, bid: Decimal) -> BookRow {
        let t = DateTime::from_timestamp_millis(1_800_000_000_000).unwrap();
        BookRow {
            ts: t,
            recv_ts: t,
            symbol: symbol.into(),
            bid_px: vec![bid],
            bid_sz: vec![dec!(1)],
            ask_px: vec![bid + dec!(1)],
            ask_sz: vec![dec!(1)],
        }
    }

    #[test]
    fn should_sample_only_changed_books_latest_wins() {
        let mut s = BookSampler::default();
        s.update(book("B", dec!(10)));
        s.update(book("A", dec!(5)));
        s.update(book("A", dec!(6)));
        let out = s.drain();
        assert_eq!(out.iter().map(|r| (r.symbol.as_str(), r.bid_px[0])).collect::<Vec<_>>(), [("A", dec!(6)), ("B", dec!(10))]);
        assert!(s.drain().is_empty(), "nothing changed");
        s.update(book("A", dec!(6)));
        assert!(s.drain().is_empty(), "same levels again");
        s.update(book("A", dec!(7)));
        assert_eq!(s.drain().len(), 1);
    }

    #[test]
    fn should_build_the_subscription_and_validate_the_config() {
        let cfg = Config { symbols: vec!["BTCUSDT".into(), "ETHUSDT".into()], depth: 20, snapshot_every: Duration::from_millis(250) };
        assert!(cfg.validate().is_ok());
        assert_eq!(
            cfg.channels(),
            [
                "spot@public.limit.depth.v3.api.pb@BTCUSDT@20",
                "spot@public.aggre.deals.v3.api.pb@100ms@BTCUSDT",
                "spot@public.limit.depth.v3.api.pb@ETHUSDT@20",
                "spot@public.aggre.deals.v3.api.pb@100ms@ETHUSDT",
            ]
        );
        for bad in [
            Config { symbols: vec![], ..cfg.clone() },
            Config { symbols: vec!["btcusdt".into()], ..cfg.clone() },
            Config { depth: 7, ..cfg.clone() },
            Config { snapshot_every: Duration::from_millis(1), ..cfg.clone() },
            Config { symbols: (0..16).map(|i| format!("A{i}USDT")).collect(), ..cfg.clone() },
            Config { symbols: vec!["BTCUSDT".into(), "BTCUSDT".into()], ..cfg.clone() },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }

    /// The env of [`Config::from_env`] from `pairs`, and a reader that knows
    /// one file, `list.txt`.
    fn env_cfg(pairs: &[(&str, &str)], file: &str) -> Result<Config, String> {
        let vars: HashMap<String, String> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        Config::from_env(
            |k| vars.get(k).cloned(),
            |p| if p == "list.txt" { Ok(file.to_owned()) } else { Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no such file")) },
        )
    }

    #[test]
    fn should_read_symbols_in_any_spelling_with_comments_and_repeats() {
        let text = "# LT-02 list\nBTCUSDT, eth/usdt\n  kas_usdt   DEP-USDT # a comment, BSVUSDT\n\nBTC/USDT\n";
        assert_eq!(parse_symbols(text), ["BTCUSDT", "ETHUSDT", "KASUSDT", "DEPUSDT"]);
        assert!(parse_symbols(" # only a comment\n\n").is_empty());
    }

    #[test]
    fn should_take_symbols_from_the_env_then_the_file_then_the_default() {
        let file = "DEPUSDT\nKASUSDT\n";
        let inline = env_cfg(&[("MDX_SYMBOLS", "SOLUSDT"), ("MDX_SYMBOLS_FILE", "list.txt")], file).unwrap();
        assert_eq!(inline.symbols, ["SOLUSDT"], "MDX_SYMBOLS wins over the file");
        let from_file = env_cfg(&[("MDX_SYMBOLS", "  "), ("MDX_SYMBOLS_FILE", "list.txt")], file).unwrap();
        assert_eq!(from_file.symbols, ["DEPUSDT", "KASUSDT"], "a blank MDX_SYMBOLS falls through to the file");
        let default = env_cfg(&[("MDX_SYMBOLS_FILE", "")], file).unwrap();
        assert_eq!(default.symbols, ["BTCUSDT", "ETHUSDT"]);
        assert_eq!((default.depth, default.snapshot_every), (20, Duration::from_millis(250)));
        let tuned = env_cfg(&[("MDX_DEPTH", "10"), ("MDX_SNAPSHOT_MS", " 500 ")], file).unwrap();
        assert_eq!((tuned.depth, tuned.snapshot_every), (10, Duration::from_millis(500)));
    }

    #[test]
    fn should_refuse_a_missing_file_a_bad_number_and_an_oversized_list() {
        let err = env_cfg(&[("MDX_SYMBOLS_FILE", "gone.txt")], "").unwrap_err();
        assert!(err.contains("MDX_SYMBOLS_FILE gone.txt"), "{err}");
        assert!(env_cfg(&[("MDX_DEPTH", "twenty")], "").unwrap_err().contains("MDX_DEPTH"));
        assert!(env_cfg(&[("MDX_SNAPSHOT_MS", "-1")], "").is_err());
        assert!(env_cfg(&[("MDX_SYMBOLS_FILE", "list.txt")], "# nothing\n").is_err(), "an empty list");
        let sixteen = (0..16).map(|i| format!("A{i}USDT")).collect::<Vec<_>>().join("\n");
        assert!(env_cfg(&[("MDX_SYMBOLS_FILE", "list.txt")], &sixteen).is_err(), "more than one socket's 30 channels");
    }

    #[test]
    fn should_accept_the_committed_symbol_list() {
        let text = include_str!("../../../../config/mdx_symbols.txt");
        let cfg = env_cfg(&[("MDX_SYMBOLS_FILE", "list.txt")], text).unwrap();
        assert_eq!(cfg.symbols[..2], ["BTCUSDT", "ETHUSDT"], "the majors stay recorded");
        assert!((10..=14).contains(&cfg.symbols.len()), "{:?}", cfg.symbols);
        assert!(cfg.channels().len() <= 30);
        assert!(cfg.symbols.iter().all(|s| pretty_symbol(s).ends_with("/USDT")), "{:?}", cfg.symbols);
    }
}
