//! Footprint history for symbols the platform does not record: public
//! Binance USD-M `/fapi/v1/aggTrades` (no keys), walked backwards by trade id
//! from the newest trade until the window start.
//!
//! One page (1000 aggregated trades) costs weight 20, so a full walk of
//! [`MAX_TRADES`] costs 1200. Every page is paid from the shared [`RestBudget`]
//! first. A walk that the budget or the venue stops keeps the pages it has and
//! answers with them, marked incomplete; the next request continues where it
//! stopped. A repeated request only asks for the trades since the last one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use tokio::time::Instant;

use crate::platform::indicators::Print;
use crate::platform::terminal::rest_budget::{Hold, RestBudget, Tier};

const REST: &str = "https://fapi.binance.com";
/// Trades per page (venue maximum) and its request weight.
const PAGE: usize = 1000;
const PAGE_WEIGHT: u32 = 20;
/// Newest trades kept per symbol; a walk goes no further back (60 pages).
pub const MAX_TRADES: usize = 60 * PAGE;
/// Trades of a symbol that count as recent for the budget, older ones as deep.
const RECENT: usize = 5 * PAGE;
/// Longest window a backfill serves.
pub const MAX_SPAN_MS: i64 = 4 * 3_600_000;
/// Symbols kept in the cache (the watch limit of the terminal).
const CACHE_SYMBOLS: usize = 20;
/// The newest trades are asked again after this long without live prints.
const REUSE: Duration = Duration::from_secs(30);
/// The same when live prints follow: the gap up to them has to close.
const REUSE_LIVE: Duration = Duration::from_secs(3);
/// History whose newest edge could not be refreshed for this long is not
/// served: the hole up to the live prints would pass for a quiet market.
const STALE: Duration = Duration::from_mins(1);

/// One `aggTrades` row.
#[derive(Debug, Clone, Deserialize)]
pub struct AggTrade {
    /// Aggregate trade id.
    pub a: u64,
    pub p: String,
    pub q: String,
    /// Trade time, ms.
    #[serde(rename = "T")]
    pub t: i64,
    /// Buyer is the maker: the aggressor sold.
    pub m: bool,
}

impl AggTrade {
    fn print(&self) -> Option<Print> {
        Print::from_f64(self.t, self.p.parse().ok()?, self.q.parse().ok()?, !self.m)
    }
}

/// Why no history could be served.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BackfillError {
    /// No request was sent.
    #[error(transparent)]
    Held(#[from] Hold),
    #[error("aggTrades: {0}")]
    Venue(String),
}

/// Prints of a window, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    pub prints: Vec<Print>,
    /// False: trades of the window are missing (budget, venue, [`MAX_TRADES`] or [`MAX_SPAN_MS`]).
    pub complete: bool,
}

/// Trades with their ids, without a hole.
#[derive(Debug)]
struct Segment {
    trades: Vec<(u64, Print)>,
    /// The venue has nothing older.
    begun: bool,
}

impl Segment {
    fn first_id(&self) -> Option<u64> {
        self.trades.first().map(|t| t.0)
    }

    /// Nothing traded at or after `to` is known yet.
    fn ends_before(&self, to: i64) -> bool {
        self.trades.last().is_none_or(|t| t.1.ts < to)
    }

    fn reaches(&self, from: i64) -> bool {
        self.begun || self.trades.first().is_some_and(|t| t.1.ts < from)
    }

    fn prepend(&mut self, mut page: Vec<(u64, Print)>) {
        if let Some(first) = self.first_id() {
            page.retain(|t| t.0 < first);
        }
        self.begun = page.is_empty();
        page.append(&mut self.trades);
        self.trades = page;
        self.cap();
    }

    fn cap(&mut self) {
        self.drop_oldest(self.trades.len().saturating_sub(MAX_TRADES));
    }

    fn drop_oldest(&mut self, n: usize) {
        if n > 0 {
            self.trades.drain(..n);
            self.begun = false;
        }
    }
}

#[derive(Debug)]
struct Entry {
    /// Up to the newest trade.
    seg: Segment,
    /// An earlier walk that `seg` has not reached yet.
    older: Option<Segment>,
    /// When the newest trades were asked last.
    head_at: Instant,
    used: Instant,
}

impl Entry {
    fn new(page: Vec<(u64, Print)>) -> Self {
        let now = Instant::now();
        Self { seg: Segment { begun: page.is_empty(), trades: page }, older: None, head_at: now, used: now }
    }

