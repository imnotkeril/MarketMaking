//! REST weight budget of a Binance venue, one per process (S-04b, S-04c, REST-01).
//!
//! Binance counts request weight per IP and apart for USD-M and spot, and the
//! processes of this host share the IP: a ban would stop all of them. So every
//! request pays its [`weight`] to the [`VenueBudget`] of its venue before it is
//! sent. The process keeps to three quarters of the limit of the IP:
//!
//! 1. live data ([`VenueBudget::live`]: depth snapshots, resync) may use all of it;
//! 2. periodic calls ([`VenueBudget::poll`]: catalog, clock, open interest)
//!    leave a third to live data;
//! 3. history ([`RestBudget`]: trades, candles) leaves that third too, keeps to
//!    its own share, waits while a live request is on its way and stops when
//!    the whole IP gets close to the limit.
//!
//! A request without room is refused with a [`Hold`], never queued. A refusal of
//! the venue counts for the IP, not for the kind of request: whoever meets a
//! 429 / 418 / 403 stops all callers of that venue ([`VenuePause`]).
//!
//! Other processes are only seen through the used-weight header.

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use reqwest::header::{HeaderMap, RETRY_AFTER};
use tokio::sync::watch;
use tokio::time::{timeout, Instant};

/// Weight a minute Binance allows one IP (`REQUEST_WEIGHT` of `exchangeInfo`).
const USDM_IP_LIMIT: u32 = 2400;
const SPOT_IP_LIMIT: u32 = 6000;

/// Request weights of the calls the platform makes (Binance docs, read 2026-12-22).
pub mod weight {
    /// `/fapi/v1/time`
    pub const TIME: u32 = 1;
    /// `/fapi/v1/exchangeInfo`
    pub const EXCHANGE_INFO: u32 = 1;
    /// `/fapi/v1/fundingInfo`: no weight, but 500 requests in 5 minutes.
    pub const FUNDING_INFO: u32 = 0;
    /// `/fapi/v1/openInterest`
    pub const OPEN_INTEREST: u32 = 1;
    /// `/fapi/v1/ticker/24hr` without a symbol
    pub const TICKER_24H_ALL: u32 = 40;
    /// `/fapi/v1/ticker/bookTicker` without a symbol
    pub const BOOK_TICKER_ALL: u32 = 5;
    /// `/fapi/v1/depth?limit=1000`
    pub const DEPTH_1000: u32 = 20;
    /// `/fapi/v1/aggTrades`, any limit
    pub const AGG_TRADES: u32 = 20;
    /// Spot `/api/v3/depth?limit=1000`
    pub const SPOT_DEPTH_1000: u32 = 50;

    /// `/fapi/v1/klines`
    #[must_use]
    pub const fn klines(limit: u16) -> u32 {
        match limit {
            0..=99 => 1,
            100..=499 => 2,
            500..=1000 => 5,
            _ => 10,
        }
    }

    /// Spot `/api/v3/<endpoint>` as the connector calls it; `None` = not in this table.
    #[must_use]
    pub fn spot(endpoint: &str) -> Option<u32> {
        match endpoint {
            "time" => Some(1),
            "exchangeInfo" => Some(20),
            _ => None,
        }
    }
}

/// Weight a minute for history: a quarter of the IP's 2400.
pub const DEFAULT_PER_MIN: u32 = 600;
/// Largest budget the config may set: half of the IP's limit.
pub const MAX_PER_MIN: u32 = 1200;
/// Smallest budget that still lets one page of trades through in every tier.
pub const MIN_PER_MIN: u32 = 60;

const WINDOW: Duration = Duration::from_mins(1);
/// Longest wait of a history request for the live ones on their way.
const LIVE_WAIT: Duration = Duration::from_secs(2);
const IP_USED_HEADER: &str = "x-mbx-used-weight-1m";
/// Back-off without a `Retry-After`: the weight window for 429, the shortest
/// documented ban for 418 / 403. Doubled for each refusal in a row.
const BACKOFF_LIMIT: Duration = WINDOW;
const BACKOFF_BAN: Duration = Duration::from_mins(2);
const BACKOFF_MAX: Duration = Duration::from_hours(1);
/// Longest documented ban; a longer `Retry-After` is cut to it.
const RETRY_AFTER_MAX: Duration = Duration::from_hours(72);

/// Which history asks: each tier leaves a part of the share to the ones above it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Candles: may use all of it.
    Chart,
    /// The newest trades of a symbol: leave 1/6 to the chart.
    Recent,
    /// Older trades: leave 1/3, so a second symbol still gets its newest ones.
    Deep,
}

