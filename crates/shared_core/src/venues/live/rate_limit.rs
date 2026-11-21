//! Token-bucket rate limiter for live venue order entry (§7.2).
//!
//! Each venue gets one limiter per action class (orders, cancels) sized to the
//! published limits:
//!
//! | Venue    | Orders/s | Cancels/s |
//! |----------|----------|-----------|
//! | Binance  | 10       | 10        |
//! | Coinbase | 30       | 30        |
//! | Kraken   | 1        | 1         |
//!
//! The bucket refills continuously at `refill_per_sec` up to `capacity`
//! (the burst allowance). [`RateLimiter::acquire`] resolves immediately if a
//! token is available, otherwise sleeps until one refills — this is the
//! "proactive backoff before hitting limits" required by §7.2.

use std::time::Duration;

use tokio::sync::Mutex;
use tokio::time::Instant;

/// A continuously-refilling token bucket. Cheap to clone-share behind an
/// `Arc`; all mutable state is behind a single async `Mutex` (order entry is
/// not the R-03 quoting hot path, so a mutex here is fine).
#[derive(Debug)]
pub struct RateLimiter {
    capacity: f64,
    refill_per_sec: f64,
    state: Mutex<BucketState>,
}

#[derive(Debug)]
struct BucketState {
    tokens: f64,
    last_refill: Instant,
}

/// Pure refill computation, split out for unit testing without a clock:
/// returns the token count after `elapsed_secs` of refill, capped at
/// `capacity`.
#[must_use]
fn refilled(tokens: f64, elapsed_secs: f64, refill_per_sec: f64, capacity: f64) -> f64 {
    (tokens + elapsed_secs * refill_per_sec).min(capacity)
}

impl RateLimiter {
    /// Creates a limiter that sustains `per_sec` operations per second with a
    /// burst capacity of `per_sec` (one second of headroom). Starts full.
    #[must_use]
    pub fn per_second(per_sec: f64) -> Self {
        Self::new(per_sec.max(1.0), per_sec)
    }

    /// Creates a limiter with an explicit `capacity` (burst) and
    /// `refill_per_sec` (sustained rate). Starts full.
    #[must_use]
    pub fn new(capacity: f64, refill_per_sec: f64) -> Self {
        Self {
            capacity,
            refill_per_sec,
            state: Mutex::new(BucketState {
                tokens: capacity,
                last_refill: Instant::now(),
            }),
        }
    }

    /// Waits until a token is available, consuming it. Resolves immediately
    /// when the bucket is non-empty. Never returns an error — it only ever
    /// delays.
    pub async fn acquire(&self) {
        loop {
            let wait = {
                let mut state = self.state.lock().await;
                let now = Instant::now();
                let elapsed = now.duration_since(state.last_refill).as_secs_f64();
                state.tokens = refilled(state.tokens, elapsed, self.refill_per_sec, self.capacity);
                state.last_refill = now;

                if state.tokens >= 1.0 {
                    state.tokens -= 1.0;
                    return;
                }
                // Time until the next whole token refills.
                let deficit = 1.0 - state.tokens;
                Duration::from_secs_f64(deficit / self.refill_per_sec)
            };
            // Sleep with the lock released so other callers can also refill.
            tokio::time::sleep(wait).await;
        }
    }

    /// Tries to consume a token without waiting. Returns `true` if one was
    /// available (and consumed), `false` otherwise.
    pub async fn try_acquire(&self) -> bool {
        let mut state = self.state.lock().await;
        let now = Instant::now();
        let elapsed = now.duration_since(state.last_refill).as_secs_f64();
        state.tokens = refilled(state.tokens, elapsed, self.refill_per_sec, self.capacity);
        state.last_refill = now;

        if state.tokens >= 1.0 {
            state.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn refill_accumulates_and_caps_at_capacity() {
        // 10/s, start empty, 0.5s elapsed -> +5 tokens.
        assert!((refilled(0.0, 0.5, 10.0, 10.0) - 5.0).abs() < 1e-9);
        // Caps at capacity even after a long idle.
        assert!((refilled(8.0, 100.0, 10.0, 10.0) - 10.0).abs() < 1e-9);
        // No time elapsed -> unchanged.
        assert!((refilled(3.0, 0.0, 10.0, 10.0) - 3.0).abs() < 1e-9);
    }

    #[tokio::test]
    async fn full_bucket_acquires_without_delay() {
        let rl = RateLimiter::per_second(10.0);
        // 10 immediate acquisitions from a full bucket.
        for _ in 0..10 {
            assert!(rl.try_acquire().await);
        }
        // 11th should fail (bucket drained, no time to refill).
        assert!(!rl.try_acquire().await);
    }

    #[tokio::test(start_paused = true)]
    async fn acquire_waits_for_refill_then_succeeds() {
        let rl = RateLimiter::new(1.0, 1.0); // 1/s, capacity 1
        rl.acquire().await; // drains the single token immediately

        // Next acquire must wait ~1s for a refill; with paused time the
        // runtime auto-advances past the sleep.
        rl.acquire().await;
    }
}
