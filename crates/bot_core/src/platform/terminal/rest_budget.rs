//! REST weight budget of the terminal's history requests (S-04b) and the pause
//! after a refusal, which the Binance USD-M connector shares (S-04c).
//!
//! Binance counts request weight per IP (2400 a minute on USD-M), and the
//! terminal shares that IP with the recorder and the bots: an IP ban would stop
//! all of them. History is the least important user of it, so every history
//! request takes its weight here first and is refused, never queued, when the
//! budget is spent, when the venue asked to back off (429 / 418 / 403), or when
//! the whole IP gets close to the limit.
//!
//! A refusal counts for the IP, not for the kind of request, so the process has
//! one [`VenuePause`]: whoever meets a 429 / 418 / 403 stops history, depth
//! snapshots and open-interest polls alike.

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use reqwest::header::{HeaderMap, RETRY_AFTER};
use tokio::time::Instant;

/// Weight a minute for history: a quarter of the IP's 2400.
pub const DEFAULT_PER_MIN: u32 = 600;
/// Largest budget the config may set: half of the IP's limit.
pub const MAX_PER_MIN: u32 = 1200;
/// Smallest budget that still lets one page of trades through in every tier.
pub const MIN_PER_MIN: u32 = 60;

const WINDOW: Duration = Duration::from_mins(1);
/// Weight of the whole IP (all services) above which history waits a minute.
const IP_CEILING: u32 = 1800;
const IP_USED_HEADER: &str = "x-mbx-used-weight-1m";
/// Back-off without a `Retry-After`: the weight window for 429, the shortest
/// documented ban for 418 / 403. Doubled for each refusal in a row.
const BACKOFF_LIMIT: Duration = WINDOW;
const BACKOFF_BAN: Duration = Duration::from_mins(2);
const BACKOFF_MAX: Duration = Duration::from_hours(1);
/// Longest documented ban; a longer `Retry-After` is cut to it.
const RETRY_AFTER_MAX: Duration = Duration::from_hours(72);

/// Who asks: each tier leaves a part of the budget to the ones above it.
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

/// The pause of Binance USD-M REST, one for the process.
#[must_use]
pub fn usdm_pause() -> Arc<VenuePause> {
    static PAUSE: LazyLock<Arc<VenuePause>> = LazyLock::new(Arc::default);
    PAUSE.clone()
}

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

#[derive(Debug, Default)]
struct State {
    /// Weight taken in the last minute, oldest first.
    spent: VecDeque<(Instant, u32)>,
    /// History yields to the other users of the IP until then.
    yield_until: Option<Instant>,
}

/// One budget for all history requests of the process.
#[derive(Debug)]
pub struct RestBudget {
    per_min: u32,
    pause: Arc<VenuePause>,
    state: Mutex<State>,
}

#[cfg(test)]
impl Default for RestBudget {
    fn default() -> Self {
        Self::isolated(DEFAULT_PER_MIN)
    }
}

impl RestBudget {
    /// A budget that stops on the pause of the whole process ([`usdm_pause`]).
    #[must_use]
    pub fn new(per_min: u32) -> Self {
        Self::with_pause(per_min, usdm_pause())
    }

    fn with_pause(per_min: u32, pause: Arc<VenuePause>) -> Self {
        Self { per_min, pause, state: Mutex::default() }
    }

    /// A budget with its own pause: tests run in one process.
    #[cfg(test)]
    pub fn isolated(per_min: u32) -> Self {
        Self::with_pause(per_min, Arc::default())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes `weight` for a request about to be sent. The sum of any 60 s stays
    /// inside the budget, wherever the venue's minute starts.
    ///
    /// # Errors
    /// [`Hold`]: the request must not be sent.
    pub fn take(&self, weight: u32, tier: Tier) -> Result<(), Hold> {
        self.pause.check()?;
        let now = Instant::now();
        let mut s = self.state();
        if let Some(until) = s.yield_until.filter(|t| now < *t) {
            return Err(Hold { wait: until - now, why: "the host IP is close to the venue's limit" });
        }
        while s.spent.front().is_some_and(|(t, _)| now - *t >= WINDOW) {
            s.spent.pop_front();
        }
        let keep = match tier {
            Tier::Chart => 0,
            Tier::Recent => self.per_min / 6,
            Tier::Deep => self.per_min / 3,
        };
        let used: u32 = s.spent.iter().map(|(_, w)| w).sum();
        if used + weight + keep > self.per_min {
            let wait = s.spent.front().map_or(WINDOW, |(t, _)| WINDOW.saturating_sub(now - *t));
            return Err(Hold { wait, why: "the weight budget of this minute is spent" });
        }
        s.spent.push_back((now, weight));
        Ok(())
    }

    /// Reads the venue's answer: a refusal starts the common pause, a success
    /// near the limit of the whole IP makes history alone wait a minute.
    pub fn observe(&self, status: u16, headers: &HeaderMap) {
        self.pause.observe(status, headers);
        let used: u32 = headers.get(IP_USED_HEADER).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
        if (200..=299).contains(&status) && used >= IP_CEILING {
            tracing::warn!(used, "the host IP is close to the venue's limit, history requests wait a minute");
            self.state().yield_until = Some(Instant::now() + WINDOW);
        }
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
        let pause = Arc::new(VenuePause::default());
        let b = RestBudget::with_pause(600, pause.clone());
        b.observe(200, &headers(&[(IP_USED_HEADER, "2000")]));
        assert_eq!(secs(&b), Some(60));
        assert_eq!(pause.check(), Ok(()), "history yields, the order book does not");
        pause.observe(418, &headers(&[("retry-after", "300")]));
        assert_eq!(secs(&b), Some(300), "history sees what the connector met");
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