/// Why a request was refused, and when to ask again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("requests on hold for {} s: {why}", .wait.as_secs().max(1))]
pub struct Hold {
    pub wait: Duration,
    pub why: &'static str,
}

#[derive(Debug, Default)]
struct Refused {
    until: Option<Instant>,
    /// Refusals in a row; those that arrive during a pause were already on
    /// their way and count as one.
    strikes: u32,
}

/// The pause a venue asked for: nothing is sent to it until it ends.
#[derive(Debug, Default)]
pub struct VenuePause(Mutex<Refused>);

impl VenuePause {
    fn state(&self) -> MutexGuard<'_, Refused> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// # Errors
    /// [`Hold`]: the venue refused us and the pause is not over.
    pub fn check(&self) -> Result<(), Hold> {
        let now = Instant::now();
        match self.state().until {
            Some(until) if now < until => Err(Hold { wait: until - now, why: "the venue refused our requests" }),
            _ => Ok(()),
        }
    }

    /// Reads the venue's answer: 429 / 418 / 403 start a pause (`Retry-After`
    /// when sent), a success ends the row of refusals.
    pub fn observe(&self, status: u16, headers: &HeaderMap) {
        let now = Instant::now();
        let mut s = self.state();
        let running = s.until.filter(|t| now < *t);
        match status {
            429 | 418 | 403 => {
                if running.is_none() {
                    s.strikes = s.strikes.saturating_add(1);
                }
                let asked = headers.get(RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok());
                let base = if status == 429 { BACKOFF_LIMIT } else { BACKOFF_BAN };
                let pause = asked.map_or_else(
                    || (base * 2_u32.pow((s.strikes - 1).min(6))).min(BACKOFF_MAX),
                    |secs| Duration::from_secs(secs).clamp(Duration::from_secs(1), RETRY_AFTER_MAX),
                );
                let until = now + pause;
                if running.is_none_or(|t| t < until) {
                    tracing::warn!(status, pause_s = pause.as_secs(), "the venue refused our requests, REST paused");
                    s.until = Some(until);
                }
            }
            // an answer sent before a refusal must not clear it
            200..=299 if running.is_none() => s.strikes = 0,
            _ => {}
        }
    }
}

#[derive(Debug)]
struct Spent {
    at: Instant,
    weight: u32,
    history: bool,
}

#[derive(Debug, Default)]
struct State {
    /// Weight taken in the last minute, oldest first.
    spent: VecDeque<Spent>,
    /// History yields to the other users of the IP until then.
    yield_until: Option<Instant>,
}

/// What this process may ask of one venue: all its callers pay here.
#[derive(Debug)]
pub struct VenueBudget {
    /// Weight of any 60 s; the same figure for the whole IP stops history.
    per_min: u32,
    pause: VenuePause,
    state: Mutex<State>,
    /// Live requests on their way.
    live: watch::Sender<usize>,
}

/// The budget of Binance USD-M REST, one for the process.
#[must_use]
pub fn usdm() -> Arc<VenueBudget> {
    static BUDGET: LazyLock<Arc<VenueBudget>> = LazyLock::new(|| Arc::new(VenueBudget::new(USDM_IP_LIMIT)));
    BUDGET.clone()
}

/// The budget of Binance spot REST, one for the process.
#[must_use]
pub fn spot() -> Arc<VenueBudget> {
    static BUDGET: LazyLock<Arc<VenueBudget>> = LazyLock::new(|| Arc::new(VenueBudget::new(SPOT_IP_LIMIT)));
    BUDGET.clone()
}

/// Weight of a spot endpoint missing in [`weight::spot`]: a dear guess, and a warning.
const UNLISTED: u32 = 100;

/// What a GET of `url` costs and who is paid, when it goes to Binance spot.
#[must_use]
pub fn spot_call(url: &str) -> Option<(Arc<VenueBudget>, u32)> {
    let endpoint = url.strip_prefix("https://api.binance.com/api/v3/")?.split('?').next()?;
    let weight = weight::spot(endpoint).unwrap_or_else(|| {
        tracing::warn!(endpoint, "Binance spot endpoint without a known weight");
        UNLISTED
    });
    Some((spot(), weight))
}

/// A live request on its way: history waits until it is dropped.
#[derive(Debug)]
#[must_use = "history waits only as long as this is held"]
pub struct LivePass<'a>(&'a VenueBudget);

impl Drop for LivePass<'_> {
    fn drop(&mut self) {
        self.0.live.send_modify(|n| *n -= 1);
    }
}

