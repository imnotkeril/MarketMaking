//! Density screener (TERM-05): large resting orders over many symbols in one table.
//!
//! The scan reads partial books (`@depth20@500ms`) and trades (`@aggTrade`) of
//! the symbols with the largest 24 h volume over two sockets. Streams cost no
//! REST weight; only the choice of the symbols does, [`weight::TICKER_24H_ALL`]
//! an hour. A symbol that is open in the terminal has a full book anyway: that
//! one is used instead while it is fresh ([`DensityScan::on_book`] with `deep`).
//!
//! Twenty levels are a few ticks of a major and a good part of a percent of most
//! alts. A wall that leaves this view is not shown: nobody knows whether it still
//! stands. The age counts from the first time the row was seen as a wall.
//!
//! Eaten and pulled are told only of a wall that stood [`GONE_MIN_AGE_MS`] and
//! went while both its book and the trades were coming: what happened unwatched
//! is not guessed.
//!
//! The scan has its own task, away from the engine, which handles fills. What is
//! stale is decided when the table is asked for, so a dead task gives stale rows
//! and never current ones.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::Utc;
use dashboard_api::serializers::{TmScanDto, TmScanRowDto};
use futures_util::StreamExt;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};
use shared_core::math::decimal::to_f64;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};

use super::rest_budget::{self, weight, VenueBudget};
use crate::platform::indicators::density::{median, TOUCH_GAP_MS};
use crate::platform::indicators::Print;

/// Most symbols the config may ask for (measured 2027-01-02: 720 messages and 300 KiB a second).
pub const MAX_SYMBOLS: usize = 100;
/// A book older than this is stale; the longest pause seen in a live partial book of the top 100 was 3 s.
const STALE_MS: i64 = 10_000;
/// A full book is published once a second; this long after the last one the partial book counts again.
const DEEP_KEEP_MS: i64 = 3_000;
/// A wall outside the view keeps its age this long.
const UNSEEN_KEEP_MS: i64 = 60_000;
/// A wall that was eaten or pulled stays in the table this long.
const GONE_MS: i64 = 10_000;
/// A wall that went sooner than this after it was first seen gets no row: the queue at the touch comes and goes
/// within a second, and such rows were 3 of 4 in a live run.
const GONE_MIN_AGE_MS: i64 = 10_000;
/// Trades may come this much later than the book they changed.
const LATE_TRADE_MS: i64 = 1_000;
/// Rows a side that make the median, as on the ladder.
const NEAR: usize = 500;
/// Rows of one answer.
const MAX_ROWS: usize = 300;
/// The symbols are chosen again after this.
const CHOOSE_EVERY: Duration = Duration::from_hours(1);
/// No trade in any symbol for this long: the trade socket is dead.
const NO_TRADES: Duration = Duration::from_secs(30);
const NO_BOOKS: Duration = Duration::from_secs(10);

/// `scan` of `config/terminal.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScanCfg {
    /// Symbols that are scanned, by 24 h volume; 0 = off.
    pub max_symbols: usize,
    /// A wall is at least this many times the median row ...
    pub min_ratio: Decimal,
    /// ... and at least this large in USD.
    pub min_usd: Decimal,
}

impl Default for ScanCfg {
    fn default() -> Self {
        Self { max_symbols: 0, min_ratio: dec!(5), min_usd: dec!(20000) }
    }
}

