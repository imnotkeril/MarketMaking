//! Footprint history for symbols the platform does not record: public
//! Binance USD-M `/fapi/v1/aggTrades` (no keys), walked backwards by trade id
//! from the newest trade until the window start, with a page cap per request
//! (each page = 1000 aggregated trades, request weight 20) and a small per
//! symbol cache so the 2 s footprint tail and the profile reuse one fetch.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::time::Duration;

use serde::Deserialize;

use crate::platform::indicators::Print;

const REST: &str = "https://fapi.binance.com";
/// Trades per page (venue maximum).
const PAGE: u64 = 1000;
/// Pages per backfill: 60 x weight 20 = 1200 of the venue's 2400 per minute.
pub const MAX_PAGES: usize = 60;
/// Longest window a backfill serves.
pub const MAX_SPAN_MS: i64 = 4 * 3_600_000;
/// Symbols kept in the cache.
const CACHE_SYMBOLS: usize = 6;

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

/// Walks pages backwards from the newest trade (`page(None)`) by id until a
/// trade older than `from` or `max_pages`; keeps trades in `[from, to)`,
/// oldest first. The bool is true when the walk reached `from`.
///
/// # Errors
/// The first page's error; a later error stops the walk with what it has.
pub async fn walk<F, Fut>(mut page: F, from: i64, to: i64, max_pages: usize) -> Result<(Vec<Print>, bool), String>
where
    F: FnMut(Option<u64>) -> Fut,
    Fut: Future<Output = Result<Vec<AggTrade>, String>>,
{
    let mut chunks: Vec<Vec<AggTrade>> = Vec::new();
    let mut from_id: Option<u64> = None;
    let mut reached = false;
    for i in 0..max_pages {
        let rows = match page(from_id).await {
            Ok(r) => r,
            Err(e) if i == 0 => return Err(e),
            Err(_) => break,
        };
        let Some(first) = rows.first().cloned() else {
            reached = true;
            break;
        };
        let from_start = from_id == Some(0);
        chunks.push(rows);
        if first.t < from || from_start || first.a == 0 {
            reached = true;
            break;
        }
        // near id 0 the page overlaps the previous one: deduplicated below
        from_id = Some(first.a.saturating_sub(PAGE));
    }
    let mut out: Vec<Print> = Vec::new();
    let mut last_id: Option<u64> = None;
    for rows in chunks.iter().rev() {
        for r in rows {
            if last_id.is_some_and(|l| r.a <= l) {
                continue;
            }
            last_id = Some(r.a);
            if r.t >= from && r.t < to {
                if let Some(p) = r.print() {
                    out.push(p);
                }
            }
        }
    }
    Ok((out, reached))
}

#[derive(Debug, Clone)]
struct Filled {
    from: i64,
    to: i64,
    prints: Vec<Print>,
}

/// REST backfill with a per-symbol cache; one fetch at a time.
pub struct Backfill {
    http: reqwest::Client,
    cache: std::sync::Mutex<HashMap<String, Filled>>,
    order: std::sync::Mutex<VecDeque<String>>,
    gate: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for Backfill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Backfill")
    }
}