impl VenueBudget {
    fn new(ip_limit: u32) -> Self {
        Self { per_min: ip_limit / 4 * 3, pause: VenuePause::default(), state: Mutex::default(), live: watch::Sender::new(0) }
    }

    /// A USD-M budget of its own: tests run in one process.
    #[cfg(test)]
    pub fn isolated() -> Arc<Self> {
        Arc::new(Self::new(USDM_IP_LIMIT))
    }

    /// Weight paid and still in the window.
    #[cfg(test)]
    pub fn spent(&self) -> u32 {
        self.state().spent.iter().map(|x| x.weight).sum()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The part that is not kept for live data.
    const fn shared(&self) -> u32 {
        self.per_min / 3 * 2
    }

    /// Pays for a live request about to be sent; hold the pass until it is answered.
    ///
    /// # Errors
    /// [`Hold`]: the request must not be sent.
    pub fn live(&self, weight: u32) -> Result<LivePass<'_>, Hold> {
        self.spend(weight, self.per_min, None)?;
        self.live.send_modify(|n| *n += 1);
        Ok(LivePass(self))
    }

    /// Pays for a periodic request about to be sent.
    ///
    /// # Errors
    /// [`Hold`]: the request must not be sent.
    pub fn poll(&self, weight: u32) -> Result<(), Hold> {
        self.spend(weight, self.shared(), None)
    }

    /// Whether the venue has us on hold; pays nothing.
    ///
    /// # Errors
    /// [`Hold`]: it has.
    pub fn check(&self) -> Result<(), Hold> {
        self.pause.check()
    }

    /// Takes `weight` while all callers together stay below `max` in any 60 s, wherever
    /// the venue's minute starts, and history below `share`; `None` = not history.
    fn spend(&self, weight: u32, max: u32, share: Option<u32>) -> Result<(), Hold> {
        self.pause.check()?;
        let now = Instant::now();
        let mut s = self.state();
        if let Some(until) = s.yield_until.filter(|t| share.is_some() && now < *t) {
            return Err(Hold { wait: until - now, why: "the host IP is close to the venue's limit" });
        }
        while s.spent.front().is_some_and(|x| now - x.at >= WINDOW) {
            s.spent.pop_front();
        }
        let wait = |max: u32, history: bool| {
            let mut spent = s.spent.iter().filter(|x| x.history || !history);
            let used: u32 = spent.clone().map(|x| x.weight).sum();
            (used + weight > max).then(|| spent.next().map_or(WINDOW, |x| WINDOW.saturating_sub(now - x.at)))
        };
        if let Some(wait) = wait(max, false).or_else(|| wait(share?, true)) {
            return Err(Hold { wait, why: "the weight budget of this minute is spent" });
        }
        s.spent.push_back(Spent { at: now, weight, history: share.is_some() });
        Ok(())
    }

    /// Reads the venue's answer: a refusal stops every caller, a success near
    /// the limit of the whole IP makes history alone wait a minute.
    pub fn observe(&self, status: u16, headers: &HeaderMap) {
        self.pause.observe(status, headers);
        let used: u32 = headers.get(IP_USED_HEADER).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
        if (200..=299).contains(&status) && used >= self.per_min {
            let was = self.state().yield_until.replace(Instant::now() + WINDOW);
            if was.is_none_or(|t| t <= Instant::now()) {
                tracing::warn!(used, "the host IP is close to the venue's limit, history requests wait a minute");
            }
        }
    }
}

/// The share of history in the budget of its venue.
#[derive(Debug)]
pub struct RestBudget {
    per_min: u32,
    venue: Arc<VenueBudget>,
}

#[cfg(test)]
impl Default for RestBudget {
    fn default() -> Self {
        Self::isolated(DEFAULT_PER_MIN)
    }
}

impl RestBudget {
    /// `per_min` of the USD-M budget of the process ([`usdm`]).
    #[must_use]
    pub fn new(per_min: u32) -> Self {
        Self::of(usdm(), per_min)
    }

    pub(super) const fn of(venue: Arc<VenueBudget>, per_min: u32) -> Self {
        Self { per_min, venue }
    }

    /// A share of a venue budget of its own: tests run in one process.
    #[cfg(test)]
    pub fn isolated(per_min: u32) -> Self {
        Self::of(VenueBudget::isolated(), per_min)
    }