impl ScanCfg {
    /// # Errors
    /// The first value that is out of range.
    pub fn check(&self) -> Result<(), String> {
        if self.max_symbols > MAX_SYMBOLS {
            return Err(format!("scan.max_symbols must be 0 .. {MAX_SYMBOLS}"));
        }
        if self.min_ratio < dec!(2) || self.min_usd < Decimal::ZERO {
            return Err("scan.min_ratio must be >= 2 and scan.min_usd >= 0".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Stands,
    /// Outside the rows of the last book.
    Unseen,
    /// Shrunk or removed in view, at this time.
    Gone(i64),
}

#[derive(Debug, Clone)]
struct Wall {
    size: Decimal,
    ratio: Decimal,
    since: i64,
    seen: i64,
    touches: u32,
    last_touch: i64,
    /// Traded into it and not yet matched with a smaller size: before the last book, and since.
    hits: (Decimal, Decimal),
    /// How much of it went by trades and without them since it last grew.
    eaten: Decimal,
    pulled: Decimal,
    state: State,
}

impl Wall {
    const fn new(size: Decimal, ratio: Decimal, now: i64) -> Self {
        let zero = Decimal::ZERO;
        Self { size, ratio, since: now, seen: now, touches: 0, last_touch: 0, hits: (zero, zero), eaten: zero, pulled: zero, state: State::Stands }
    }

    /// The row has `size` in a new book. Returns whether what stood there has mostly gone.
    fn resize(&mut self, size: Decimal) -> bool {
        let (old, new) = self.hits;
        let drop = (self.size - size).max(Decimal::ZERO);
        let used = drop.min(old + new);
        // A trade may arrive before the book that shows it, but not by more than one book.
        self.hits = (new - (used - old).max(Decimal::ZERO), Decimal::ZERO);
        if size > self.size {
            (self.eaten, self.pulled) = (Decimal::ZERO, Decimal::ZERO);
        }
        self.eaten += used;
        self.pulled += drop - used;
        let lost = self.eaten + self.pulled;
        lost > Decimal::ZERO && lost >= size
    }

    /// It went from view. Returns whether it stood long enough to be told.
    const fn go(&mut self, now: i64) -> bool {
        self.state = State::Gone(now);
        now - self.since >= GONE_MIN_AGE_MS
    }

    fn on_trade(&mut self, qty: Decimal, now: i64) {
        match self.state {
            State::Stands => {
                self.hits.1 += qty;
                if self.touches == 0 || now - self.last_touch > TOUCH_GAP_MS {
                    self.touches += 1;
                }
                self.last_touch = now;
            }
            State::Gone(at) if now - at <= LATE_TRADE_MS => {
                let late = qty.min(self.pulled);
                self.pulled -= late;
                self.eaten += late;
            }
            _ => {}
        }
    }
}

#[derive(Debug, Default)]
struct Sym {
    /// Time of the last book, 0 = none yet.
    at: i64,
    deep: bool,
    /// The sockets were down since the last book: a partial book is stale.
    lost: bool,
    /// The trades were down during a part of the time since the last book: how a wall went then is unknown.
    blind: bool,
    mid: Decimal,
    walls: BTreeMap<(bool, Decimal), Wall>,
}

impl Sym {
    const fn stale(&self, now: i64) -> bool {
        self.lost || now - self.at > STALE_MS
    }

    fn on_book(&mut self, cfg: &ScanCfg, sides: [&[(Decimal, Decimal)]; 2], deep: bool, no_trades: bool, now: i64) {
        let [bids, asks] = sides;
        let (Some(bid), Some(ask)) = (bids.first(), asks.first()) else { return };
        if !deep && self.deep && now - self.at < DEEP_KEEP_MS {
            return;
        }
        if now - self.at > STALE_MS {
            self.walls.clear();
        }
        // Across a time without trades or a change of the source nobody saw what happened to a missing wall.
        let watched = !self.blind;
        let known = watched && self.deep == deep;
        (self.at, self.deep, self.lost, self.blind) = (now, deep, false, no_trades);
        self.mid = (bid.0 + ask.0) / dec!(2);
        let sizes: Vec<Decimal> = bids.iter().take(NEAR).chain(asks.iter().take(NEAR)).map(|l| l.1).collect();
        let normal = median(&sizes);
        if normal.is_zero() {
            return;
        }
        // Once found, a wall stays one down to half of the limits: the median moves with every book.
        let big = |price: Decimal, size: Decimal, part: Decimal| size >= normal * cfg.min_ratio * part && price * size >= cfg.min_usd * part;
        let (one, half) = (Decimal::ONE, dec!(0.5));
        for (is_bid, rows) in [(true, bids), (false, asks)] {
            let edge = rows.last().map_or(Decimal::ZERO, |l| l.0);
            let mut left: BTreeSet<Decimal> = self.walls.keys().filter(|k| k.0 == is_bid).map(|k| k.1).collect();
            for &(price, size) in rows {
                let key = (is_bid, price);
                let ratio = size / normal;
                let keep = match self.walls.get_mut(&key) {
                    Some(w) if !matches!(w.state, State::Gone(_)) => {
                        left.remove(&price);
                        // A size that changed unwatched counts neither as eaten nor as pulled.
                        let watched = watched && w.state == State::Stands;
                        if !watched {
                            (w.size, w.hits) = (size, (Decimal::ZERO, Decimal::ZERO));
                        }
                        let gone = w.resize(size);
                        if big(price, size, half) {
                            (w.size, w.ratio, w.seen, w.state) = (size, ratio, now, State::Stands);
                            true
                        } else if known && watched && gone {
                            w.go(now)
                        } else {
                            false // the normal row has grown, or nobody saw it shrink
                        }
                    }
                    _ if big(price, size, one) => {
                        left.remove(&price);
                        self.walls.insert(key, Wall::new(size, ratio, now));
                        true
                    }
                    _ => continue,
                };
                if !keep {
                    self.walls.remove(&key);
                }
            }
            for price in left {
                let Some(w) = self.walls.get_mut(&(is_bid, price)) else { continue };
                let beyond = if is_bid { price < edge } else { price > edge };
                let keep = match w.state {
                    State::Gone(at) => now - at <= GONE_MS,
                    _ if beyond => {
                        w.state = State::Unseen;
                        now - w.seen <= UNSEEN_KEEP_MS
                    }
                    // It stood outside the view a moment ago: when and how it went was not seen.
                    State::Unseen => false,
                    State::Stands => {
                        w.resize(Decimal::ZERO);
                        w.go(now) && known
                    }
                };
                if !keep {
                    self.walls.remove(&(is_bid, price));
                }
            }
        }
    }

    fn rows<'a>(&'a self, symbol: &'a str, now: i64) -> impl Iterator<Item = TmScanRowDto> + 'a {
        let stale = self.stale(now);
        self.walls.iter().filter_map(move |(&(bid, price), w)| {
            // Of a wall that went the size is what went, not the leftover that fell under the limits.
            let (state, until, size) = match w.state {
                State::Stands => ("stands", if stale { self.at } else { now }, w.size),
                State::Gone(at) if !stale && now - at <= GONE_MS => (if w.eaten >= w.pulled { "eaten" } else { "pulled" }, at, w.eaten + w.pulled),
                _ => return None,
            };
            Some(TmScanRowDto {
                symbol: symbol.to_string(),
                bid,
                price: to_f64(price),
                dist_pct: to_f64((price - self.mid).abs() / self.mid * dec!(100)),
                usd: to_f64(price * size),
                ratio: to_f64((w.ratio * size).checked_div(w.size).unwrap_or(w.ratio)),
                age_s: (until - w.since).max(0) / 1000,
                touches: w.touches,
                state: state.into(),
                stale,
                book_age_s: (now - self.at).max(0) / 1000,
                deep: self.deep,
            })
        })
    }
}

#[derive(Debug, Default)]
struct Inner {
    syms: HashMap<String, Sym>,
    /// The sockets were lost and no trade has come since.
    no_trades: bool,
    /// Why there is no scan, or an old choice of symbols.
    error: Option<String>,
}

/// The state of the scan: fed by its sockets and the full books, read by the API.
#[derive(Debug)]
pub struct DensityScan {
    cfg: ScanCfg,
    inner: Mutex<Inner>,
}

impl DensityScan {
    #[must_use]
    pub fn new(cfg: ScanCfg) -> Arc<Self> {
        Arc::new(Self { cfg, inner: Mutex::default() })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether `symbol` is scanned.
    #[must_use]
    pub fn wants(&self, symbol: &str) -> bool {
        self.inner().syms.contains_key(symbol)
    }

    /// Scans these symbols from now on; the ones that stay keep their walls.
    pub fn set_symbols(&self, symbols: &[String]) {
        let mut g = self.inner();
        g.syms.retain(|s, _| symbols.contains(s));
        for s in symbols {
            g.syms.entry(s.clone()).or_default();
        }
    }

    fn symbols(&self) -> Vec<String> {
        self.inner().syms.keys().cloned().collect()
    }

    /// A book of `symbol`, best levels first, received at `now` (ms); `deep` = the full one of an open symbol.
    pub fn on_book(&self, symbol: &str, bids: &[(Decimal, Decimal)], asks: &[(Decimal, Decimal)], deep: bool, now: i64) {
        let mut g = self.inner();
        let no_trades = g.no_trades;
        if let Some(s) = g.syms.get_mut(symbol) {
            s.on_book(&self.cfg, [bids, asks], deep, no_trades, now);
        }
    }

    /// A trade of `symbol`, received at `now` (ms).
    pub fn on_trade(&self, symbol: &str, p: &Print, now: i64) {
        let mut g = self.inner();
        g.no_trades = false;
        // A sell aggressor trades into bids, a buy aggressor into asks.
        if let Some(w) = g.syms.get_mut(symbol).and_then(|s| s.walls.get_mut(&(!p.buy, p.price))) {
            w.on_trade(p.qty, now);
        }
    }

    /// The sockets are down: every row without a full book is stale at once, and no symbol has trades.
    fn on_lost(&self) {
        let mut g = self.inner();
        g.no_trades = true;
        for s in g.syms.values_mut() {
            s.blind = true;
            s.lost |= !s.deep;
        }
    }

    fn set_error(&self, error: Option<String>) {
        self.inner().error = error;
    }

    /// The table at `now` (ms): largest rows first, stale ones last. A full answer leaves out the walls that went first.
    #[must_use]
    pub fn table(&self, now: i64) -> TmScanDto {
        let g = self.inner();
        let mut rows: Vec<TmScanRowDto> = g.syms.iter().flat_map(|(s, v)| v.rows(s, now)).collect();
        let order = |a: &TmScanRowDto, b: &TmScanRowDto| a.stale.cmp(&b.stale).then(b.usd.total_cmp(&a.usd));
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let hidden = count(rows.len().saturating_sub(MAX_ROWS));
        if hidden > 0 {
            rows.sort_by(|a, b| (a.state != "stands").cmp(&(b.state != "stands")).then_with(|| order(a, b)));
            rows.truncate(MAX_ROWS);
        }
        rows.sort_by(order);
        TmScanDto {
            enabled: true,
            symbols: count(g.syms.len()),
            fresh: count(g.syms.values().filter(|s| !s.stale(now)).count()),
            min_usd: to_f64(self.cfg.min_usd),
            min_ratio: to_f64(self.cfg.min_ratio),
            hidden,
            error: g.error.clone(),
            rows,
        }
    }
}

#[derive(Deserialize)]
struct Envelope {
    data: Event,
}

#[derive(Deserialize)]
#[serde(tag = "e")]
enum Event {
    #[serde(rename = "depthUpdate")]
    Book { s: String, b: Vec<(Decimal, Decimal)>, a: Vec<(Decimal, Decimal)> },
    /// `m`: the buyer was resting.
    #[serde(rename = "aggTrade")]
    Trade {
        s: String,
        p: Decimal,
        q: Decimal,
        m: bool,
        #[serde(rename = "T")]
        t: i64,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ticker {
    symbol: String,
    quote_volume: Decimal,
}

/// The `n` symbols of `known` with the largest 24 h volume, from a `ticker/24hr` body.
fn top_symbols(body: &str, known: &BTreeSet<String>, n: usize) -> Result<Vec<String>, String> {
    let mut all: Vec<Ticker> = serde_json::from_str(body).map_err(|e| format!("ticker/24hr: {e}"))?;
    all.retain(|t| known.contains(&t.symbol));
    all.sort_by(|a, b| b.quote_volume.cmp(&a.quote_volume).then_with(|| a.symbol.cmp(&b.symbol)));
    Ok(all.into_iter().take(n).map(|t| t.symbol).collect())
}

/// Where the scan connects to and who is paid.
struct Host {
    public: String,
    market: String,
    rest: String,
    budget: Arc<VenueBudget>,
}

impl Host {
    fn live() -> Self {
        Self {
            public: "wss://fstream.binance.com/public/stream?streams=".into(),
            market: "wss://fstream.binance.com/market/stream?streams=".into(),
            rest: "https://fapi.binance.com".into(),
            budget: rest_budget::usdm(),
        }
    }
}

async fn choose(host: &Host, http: &reqwest::Client, known: &BTreeSet<String>, n: usize) -> Result<Vec<String>, String> {
    host.budget.poll(weight::TICKER_24H_ALL).map_err(|e| e.to_string())?;
    let resp = http.get(format!("{}/fapi/v1/ticker/24hr", host.rest)).send().await.map_err(|e| format!("ticker/24hr: {e}"))?;
    let status = resp.status();
    host.budget.observe(status.as_u16(), resp.headers());
    if !status.is_success() {
        return Err(format!("ticker/24hr: HTTP {status}"));
    }
    top_symbols(&resp.text().await.map_err(|e| format!("ticker/24hr: {e}"))?, known, n)
}

/// Runs the scan over the best of `known` until the process ends.
pub async fn run(scan: Arc<DensityScan>, known: BTreeSet<String>, http: reqwest::Client) {
    run_at(&Host::live(), &scan, &known, &http).await;
}

async fn run_at(host: &Host, scan: &DensityScan, known: &BTreeSet<String>, http: &reqwest::Client) {
    let mut next = Instant::now();
    let mut attempt = 0_u32;
    loop {
        if Instant::now() >= next {
            match choose(host, http, known, scan.cfg.max_symbols).await {
                Ok(list) => {
                    info!(symbols = list.len(), "density scan: symbols chosen");
                    scan.set_symbols(&list);
                    scan.set_error(None);
                    next = Instant::now() + CHOOSE_EVERY;
                }
                Err(e) => {
                    warn!(error = %e, "density scan: symbols not chosen");
                    // With an old list the scan goes on; asking again costs weight and a reconnect.
                    next = Instant::now() + if scan.symbols().is_empty() { Duration::from_mins(1) } else { Duration::from_mins(10) };
                    scan.set_error(Some(format!("symbols not chosen: {e}")));
                }
            }
        }
        let symbols = scan.symbols();
        if symbols.is_empty() {
            tokio::time::sleep_until(next).await;
            continue;
        }
        let ended = tokio::time::timeout_at(next, session(host, scan, &symbols)).await;
        scan.on_lost();
        if let Ok((reason, had_data)) = ended {
            attempt = if had_data { 1 } else { attempt.saturating_add(1) };
            let delay = Duration::from_secs(1 << attempt.min(6));
            warn!(attempt, %reason, "density scan: sockets lost, reconnecting");
            tokio::time::sleep(delay).await;
        }
    }
}

/// Both sockets until one of them fails: without trades nobody can tell eaten from pulled.
/// Returns the reason and whether a book came.
async fn session(host: &Host, scan: &DensityScan, symbols: &[String]) -> (String, bool) {
    let url = |base: &str, stream: &str| format!("{base}{}", symbols.iter().map(|s| s.to_ascii_lowercase() + stream).collect::<Vec<_>>().join("/"));
    let (books, trades) = (url(&host.public, "@depth20@500ms"), url(&host.market, "@aggTrade"));
    // Boxed: the two handshakes are 20 KB of future.
    let connect = Box::pin(async { tokio::try_join!(tokio_tungstenite::connect_async(books), tokio_tungstenite::connect_async(trades)) });
    let (books, trades) = match tokio::time::timeout(Duration::from_secs(10), connect).await {
        Ok(Ok(((b, _), (t, _)))) => (b, t),
        Ok(Err(e)) => return (format!("connect: {e}"), false),
        Err(_) => return ("connect: timeout".into(), false),
    };
    info!(symbols = symbols.len(), "density scan: sockets connected");
    // Both halves live until the end: reading answers the pings.
    let (_w1, books) = books.split();
    let (_w2, trades) = trades.split();
    let mut both = futures_util::stream::select(books.map(Some).chain(futures_util::stream::iter([None])), trades.map(Some).chain(futures_util::stream::iter([None])));
    let mut had_data = false;
    let (mut book_at, mut trade_at) = (Instant::now(), Instant::now());
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(1), both.next()).await;
        if book_at.elapsed() > NO_BOOKS || trade_at.elapsed() > NO_TRADES {
            return ("no data".into(), had_data);
        }
        let text = match msg {
            Ok(None | Some(None)) => return ("stream ended".into(), had_data),
            Ok(Some(Some(Err(e)))) => return (format!("read: {e}"), had_data),
            Ok(Some(Some(Ok(Message::Text(t))))) => t,
            Ok(Some(Some(Ok(Message::Close(f))))) => return (format!("closed: {f:?}"), had_data),
            Err(_) | Ok(Some(Some(Ok(_)))) => continue,
        };
        let Ok(Envelope { data }) = serde_json::from_str(text.as_str()) else { continue };
        let now = Utc::now().timestamp_millis();
        match data {
            Event::Book { s, b, a } => {
                (had_data, book_at) = (true, Instant::now());
                scan.on_book(&s, &b, &a, false, now);
            }
            Event::Trade { s, p, q, m, t } => {
                trade_at = Instant::now();
                scan.on_trade(&s, &Print { ts: t, price: p, qty: q, buy: !m }, now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use futures_util::SinkExt;
    use tokio::net::TcpListener;

    use super::*;

    type Side = Vec<(Decimal, Decimal)>;
    const S: &str = "XUSDT";

    fn cfg() -> ScanCfg {
        ScanCfg { max_symbols: 10, min_ratio: dec!(10), min_usd: dec!(10000) }
    }

    fn scan() -> Arc<DensityScan> {
        let s = DensityScan::new(cfg());
        s.set_symbols(&[S.to_string()]);
        s
    }

    /// 20 levels a side around 1000 with size 1, and these sizes at these prices.
    fn book(big: &[(Decimal, Decimal)]) -> (Side, Side) {
        let side = |sgn: Decimal| -> Side {
            (1..=20).map(|i| dec!(1000) + sgn * Decimal::from(i)).filter_map(|p| match big.iter().find(|b| b.0 == p) {
                Some((_, s)) if s.is_zero() => None,
                Some(b) => Some(*b),
                None => Some((p, dec!(1))),
            }).collect()
        };
        (side(dec!(-1)), side(dec!(1)))
    }

    fn feed(s: &DensityScan, big: &[(Decimal, Decimal)], now: i64) {
        let (b, a) = book(big);
        s.on_book(S, &b, &a, false, now);
    }

    fn sell(s: &DensityScan, price: Decimal, qty: Decimal, now: i64) {
        s.on_trade(S, &Print { ts: now, price, qty, buy: false }, now);
    }

    #[test]
    fn should_show_a_wall_that_appears_and_let_it_age() {
        let s = scan();
        feed(&s, &[], 1_000);
        assert_eq!(s.table(1_000).rows, vec![], "ordinary rows are no walls");
        feed(&s, &[(dec!(990), dec!(40))], 2_000);
        let t = s.table(2_000);
        assert_eq!((t.enabled, t.symbols, t.fresh, t.rows.len()), (true, 1, 1, 1));
        let r = &t.rows[0];
        assert!(r.symbol == S && r.bid && !r.stale && !r.deep && r.state == "stands", "{r:?}");
        assert_eq!((r.price, r.usd, r.ratio, r.dist_pct, r.age_s, r.touches), (990.0, 39_600.0, 40.0, 1.0, 0, 0));
        for t in 3..=9 {
            feed(&s, &[(dec!(990), dec!(40))], t * 1_000);
        }
        assert_eq!(s.table(9_500).rows[0].age_s, 7);
        // 9 times the normal row, or 10 times one worth less than the limit, is none.
        feed(&s, &[(dec!(1005), dec!(9.9))], 10_000);
        assert!(s.table(10_000).rows.iter().all(|r| (r.price - 1005.0).abs() > 0.5));
    }

    #[test]
    fn should_need_both_the_ratio_and_the_size_in_usd() {
        let s = DensityScan::new(ScanCfg { min_usd: dec!(50000), ..cfg() });
        s.set_symbols(&[S.to_string()]);
        feed(&s, &[(dec!(990), dec!(40)), (dec!(1010), dec!(60))], 1_000);
        assert_eq!(s.table(1_000).rows.iter().map(|r| (r.bid, r.price)).collect::<Vec<_>>(), vec![(false, 1010.0)]);
    }

    #[test]
    fn should_call_a_wall_eaten_when_trades_took_it() {
        let s = scan();
        let wall = dec!(999);
        feed(&s, &[(wall, dec!(40))], 1_000);
        sell(&s, wall, dec!(15), 1_200);
        sell(&s, wall, dec!(5), 1_300);
        feed(&s, &[(wall, dec!(20))], 1_500);
        let r = &s.table(1_500).rows[0];
        assert_eq!((r.state.as_str(), r.usd, r.touches), ("stands", 19_980.0, 1), "half of it is left, one touch within a second");
        feed(&s, &[(wall, dec!(20))], 6_000);
        sell(&s, wall, dec!(20), 10_900);
        feed(&s, &[(wall, dec!(0))], 11_000);
        let r = &s.table(11_500).rows[0];
        assert_eq!((r.state.as_str(), r.age_s, r.touches, r.stale), ("eaten", 10, 2, false));
        feed(&s, &[(wall, dec!(0))], 16_000);
        assert_eq!(s.table(16_000).rows.len(), 1);
        feed(&s, &[(wall, dec!(0))], 21_001);
        assert_eq!(s.table(21_001).rows, vec![], "told for 10 s");
    }

    #[test]
    fn should_tell_the_size_that_went_not_what_was_left_of_it() {
        let s = scan();
        let wall = dec!(999);
        feed(&s, &[(wall, dec!(100))], 1_000);
        feed(&s, &[(wall, dec!(100))], 6_000);
        sell(&s, wall, dec!(40), 10_900);
        feed(&s, &[(wall, dec!(60))], 11_000);
        sell(&s, wall, dec!(35), 11_900);
        feed(&s, &[(wall, dec!(25))], 12_000);
        sell(&s, wall, dec!(25), 12_900);
        feed(&s, &[(wall, dec!(0))], 13_000);
        let r = &s.table(13_000).rows[0];
        assert_eq!((r.state.as_str(), r.usd, r.ratio), ("eaten", 99_900.0, 100.0));
    }

    #[test]
    fn should_call_a_wall_pulled_when_it_went_without_trades() {
        let s = scan();
        let wall = dec!(999);
        feed(&s, &[(wall, dec!(40))], 1_000);
        feed(&s, &[(wall, dec!(40))], 6_000);
        sell(&s, wall, dec!(3), 10_200);
        sell(&s, dec!(998), dec!(40), 10_200); // another price
        s.on_trade(S, &Print { ts: 1, price: wall, qty: dec!(40), buy: true }, 10_300); // another side
        feed(&s, &[(wall, dec!(0))], 11_000);
        assert_eq!(s.table(11_000).rows[0].state, "pulled");
        // The same price again is a new wall with a new age.
        feed(&s, &[(wall, dec!(40))], 13_000);
        let r = &s.table(14_000).rows[0];
        assert_eq!((r.state.as_str(), r.age_s, r.touches), ("stands", 1, 0));
    }

    #[test]
    fn should_count_a_trade_that_comes_after_its_book() {
        let s = scan();
        feed(&s, &[(dec!(999), dec!(40))], 1_000);
        feed(&s, &[(dec!(999), dec!(40))], 6_000);
        feed(&s, &[(dec!(999), dec!(0))], 11_000);
        assert_eq!(s.table(11_000).rows[0].state, "pulled");
        sell(&s, dec!(999), dec!(40), 11_100);
        assert_eq!(s.table(11_100).rows[0].state, "eaten");
    }

    #[test]
    fn should_not_call_a_refilled_wall_eaten_when_it_is_pulled() {
        let s = scan();
        for i in 1..=5 {
            feed(&s, &[(dec!(999), dec!(40))], i * 1_000);
            sell(&s, dec!(999), dec!(30), i * 1_000 + 100); // refilled before the next book
        }
        feed(&s, &[(dec!(999), dec!(40))], 6_000);
        feed(&s, &[(dec!(999), dec!(40))], 11_000);
        feed(&s, &[(dec!(999), dec!(0))], 12_000);
        assert_eq!(s.table(12_000).rows[0].state, "pulled");
    }

    /// The full book of an open symbol.
    fn full(s: &DensityScan, big: &[(Decimal, Decimal)], now: i64) {
        let (b, a) = book(big);
        s.on_book(S, &b, &a, true, now);
    }

    fn states(s: &DensityScan, now: i64) -> Vec<(f64, String)> {
        let mut v: Vec<(f64, String)> = s.table(now).rows.into_iter().map(|r| (r.price, r.state)).collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v
    }

    fn rows(v: &[(f64, &str)]) -> Vec<(f64, String)> {
        v.iter().map(|&(p, s)| (p, s.to_string())).collect()
    }

    #[test]
    fn should_drop_a_wall_that_stood_a_moment_without_a_row() {
        let s = scan();
        feed(&s, &[(dec!(999), dec!(40)), (dec!(1001), dec!(40))], 1_000);
        sell(&s, dec!(999), dec!(40), 8_900);
        feed(&s, &[(dec!(999), dec!(0)), (dec!(1001), dec!(40))], 9_000); // gone from its row
        assert_eq!(states(&s, 9_000), rows(&[(1001.0, "stands")]));
        feed(&s, &[(dec!(1001), dec!(3))], 10_999); // shrunk in its row
        assert_eq!(states(&s, 10_999), rows(&[]));
    }

    #[test]
    fn should_not_guess_what_happened_to_a_wall_out_of_sight() {
        let (mut away, asks) = book(&[]);
        away.insert(0, (dec!(999.5), dec!(1)));
        away.truncate(20);
        let wall = dec!(980); // the last of 20 levels
        let s = scan();
        for t in [1_000, 6_000, 11_000] {
            feed(&s, &[(wall, dec!(40))], t);
        }
        s.on_book(S, &away, &asks, false, 12_000);
        feed(&s, &[], 13_000);
        assert_eq!(states(&s, 13_000), rows(&[]), "back and no wall: nobody saw it go");
        // Back smaller but still a wall: only what is seen from then on is eaten or pulled.
        let s = scan();
        for t in [1_000, 6_000, 11_000] {
            feed(&s, &[(wall, dec!(100))], t);
        }
        s.on_book(S, &away, &asks, false, 12_000);
        feed(&s, &[(wall, dec!(40))], 13_000);
        assert_eq!(states(&s, 13_000), rows(&[(980.0, "stands")]));
        sell(&s, wall, dec!(40), 13_100);
        feed(&s, &[], 14_000);
        assert_eq!(states(&s, 14_000), rows(&[(980.0, "eaten")]));
    }

    #[test]
    fn should_not_report_what_goes_while_the_trades_are_down() {
        let (bid1, bid2, ask1, ask2) = (dec!(999), dec!(998), dec!(1001), dec!(1002));
        let s = scan();
        for t in [1_000, 6_000, 11_000] {
            full(&s, &[(bid1, dec!(40)), (bid2, dec!(100)), (ask1, dec!(40)), (ask2, dec!(40))], t);
        }
        s.on_lost();
        // The full book goes on without the sockets of the scan, the trades do not.
        full(&s, &[(bid1, dec!(0)), (bid2, dec!(40)), (ask1, dec!(40)), (ask2, dec!(40))], 12_000);
        assert_eq!(states(&s, 12_000), rows(&[(998.0, "stands"), (1001.0, "stands"), (1002.0, "stands")]));
        full(&s, &[(bid1, dec!(0)), (bid2, dec!(40)), (ask1, dec!(0)), (ask2, dec!(40))], 13_000);
        assert_eq!(states(&s, 13_000), rows(&[(998.0, "stands"), (1002.0, "stands")]));
        // The trades are back, but the time since the last book still has a hole.
        sell(&s, bid2, dec!(1), 13_500);
        full(&s, &[(bid1, dec!(0)), (bid2, dec!(40)), (ask1, dec!(0)), (ask2, dec!(0))], 14_000);
        assert_eq!(states(&s, 14_000), rows(&[(998.0, "stands")]));
        sell(&s, bid2, dec!(39), 14_500);
        full(&s, &[(bid1, dec!(0)), (bid2, dec!(0)), (ask1, dec!(0)), (ask2, dec!(0))], 15_000);
        assert_eq!(states(&s, 15_000), rows(&[(998.0, "eaten")]), "what shrank unwatched counts as neither");
    }

    #[test]
    fn should_mark_the_rows_of_a_stale_book_and_start_again_after_it() {
        let s = scan();
        let wall = [(dec!(990), dec!(40))];
        feed(&s, &wall, 1_000);
        feed(&s, &wall, 5_000);
        assert!(!s.table(15_000).rows[0].stale);
        let t = s.table(25_000);
        let r = &t.rows[0];
        assert_eq!((r.stale, r.age_s, r.book_age_s, t.fresh), (true, 4, 20, 0), "the age stops with the book");
        feed(&s, &wall, 26_000);
        let r = &s.table(26_000).rows[0];
        assert_eq!((r.stale, r.age_s), (false, 0), "nobody saw it in between");
    }

    #[test]
    fn should_mark_rows_at_once_when_the_sockets_are_lost() {
        let s = scan();
        feed(&s, &[(dec!(990), dec!(40)), (dec!(1010), dec!(40))], 1_000);
        s.on_lost();
        assert!(s.table(1_100).rows.iter().all(|r| r.stale));
        // Back soon: what still stands keeps its age, what is missing went unseen.
        feed(&s, &[(dec!(990), dec!(40))], 4_000);
        let t = s.table(4_000);
        assert_eq!(t.rows.iter().map(|r| (r.price, r.age_s, r.stale)).collect::<Vec<_>>(), vec![(990.0, 3, false)]);
    }

    #[test]
    fn should_hide_a_wall_outside_the_view_and_keep_its_age_for_a_minute() {
        let s = scan();
        let wall = (dec!(980), dec!(40)); // the last of 20 levels
        feed(&s, &[wall], 1_000);
        let (mut b, a) = book(&[]);
        b.insert(0, (dec!(999.5), dec!(1)));
        b.truncate(20);
        for t in 2..=8 {
            s.on_book(S, &b, &a, false, t * 1_000);
            assert_eq!(s.table(t * 1_000).rows, vec![], "not shown as current, not called pulled");
        }
        feed(&s, &[wall], 9_000);
        assert_eq!(s.table(9_000).rows[0].age_s, 8);
        for t in 10..=80 {
            s.on_book(S, &b, &a, false, t * 1_000);
        }
        feed(&s, &[wall], 81_000);
        assert_eq!(s.table(81_000).rows[0].age_s, 0);
    }

    #[test]
    fn should_not_call_a_wall_gone_when_the_normal_row_grew() {
        let s = scan();
        feed(&s, &[(dec!(990), dec!(40))], 1_000);
        let (b, a) = book(&[]);
        let more = |v: Side| -> Side { v.into_iter().map(|(p, _)| (p, if p == dec!(990) { dec!(40) } else { dec!(10) })).collect() };
        s.on_book(S, &more(b), &more(a), false, 1_500);
        assert_eq!(s.table(1_500).rows, vec![]);
    }

    #[test]
    fn should_use_the_full_book_of_an_open_symbol_while_it_is_fresh() {
        let s = scan();
        feed(&s, &[(dec!(990), dec!(40))], 1_000);
        let deep = |v: Side, sgn: Decimal| -> Side {
            let far = (21..=400).map(|i| (dec!(1000) + sgn * Decimal::from(i), if i == 300 { dec!(50) } else { dec!(1) }));
            v.into_iter().chain(far).collect()
        };
        let (b, a) = book(&[(dec!(990), dec!(40))]);
        let (b, a) = (deep(b, dec!(-1)), deep(a, dec!(1)));
        s.on_book(S, &b, &a, true, 2_000);
        feed(&s, &[(dec!(990), dec!(40))], 2_500); // ignored
        let t = s.table(3_000);
        assert_eq!(t.rows.iter().map(|r| (r.price, r.age_s, r.deep)).collect::<Vec<_>>(), vec![(1300.0, 1, true), (990.0, 2, true), (700.0, 1, true)]);
        // The symbol was closed: the far walls are out of view again.
        feed(&s, &[(dec!(990), dec!(40))], 6_000);
        let t = s.table(6_000);
        assert_eq!(t.rows.iter().map(|r| (r.price, r.age_s, r.deep)).collect::<Vec<_>>(), vec![(990.0, 5, false)]);
        assert!(s.wants(S) && !s.wants("YUSDT"));
    }

    #[test]
    fn should_keep_the_walls_of_symbols_that_stay_and_cap_the_answer() {
        let s = scan();
        for t in [1_000, 6_000, 11_000] {
            feed(&s, &[(dec!(990), dec!(1000))], t); // the largest row of all
        }
        let more: Vec<String> = (0..99).map(|i| format!("Y{i}USDT")).chain([S.to_string()]).collect();
        s.set_symbols(&more);
        assert_eq!(s.table(11_500).rows.len(), 1);
        let (b, a) = book(&(1..=4).map(|i| (dec!(1000) + Decimal::from(i), dec!(100))).collect::<Vec<_>>());
        for x in &more {
            s.on_book(x, &b, &a, false, 12_000);
        }
        let t = s.table(12_000);
        assert_eq!((t.symbols, t.rows.len(), t.hidden), (100, 300, 101), "990 was pulled and counts");
        assert!(t.rows.iter().all(|r| r.state == "stands"), "a row that went never pushes out one that stands");
        // With room it is there, in its place by size.
        s.set_symbols(&[S.to_string()]);
        let t = s.table(12_000);
        assert_eq!((t.rows.len(), t.rows[0].state.as_str(), t.rows[0].price), (5, "pulled", 990.0));
        s.set_symbols(&[]);
        assert_eq!(s.table(12_000).rows, vec![]);
    }

    #[test]
    fn should_choose_the_known_symbols_with_the_largest_volume() {
        let body = r#"[{"symbol":"AUSDT","quoteVolume":"5.5","count":1},{"symbol":"BUSDC","quoteVolume":"99"},{"symbol":"CUSDT","quoteVolume":"70"},{"symbol":"DUSDT","quoteVolume":"6"}]"#;
        let known: BTreeSet<String> = ["AUSDT", "CUSDT", "DUSDT"].map(String::from).into();
        assert_eq!(top_symbols(body, &known, 2).unwrap(), vec!["CUSDT", "DUSDT"]);
        assert!(top_symbols("{}", &known, 2).is_err());
    }

    #[test]
    fn should_be_off_by_default_and_refuse_values_out_of_range() {
        let d = ScanCfg::default();
        assert!(d.max_symbols == 0 && d.check().is_ok());
        assert!(ScanCfg { max_symbols: 100, ..d.clone() }.check().is_ok());
        assert!(ScanCfg { max_symbols: 101, ..d.clone() }.check().unwrap_err().contains("0 .. 100"));
        assert!(ScanCfg { min_ratio: dec!(1), ..d.clone() }.check().is_err());
        assert!(ScanCfg { min_usd: dec!(-1), ..d }.check().is_err());
    }

    /// Sends `frames` to every client, then closes.
    async fn server(frames: Vec<String>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("ws://{}/stream?streams=", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                let frames = frames.clone();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
                    for f in frames {
                        ws.send(Message::text(f)).await.unwrap();
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    ws.close(None).await.ok();
                });
            }
        });
        base
    }

    #[tokio::test]
    async fn should_read_recorded_frames_and_end_when_a_socket_closes() {
        // Shape recorded 2027-01-02 from fstream.binance.com.
        let (b, a) = book(&[(dec!(990), dec!(40))]);
        let side = |v: &Side| v.iter().map(|(p, q)| format!(r#"["{p}","{q}"]"#)).collect::<Vec<_>>().join(",");
        let frame = format!(
            r#"{{"stream":"xusdt@depth20@500ms","data":{{"e":"depthUpdate","E":2,"T":1,"s":"XUSDT","U":1,"u":2,"pu":0,"b":[{}],"a":[{}]}}}}"#,
            side(&b), side(&a)
        );
        let trade = r#"{"stream":"xusdt@aggTrade","data":{"e":"aggTrade","E":2,"a":7,"s":"XUSDT","p":"990.00","q":"1.5","f":1,"l":1,"T":1,"m":true}}"#;
        let quiet = r#"{"stream":"xusdt@aggTrade","data":{"e":"other"}}"#;
        let host = Host {
            public: server(vec![frame; 20]).await,
            market: server(vec![quiet.into(), quiet.into(), trade.into(), quiet.into(), quiet.into()]).await,
            rest: String::new(),
            budget: VenueBudget::isolated(),
        };
        let s = scan();
        let (reason, had_data) = session(&host, &s, &[S.to_string()]).await;
        assert!(had_data, "{reason}");
        let r = s.table(Utc::now().timestamp_millis()).rows;
        assert_eq!((r.len(), r[0].price, r[0].touches), (1, 990.0, 1), "{r:?}");
    }

    #[tokio::test]
    async fn should_pay_for_the_choice_of_symbols_and_respect_a_hold() {
        let v = crate::platform::terminal::mock_venue::MockVenue::start(1, 1).await;
        let host = Host { public: String::new(), market: String::new(), rest: v.base.clone(), budget: VenueBudget::isolated() };
        let http = reqwest::Client::new();
        v.refuse_after(0, 429, Some("60"));
        assert!(choose(&host, &http, &BTreeSet::new(), 5).await.unwrap_err().contains("429"));
        assert_eq!((v.requests(), v.weight(), host.budget.spent()), (1, 40, 40));
        assert!(choose(&host, &http, &BTreeSet::new(), 5).await.unwrap_err().contains("hold"));
        assert_eq!(v.requests(), 1, "nothing is sent while the venue has us on hold");
    }
}