    /// Puts the newest page on top of what is there.
    fn refresh(&mut self, page: Vec<(u64, Print)>, to: i64) {
        self.head_at = Instant::now();
        if page.is_empty() {
            return;
        }
        let before = std::mem::replace(&mut self.seg, Segment { trades: page, begun: false });
        let earlier = self.older.replace(before);
        if self.join() {
            self.older = earlier;
        }
        // one trade before the longest window stays: it proves that the window is covered
        let outside = self.seg.trades.partition_point(|t| t.1.ts < to - MAX_SPAN_MS);
        self.seg.drop_oldest(outside.saturating_sub(1));
    }

    /// Appends `seg` to the older walk once their ids meet.
    fn join(&mut self) -> bool {
        let Some(first) = self.seg.first_id() else { return false };
        let Some(mut older) = self.older.take_if(|o| o.trades.last().is_some_and(|t| t.0 + 1 >= first)) else { return false };
        let last = older.trades.last().map_or(0, |t| t.0);
        let known = self.seg.trades.partition_point(|t| t.0 <= last);
        older.trades.extend(self.seg.trades.drain(known..));
        older.cap();
        self.seg = older;
        true
    }
}

/// The request a window needs next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Newest,
    Before(u64, Tier),
}

/// REST backfill with a per-symbol cache; one walk at a time.
pub struct Backfill {
    http: reqwest::Client,
    base: String,
    budget: Arc<RestBudget>,
    cache: Mutex<HashMap<String, Entry>>,
    gate: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for Backfill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Backfill")
    }
}

impl Backfill {
    /// Own HTTP client, 8 s timeout; every page is paid from `budget`.
    ///
    /// # Errors
    /// If the HTTP client cannot be built.
    pub fn new(budget: Arc<RestBudget>) -> Result<Self, String> {
        Self::at(REST, budget)
    }