impl Backfill {
    /// Own HTTP client, 8 s timeout.
    ///
    /// # Errors
    /// If the HTTP client cannot be built.
    pub fn new() -> Result<Self, String> {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(8)).build().map_err(|e| e.to_string())?;
        Ok(Self { http, cache: std::sync::Mutex::default(), order: std::sync::Mutex::default(), gate: tokio::sync::Mutex::new(()) })
    }

    fn cached(&self, symbol: &str, from: i64, to: i64) -> Option<Vec<Print>> {
        let c = self.cache.lock().ok()?;
        let f = c.get(symbol)?;
        (f.from <= from && f.to >= to).then(|| f.prints.iter().filter(|p| p.ts >= from && p.ts < to).copied().collect())
    }

    async fn page(&self, symbol: &str, from_id: Option<u64>) -> Result<Vec<AggTrade>, String> {
        let mut q: Vec<(&str, String)> = vec![("symbol", symbol.to_string()), ("limit", PAGE.to_string())];
        if let Some(id) = from_id {
            q.push(("fromId", id.to_string()));
        }
        let resp = self.http.get(format!("{REST}/fapi/v1/aggTrades")).query(&q).send().await.map_err(|e| format!("aggTrades: {e}"))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("aggTrades: venue answered {status}"));
        }
        resp.json().await.map_err(|e| format!("aggTrades: {e}"))
    }

    /// Prints of `symbol` in `[from, to)` (window capped to the last [`MAX_SPAN_MS`]).
    /// A capped walk is cached as covering the request, so it is not repeated.
    ///
    /// # Errors
    /// Transport / venue error on the first page.
    pub async fn prints(&self, symbol: &str, from: i64, to: i64) -> Result<Vec<Print>, String> {
        let from = from.max(to - MAX_SPAN_MS);
        if let Some(v) = self.cached(symbol, from, to) {
            return Ok(v);
        }
        let _one = self.gate.lock().await;
        if let Some(v) = self.cached(symbol, from, to) {
            return Ok(v);
        }
        let (prints, _reached) = walk(|id| self.page(symbol, id), from, to, MAX_PAGES).await?;
        if let (Ok(mut c), Ok(mut o)) = (self.cache.lock(), self.order.lock()) {
            if !c.contains_key(symbol) {
                o.push_back(symbol.to_string());
                while o.len() > CACHE_SYMBOLS {
                    if let Some(old) = o.pop_front() {
                        c.remove(&old);
                    }
                }
            }
            c.insert(symbol.to_string(), Filled { from, to, prints: prints.clone() });
        }
        Ok(prints)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(a: u64, ts: i64) -> AggTrade {
        AggTrade { a, p: "100.5".into(), q: "2".into(), t: ts, m: a.is_multiple_of(2) }
    }

    /// Ids 1..=n, one trade per 10 ms; pages of 1000 like the venue.
    fn venue(n: u64) -> impl FnMut(Option<u64>) -> std::future::Ready<Result<Vec<AggTrade>, String>> {
        move |from_id| {
            let start = from_id.unwrap_or(n.saturating_sub(PAGE - 1)).max(1);
            let end = (start + PAGE - 1).min(n);
            #[allow(clippy::cast_possible_wrap)]
            std::future::ready(Ok((start..=end).map(|a| t(a, a as i64 * 10)).collect()))
        }
    }

    #[tokio::test]
    async fn should_walk_back_to_the_window_start_in_order_without_duplicates() {
        let (v, reached) = walk(venue(3500), 5_000, 30_000, 10).await.expect("walk");
        assert!(reached);
        assert_eq!(v.first().map(|p| p.ts), Some(5_000));
        assert_eq!(v.last().map(|p| p.ts), Some(29_990));
        assert_eq!(v.len(), 2500);
        assert!(v.windows(2).all(|w| w[0].ts < w[1].ts), "sorted, no duplicates");
        assert!(!v[0].buy, "id 500: buyer maker -> sell aggressor");
    }

    #[tokio::test]
    async fn should_stop_at_the_page_cap_and_at_trade_zero() {
        let (v, reached) = walk(venue(10_000), 0, i64::MAX, 3).await.expect("walk");
        assert!(!reached);
        assert_eq!(v.len(), 3000, "newest 3 pages");
        assert_eq!(v.last().map(|p| p.ts), Some(100_000));
        let (all, reached) = walk(venue(1500), 0, i64::MAX, 10).await.expect("walk");
        assert!(reached);
        assert_eq!(all.len(), 1500);
    }

    #[tokio::test]
    async fn should_fail_only_on_the_first_page() {
        let r = walk(|_| std::future::ready(Err::<Vec<AggTrade>, _>("down".to_string())), 0, 1, 3).await;
        assert!(r.is_err());
    }
}
