//! Time source of the trading path (S3-B01, F-15).
//!
//! Live code reads the wall clock ([`SystemClock`], the default everywhere).
//! The backtest runs the same engine, router and paper venues on a paused
//! Tokio runtime and injects a [`TokioClock`], so `now()` follows the
//! simulated time that also drives every `tokio::time` timer and sleep.

use std::sync::Arc;

use chrono::{DateTime, Utc};

/// A source of the current UTC time.
pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

/// Shared handle to a [`Clock`].
pub type SharedClock = Arc<dyn Clock>;

/// The wall clock (`Utc::now()`): live behaviour.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// The wall clock as a [`SharedClock`].
#[must_use]
pub fn system() -> SharedClock {
    Arc::new(SystemClock)
}

/// UTC time derived from the Tokio clock: `start_utc` at `start`, then moving
/// with `tokio::time::Instant`. On a paused runtime (backtest) this is the
/// simulated time; on a normal runtime it moves with the wall clock.
#[derive(Debug, Clone, Copy)]
pub struct TokioClock {
    start_utc: DateTime<Utc>,
    start: tokio::time::Instant,
}

impl TokioClock {
    /// A clock that reads `start_utc` now. Must be called inside a Tokio
    /// runtime when time is paused (the paused clock belongs to the runtime).
    #[must_use]
    pub fn starting_at(start_utc: DateTime<Utc>) -> Self {
        Self { start_utc, start: tokio::time::Instant::now() }
    }

    /// The Tokio instant that corresponds to `at` (saturates at the start).
    #[must_use]
    pub fn instant_at(&self, at: DateTime<Utc>) -> tokio::time::Instant {
        let offset = (at - self.start_utc).to_std().unwrap_or_default();
        self.start + offset
    }
}

impl Clock for TokioClock {
    fn now(&self) -> DateTime<Utc> {
        let elapsed = tokio::time::Instant::now().saturating_duration_since(self.start);
        self.start_utc + chrono::Duration::from_std(elapsed).unwrap_or_else(|_| chrono::Duration::zero())
    }
}

/// `clock` in the closure form taken by [`crate::risk::RiskManager::with_clock`].
#[must_use]
pub fn as_fn(clock: &SharedClock) -> Arc<dyn Fn() -> DateTime<Utc> + Send + Sync> {
    let clock = Arc::clone(clock);
    Arc::new(move || clock.now())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t0() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-26T10:00:00Z").unwrap().with_timezone(&Utc)
    }

    #[test]
    fn should_track_wall_time_when_system_clock() {
        let before = Utc::now();
        let now = SystemClock.now();
        assert!(now >= before && now - before < chrono::Duration::seconds(1));
    }

    #[tokio::test(start_paused = true)]
    async fn should_follow_paused_tokio_time_when_tokio_clock() {
        let clock = TokioClock::starting_at(t0());
        assert_eq!(clock.now(), t0());
        tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
        assert_eq!(clock.now(), t0() + chrono::Duration::milliseconds(1_500));
    }

    #[tokio::test(start_paused = true)]
    async fn should_map_utc_to_instant_when_converting() {
        let clock = TokioClock::starting_at(t0());
        let at = t0() + chrono::Duration::seconds(30);
        tokio::time::sleep_until(clock.instant_at(at)).await;
        assert_eq!(clock.now(), at);
        // A time before the start saturates to the start instant.
        assert!(clock.instant_at(t0() - chrono::Duration::seconds(5)) <= tokio::time::Instant::now());
    }

    #[tokio::test(start_paused = true)]
    async fn should_expose_clock_as_closure_when_adapted() {
        let clock: SharedClock = Arc::new(TokioClock::starting_at(t0()));
        let f = as_fn(&clock);
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        assert_eq!(f(), t0() + chrono::Duration::seconds(2));
    }
}