    /// Pays for a history request about to be sent, after the live requests on
    /// their way are answered.
    ///
    /// # Errors
    /// [`Hold`]: the request must not be sent.
    pub async fn pay(&self, weight: u32, tier: Tier) -> Result<(), Hold> {
        let mut live = self.venue.live.subscribe();
        if timeout(LIVE_WAIT, live.wait_for(|n| *n == 0)).await.is_err() {
            return Err(Hold { wait: Duration::from_secs(1), why: "live data goes first" });
        }
        self.take(weight, tier)
    }

    /// [`Self::pay`] that does not look at live requests.
    pub(super) fn take(&self, weight: u32, tier: Tier) -> Result<(), Hold> {
        let keep = match tier {
            Tier::Chart => 0,
            Tier::Recent => self.per_min / 6,
            Tier::Deep => self.per_min / 3,
        };
        self.venue.spend(weight, self.venue.shared(), Some(self.per_min - keep))
    }

    /// [`VenueBudget::observe`] of the venue.
    pub fn observe(&self, status: u16, headers: &HeaderMap) {
        self.venue.observe(status, headers);
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::advance;

    use super::*;

    const PAGE: u32 = 20;

    fn headers(h: &[(&'static str, &str)]) -> HeaderMap {
        h.iter().map(|(k, v)| (reqwest::header::HeaderName::from_static(k), v.parse().expect("value"))).collect()
    }

    fn secs(b: &RestBudget) -> Option<u64> {
        b.take(1, Tier::Chart).err().map(|h| h.wait.as_secs())
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_every_rolling_minute_inside_the_budget() {
        let b = RestBudget::isolated(600);
        let t0 = Instant::now();
        let mut sent = Vec::new();
        for _ in 0..600 {
            if b.take(PAGE, Tier::Chart).is_ok() {
                sent.push(Instant::now() - t0);
            }
            advance(Duration::from_millis(500)).await;
        }
        assert_eq!(sent.len(), 150, "5 minutes x 30 pages");
        for (i, t) in sent.iter().enumerate() {
            let n = sent[i..].iter().take_while(|x| **x < *t + WINDOW).count();
            assert!(n <= 30, "{n} pages in the minute from {t:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_leave_room_for_the_chart_and_for_recent_trades() {
        let b = RestBudget::isolated(600);
        let n = |tier| std::iter::from_fn(|| b.take(PAGE, tier).ok()).count();
        assert_eq!(n(Tier::Deep), 20);
        assert_eq!(n(Tier::Recent), 5);
        assert_eq!(n(Tier::Chart), 5);
        let h = b.take(1, Tier::Chart).unwrap_err();
        assert_eq!(h.wait, WINDOW);
        assert_eq!(h.to_string(), "requests on hold for 60 s: the weight budget of this minute is spent");
    }

    #[tokio::test(start_paused = true)]
    async fn should_let_every_tier_through_at_the_smallest_budget() {
        for tier in [Tier::Chart, Tier::Recent, Tier::Deep] {
            assert!(RestBudget::isolated(MIN_PER_MIN).take(PAGE, tier).is_ok(), "{tier:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_pause_for_retry_after() {
        for status in [429, 418] {
            let b = RestBudget::default();
            b.observe(status, &headers(&[("retry-after", "137")]));
            assert_eq!(secs(&b), Some(137), "{status}");
            advance(Duration::from_secs(136)).await;
            assert_eq!(secs(&b), Some(1));
            advance(Duration::from_secs(1)).await;
            assert_eq!(secs(&b), None);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_double_the_pause_without_retry_after_until_a_success() {
        let b = RestBudget::default();
        for want in [60, 120, 240] {
            b.observe(429, &HeaderMap::new());
            assert_eq!(secs(&b), Some(want));
            advance(Duration::from_secs(want)).await;
            assert_eq!(secs(&b), None);
        }
        b.observe(200, &HeaderMap::new());
        b.observe(418, &headers(&[("retry-after", "soon")]));
        assert_eq!(secs(&b), Some(120), "unreadable header: the shortest ban");
        for _ in 0..40 {
            advance(BACKOFF_MAX).await;
            b.observe(418, &HeaderMap::new());
        }
        assert_eq!(secs(&b), Some(3600), "capped, no overflow");
    }

    #[tokio::test(start_paused = true)]
    async fn should_count_requests_refused_together_once() {
        let b = RestBudget::default();
        for _ in 0..20 {
            b.observe(429, &HeaderMap::new());
        }
        assert_eq!(secs(&b), Some(60), "20 polls were on their way when the limit hit");
        advance(Duration::from_mins(1)).await;
        b.observe(429, &HeaderMap::new());
        assert_eq!(secs(&b), Some(120));
    }

    #[tokio::test(start_paused = true)]
    async fn should_share_a_refusal_but_not_the_ip_ceiling() {
        let venue = VenueBudget::isolated();
        let b = RestBudget::of(venue.clone(), 600);
        venue.observe(200, &headers(&[(IP_USED_HEADER, "2000")]));
        assert_eq!(secs(&b), Some(60), "seen by the connector, obeyed by history");
        assert!(venue.live(20).is_ok() && venue.poll(1).is_ok(), "history yields, the order book does not");
        venue.observe(418, &headers(&[("retry-after", "300")]));
        assert_eq!(secs(&b), Some(300), "history sees what the connector met");
        assert_eq!(venue.live(20).unwrap_err().wait.as_secs(), 300);
        assert_eq!(venue.poll(1).unwrap_err().wait.as_secs(), 300);
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_a_third_for_live_data_and_all_callers_inside_the_budget() {
        let venue = VenueBudget::isolated();
        let b = RestBudget::of(venue.clone(), MAX_PER_MIN);
        let n = |f: &dyn Fn() -> bool| std::iter::from_fn(|| f().then_some(())).count();
        assert_eq!(n(&|| venue.poll(40).is_ok()), 30, "1200 of 1800");
        assert!(b.take(PAGE, Tier::Chart).is_err(), "history is inside the same 1200");
        advance(Duration::from_secs(10)).await;
        assert_eq!(n(&|| venue.live(20).is_ok()), 30, "the other 600");
        assert_eq!(venue.live(20).unwrap_err().wait, Duration::from_secs(50));
        advance(Duration::from_secs(50)).await;
        assert_eq!(n(&|| b.take(PAGE, Tier::Chart).is_ok()), 30, "600 live + 600 history");
    }

    #[tokio::test(start_paused = true)]
    async fn should_make_history_wait_for_live_requests_but_not_forever() {
        let venue = VenueBudget::isolated();
        let b = RestBudget::of(venue.clone(), 600);
        let t0 = Instant::now();
        let live = async {
            let _pass = venue.live(20).expect("pass");
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        let ((), paid) = tokio::join!(live, b.pay(PAGE, Tier::Deep));
        assert_eq!((paid, t0.elapsed()), (Ok(()), Duration::from_secs(1)));

        let _pass = venue.live(20).expect("pass");
        let h = b.pay(PAGE, Tier::Chart).await.unwrap_err();
        assert_eq!((h.why, t0.elapsed()), ("live data goes first", Duration::from_secs(1) + LIVE_WAIT));
    }

    #[test]
    fn should_charge_spot_calls_to_a_budget_of_their_own() {
        let cost = |url: &str| spot_call(url).map(|(b, w)| (Arc::ptr_eq(&b, &spot()), w));
        assert_eq!(cost("https://api.binance.com/api/v3/time"), Some((true, 1)));
        assert_eq!(cost("https://api.binance.com/api/v3/exchangeInfo?showPermissionSets=false"), Some((true, 20)));
        assert_eq!(cost("https://api.binance.com/api/v3/avgPrice?symbol=X"), Some((true, UNLISTED)));
        for other in ["https://fapi.binance.com/fapi/v1/time", "https://api.mexc.com/api/v3/time", "http://127.0.0.1:1/time"] {
            assert_eq!(cost(other), None, "{other}");
        }
        assert!(!Arc::ptr_eq(&spot(), &usdm()));
        assert_eq!((spot().per_min, usdm().per_min), (4500, 1800));
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_the_longest_pause() {
        let b = RestBudget::default();
        b.observe(418, &headers(&[("retry-after", "300")]));
        b.observe(429, &headers(&[("retry-after", "5")]));
        b.observe(200, &HeaderMap::new());
        assert_eq!(secs(&b), Some(300));
        b.observe(418, &headers(&[("retry-after", "18446744073709551615")]));
        assert_eq!(secs(&b), Some(RETRY_AFTER_MAX.as_secs()));
    }

    #[tokio::test(start_paused = true)]
    async fn should_yield_when_the_whole_ip_is_close_to_the_limit() {
        let b = RestBudget::default();
        b.observe(200, &headers(&[(IP_USED_HEADER, "1799")]));
        assert_eq!(secs(&b), None);
        b.observe(200, &headers(&[(IP_USED_HEADER, "1800")]));
        assert_eq!(secs(&b), Some(60));
    }

    #[tokio::test(start_paused = true)]
    async fn should_not_pause_for_other_errors() {
        let b = RestBudget::default();
        for status in [400, 500, 503] {
            b.observe(status, &headers(&[("retry-after", "60")]));
        }
        assert_eq!(secs(&b), None);
    }
}