    /// [`Self::new`] for another host (tests).
    pub(super) fn at(base: &str, budget: Arc<RestBudget>) -> Result<Self, String> {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(8)).build().map_err(|e| e.to_string())?;
        Ok(Self { http, base: base.to_string(), budget, cache: Mutex::default(), gate: tokio::sync::Mutex::new(()) })
    }

    fn cache(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn page(&self, symbol: &str, from_id: Option<u64>) -> Result<Vec<(u64, Print)>, BackfillError> {
        let venue = |e: reqwest::Error| BackfillError::Venue(e.to_string());
        let mut q: Vec<(&str, String)> = vec![("symbol", symbol.to_string()), ("limit", PAGE.to_string())];
        if let Some(id) = from_id {
            q.push(("fromId", id.to_string()));
        }
        let resp = self.http.get(format!("{}/fapi/v1/aggTrades", self.base)).query(&q).send().await.map_err(venue)?;
        let status = resp.status();
        self.budget.observe(status.as_u16(), resp.headers());
        if !status.is_success() {
            return Err(BackfillError::Venue(format!("venue answered {status}")));
        }
        let rows: Vec<AggTrade> = resp.json().await.map_err(venue)?;
        Ok(rows.iter().filter_map(|r| Some((r.a, r.print()?))).collect())
    }

    /// What is missing for `[from, to)`; `None` when the cache has all it can get.
    fn next(&self, symbol: &str, from: i64, to: i64, max_age: Duration, refreshed: bool) -> Option<Next> {
        let c = self.cache();
        let Some(e) = c.get(symbol) else { return Some(Next::Newest) };
        if !refreshed && e.seg.ends_before(to) && e.head_at.elapsed() >= max_age {
            return Some(Next::Newest);
        }
        if e.seg.reaches(from) || e.seg.trades.len() >= MAX_TRADES {
            return None;
        }
        let tier = if e.seg.trades.len() < RECENT { Tier::Recent } else { Tier::Deep };
        Some(Next::Before(e.seg.first_id()?.saturating_sub(PAGE as u64), tier))
    }

    /// Pays for one page, gets it and stores it at once: a walk that is cancelled
    /// (client gone, API timeout) keeps every page it paid for.
    async fn step(&self, symbol: &str, next: Next, to: i64) -> Result<(), BackfillError> {
        let (from_id, tier) = match next {
            Next::Newest => (None, Tier::Recent),
            Next::Before(id, tier) => (Some(id), tier),
        };
        self.budget.take(PAGE_WEIGHT, tier)?;
        let page = self.page(symbol, from_id).await?;
        let mut c = self.cache();
        if let Some(e) = c.get_mut(symbol) {
            if next == Next::Newest {
                e.refresh(page, to);
            } else {
                e.seg.prepend(page);
                e.join();
            }
            return Ok(());
        }
        if c.len() >= CACHE_SYMBOLS {
            if let Some(unused) = c.iter().min_by_key(|(_, e)| e.used).map(|(s, _)| s.clone()) {
                c.remove(&unused);
            }
        }
        c.insert(symbol.to_string(), Entry::new(page));
        Ok(())
    }

    fn serve(&self, symbol: &str, from: i64, to: i64, max_age: Duration) -> Option<History> {
        let mut c = self.cache();
        let e = c.get_mut(symbol)?;
        let age = if e.seg.ends_before(to) { e.head_at.elapsed() } else { Duration::ZERO };
        if age >= STALE {
            return None;
        }
        e.used = Instant::now();
        let prints = e.seg.trades.iter().map(|t| t.1).filter(|p| p.ts >= from && p.ts < to).collect();
        Some(History { prints, complete: e.seg.reaches(from) && age < max_age })
    }

    /// Prints of `symbol` in `[from, to)`; nothing older than [`MAX_SPAN_MS`] before `to` is asked for.
    /// `joins_live`: live prints start at `to`, so the history has to reach it.
    ///
    /// # Errors
    /// Nothing to serve: the request is on hold, or a transport / venue error.
    pub async fn prints(&self, symbol: &str, from: i64, to: i64, joins_live: bool) -> Result<History, BackfillError> {
        let asked = from;
        let from = from.max(to - MAX_SPAN_MS);
        let max_age = if joins_live { REUSE_LIVE } else { REUSE };
        let mut stopped = None;
        if self.next(symbol, from, to, max_age, false).is_some() {
            let _one = self.gate.lock().await;
            let mut refreshed = false;
            while let Some(next) = self.next(symbol, from, to, max_age, refreshed) {
                refreshed |= next == Next::Newest;
                if let Err(e) = self.step(symbol, next, to).await {
                    stopped = Some(e);
                    break;
                }
            }
        }
        self.serve(symbol, asked, to, max_age)
            .ok_or_else(|| stopped.unwrap_or_else(|| BackfillError::Venue("no history".to_string())))
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::{advance, pause, resume};

    use super::*;
    use crate::platform::terminal::mock_venue::MockVenue;

    const A: &str = "AUSDT";
    const B: &str = "BUSDT";

    fn backfill(v: &MockVenue) -> Backfill {
        Backfill::at(&v.base, Arc::default()).expect("client")
    }

    /// Real sockets need a running clock: it is only stopped for the jump.
    async fn later(secs: u64) {
        pause();
        advance(Duration::from_secs(secs)).await;
        resume();
    }

    fn assert_no_hole(h: &History) {
        assert!(h.prints.windows(2).all(|w| w[1].ts - w[0].ts == 10), "every trade once, in order");
    }

    #[tokio::test]
    async fn should_walk_back_to_the_window_start_in_order_without_duplicates() {
        let v = MockVenue::start(3500, 10).await;
        let h = backfill(&v).prints(A, 5_000, 30_000, false).await.expect("history");
        assert!(h.complete);
        assert_eq!((h.prints.first().map(|p| p.ts), h.prints.last().map(|p| p.ts)), (Some(5_000), Some(29_990)));
        assert_eq!(h.prints.len(), 2500);
        assert_no_hole(&h);
        assert!(!h.prints[0].buy, "id 500: buyer maker -> sell aggressor");
    }

    #[tokio::test]
    async fn should_stop_at_the_first_trade_of_the_symbol() {
        let v = MockVenue::start(1500, 10).await;
        let b = backfill(&v);
        let h = b.prints(A, 0, v.now() + 1, false).await.expect("history");
        assert_eq!((h.prints.len(), h.complete), (1500, true));
        let n = v.requests();
        b.prints(A, -5_000, v.now() + 1, false).await.expect("history");
        assert_eq!(v.requests(), n, "nothing older to ask for");
    }

    #[tokio::test]
    async fn should_not_ask_again_for_a_symbol_without_trades() {
        let v = MockVenue::start(0, 10).await;
        let b = backfill(&v);
        for _ in 0..3 {
            let h = b.prints(A, 0, 100_000, false).await.expect("history");
            assert_eq!((h.prints.len(), h.complete), (0, true));
        }
        assert_eq!(v.requests(), 1);
    }

    #[tokio::test]
    async fn should_keep_two_symbols_inside_one_budget() {
        let v = MockVenue::start(1_000_000, 10).await;
        let b = backfill(&v);
        let (from, to) = (0, v.now());
        let (x, y) = tokio::join!(b.prints(A, from, to, false), b.prints(B, from, to, false));
        let (x, y) = (x.expect("first"), y.expect("second"));
        assert!(!x.complete && !y.complete);
        assert_eq!((x.prints.len(), y.prints.len()), (19_999, 4_999), "the second symbol gets its newest trades too");
        for _ in 0..10 {
            let _ = tokio::join!(b.prints(A, from, to, false), b.prints(B, from, to, false));
        }
        assert_eq!(v.requests() * 20, 500, "600 a minute, 100 of it stays for the chart");
    }

    #[tokio::test]
    async fn should_continue_a_stopped_walk_without_paying_twice() {
        let v = MockVenue::start(1_000_000, 10).await;
        let b = backfill(&v);
        let (from, to) = (v.now() - 305_000, v.now());
        let h = b.prints(A, from, to, true).await.expect("history");
        assert!(!h.complete);
        assert_eq!(h.prints.last().map(|p| p.ts), Some(to - 10), "newest first");
        later(60).await;
        let h = b.prints(A, from, to, true).await.expect("history");
        assert_eq!((h.prints.len(), h.complete), (30_500, true));
        assert_no_hole(&h);
        assert_eq!(v.requests(), 31, "30.5 pages, each asked once");
    }

    #[tokio::test]
    async fn should_keep_the_pages_of_a_cancelled_walk() {
        let v = MockVenue::start(1_000_000, 10).await;
        let b = backfill(&v);
        let (from, to) = (v.now() - 100_000, v.now());
        tokio::select! {
            _ = b.prints(A, from, to, true) => panic!("the walk must not end first"),
            () = async { while v.requests() < 4 { tokio::task::yield_now().await } } => {}
        }
        let h = b.prints(A, from, to, true).await.expect("history");
        assert_eq!((h.prints.len(), h.complete), (10_000, true));
        assert_eq!(v.requests(), 11 + 1, "only the page in flight is asked twice");
    }

    #[tokio::test]
    async fn should_stop_the_walk_on_a_refusal_until_retry_after() {
        for status in [429, 418] {
            let v = MockVenue::start(1_000_000, 10).await;
            let b = backfill(&v);
            let (from, to) = (v.now() - 100_000, v.now());
            v.refuse_after(3, status, Some("90"));
            let h = b.prints(A, from, to, true).await.expect("pages before the refusal");
            assert_eq!((h.prints.len(), h.complete), (2_999, false));
            assert_eq!(v.requests(), 4);

            v.recover();
            later(85).await;
            b.prints(A, from, to, true).await.expect("cached");
            let e = b.prints(B, from, to, true).await.expect_err("the other symbol waits too");
            assert!(matches!(&e, BackfillError::Held(h) if h.wait <= Duration::from_secs(5)), "{e}");
            assert_eq!(v.requests(), 4, "{status}: silence until Retry-After");

            later(5).await;
            let h = b.prints(A, from, to, true).await.expect("history");
            assert_eq!((h.prints.len(), h.complete), (10_000, true));
            assert_no_hole(&h);
        }
    }

    #[tokio::test]
    async fn should_yield_to_the_other_services_of_the_ip() {
        let v = MockVenue::start(1_000_000, 10).await;
        let b = backfill(&v);
        v.report_used(1_900);
        let h = b.prints(A, 0, v.now(), false).await.expect("one page");
        assert_eq!((h.prints.len(), h.complete), (999, false));
        assert_eq!(v.requests(), 1);
    }

    #[tokio::test]
    async fn should_reuse_a_recent_walk_and_then_ask_only_for_the_new_trades() {
        let v = MockVenue::start(1_000_000, 10).await;
        let b = backfill(&v);
        let window = 100_000;
        b.prints(A, v.now() - window, v.now(), false).await.expect("history");
        let walk = v.requests();
        for i in 1..=5 {
            later(2).await;
            v.trade_until(1_000_000 + i * 200);
            assert!(b.prints(A, v.now() - window, v.now() + 1, false).await.expect("history").complete);
        }
        assert_eq!(v.requests(), walk, "polls inside 30 s cost nothing");
        later(30).await;
        v.trade_until(1_000_000 + 2_500);
        let h = b.prints(A, v.now() - window, v.now() + 1, false).await.expect("history");
        assert_eq!(v.requests(), walk + 3, "2.5 pages of new trades");
        assert_eq!((h.prints.len(), h.complete), (10_001, true));
        assert_no_hole(&h);
    }

    #[tokio::test]
    async fn should_close_the_gap_up_to_the_live_prints() {
        let v = MockVenue::start(100_000, 10).await;
        let b = backfill(&v);
        b.prints(A, v.now() - 50_000, v.now() + 1, false).await.expect("history");
        let walk = v.requests();
        v.trade_until(101_000);
        let live = 1_005_000;
        later(3).await;
        let h = b.prints(A, live - 50_000, live, true).await.expect("history");
        assert_eq!((h.prints.last().map(|p| p.ts), h.complete), (Some(live - 10), true));
        assert_no_hole(&h);
        later(3_600).await;
        b.prints(A, live - 50_000, live, true).await.expect("history");
        assert_eq!(v.requests(), walk + 1, "one page, then never again");
    }

    #[tokio::test]
    async fn should_serve_no_history_that_ends_in_a_hole() {
        let v = MockVenue::start(1_000_000, 10).await;
        let b = backfill(&v);
        let (from, to) = (v.now() - 50_000, v.now() + 1);
        b.prints(A, from, to, false).await.expect("history");
        v.refuse_after(0, 429, None);
        later(45).await;
        let h = b.prints(A, from, to + 45_000, false).await.expect("a short gap, marked");
        assert!(!h.complete);
        later(30).await;
        let e = b.prints(A, from, to + 75_000, false).await.expect_err("too old");
        assert!(matches!(e, BackfillError::Held(_)), "{e}");
    }

    #[tokio::test]
    async fn should_show_the_newest_trades_first_after_a_long_break() {
        let v = MockVenue::start(100_000, 10).await;
        let b = backfill(&v);
        b.prints(A, 980_000, v.now(), false).await.expect("history");
        later(300).await;
        v.trade_until(130_000);
        let h = b.prints(A, 980_000, v.now() + 1, false).await.expect("history");
        assert!(!h.complete);
        assert_eq!(h.prints.last().map(|p| p.ts), Some(v.now()));
        assert_no_hole(&h);
        later(60).await;
        let h = b.prints(A, 980_000, v.now() + 1, false).await.expect("history");
        assert!(h.complete);
        assert_eq!(h.prints.first().map(|p| p.ts), Some(980_000), "joined with the first walk");
        assert_no_hole(&h);
    }

    #[tokio::test]
    async fn should_stop_at_the_trade_cap_and_keep_the_newest() {
        let v = MockVenue::start(1_000_000, 10).await;
        let b = backfill(&v);
        let to = v.now() + 1;
        for _ in 0..5 {
            b.prints(A, 0, to, false).await.expect("history");
            later(61).await;
        }
        let n = v.requests();
        let h = b.prints(A, 0, to, false).await.expect("history");
        assert_eq!((h.prints.len(), h.complete), (MAX_TRADES, false));
        assert_eq!(h.prints.last().map(|p| p.ts), Some(v.now()));
        assert_no_hole(&h);
        assert_eq!(v.requests(), n + 1, "no way back past the cap, only the newest page");
    }

    #[tokio::test]
    async fn should_forget_trades_older_than_the_longest_window() {
        let v = MockVenue::start(100_000, 1_000).await;
        let b = backfill(&v);
        let window = MAX_SPAN_MS;
        b.prints(A, v.now() - window, v.now() + 1, false).await.expect("history");
        later(600).await;
        v.trade_until(100_600);
        let before = v.requests();
        let to = v.now() + 1;
        let h = b.prints(A, to - window, to, false).await.expect("history");
        assert_eq!((h.prints.len(), h.complete), (14_400, true));
        let h = b.prints(A, to - window - 3_600_000, to, false).await.expect("history");
        assert!(!h.complete, "a window above the limit is marked");
        assert_eq!(v.requests(), before + 1);
        let c = b.cache();
        let first = c[A].seg.trades[0].1.ts;
        assert_eq!(first, v.now() - window, "exactly one trade before the window of this request");
    }

    #[tokio::test]
    async fn should_drop_the_least_used_symbol_when_the_cache_is_full() {
        let v = MockVenue::start(500, 10).await;
        let b = backfill(&v);
        for i in 0..CACHE_SYMBOLS {
            b.prints(&format!("S{i}"), 1_000, v.now(), false).await.expect("history");
        }
        b.prints("S0", 1_000, v.now(), false).await.expect("history");
        b.prints(A, 1_000, v.now(), false).await.expect("history");
        let c = b.cache();
        assert_eq!(c.len(), CACHE_SYMBOLS);
        assert!(c.contains_key("S0") && c.contains_key(A) && !c.contains_key("S1"));
    }

    #[tokio::test]
    async fn should_fail_when_the_venue_is_down_and_nothing_is_cached() {
        let v = MockVenue::start(100, 10).await;
        v.refuse_after(0, 500, None);
        let e = backfill(&v).prints(A, 0, 1_000, false).await.expect_err("down");
        assert!(e.to_string().contains("500"), "{e}");
    }
}
