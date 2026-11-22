//! `risk_state` table repository (R-22): one row per symbol holding the
//! daily-loss / drawdown baselines, written by the risk publisher and read on
//! restart and on clear-kill resume.

use std::time::{Duration, Instant};

use sqlx::{PgPool, Row};

use crate::risk::manager::RiskBaselines;

/// The stored baselines for `symbol`, if any.
///
/// # Errors
/// Returns the underlying [`sqlx::Error`] if the query fails.
pub async fn load(pool: &PgPool, symbol: &str) -> Result<Option<RiskBaselines>, sqlx::Error> {
    let row = sqlx::query("SELECT day, day_start_equity, peak_equity, capital_usd FROM risk_state WHERE symbol = $1")
        .bind(symbol)
        .fetch_optional(pool)
        .await?;
    row.map(|r| {
        Ok(RiskBaselines {
            day: r.try_get("day")?,
            day_start_equity: r.try_get("day_start_equity")?,
            peak_equity: r.try_get("peak_equity")?,
            capital_usd: r.try_get("capital_usd")?,
        })
    })
    .transpose()
}

/// Minimum gap between two writes that only move the peak.
pub const PEAK_WRITE_INTERVAL: Duration = Duration::from_secs(5);

/// Decides when the publisher writes the baselines: at once when the day or
/// the day start changes (or after a failed write), at most every
/// [`PEAK_WRITE_INTERVAL`] for a moving peak, never when nothing changed.
#[derive(Debug, Default)]
pub struct WriteThrottle {
    last: Option<(RiskBaselines, Instant)>,
}

impl WriteThrottle {
    /// `true` if `b` should be written now; records it as written.
    pub fn due(&mut self, b: &RiskBaselines, now: Instant) -> bool {
        let due = match &self.last {
            None => true,
            Some((last, at)) => {
                last.day != b.day
                    || last.day_start_equity != b.day_start_equity
                    || last.capital_usd != b.capital_usd
                    || (last != b && now.duration_since(*at) >= PEAK_WRITE_INTERVAL)
            }
        };
        if due {
            self.last = Some((*b, now));
        }
        due
    }

    /// Forgets the last write (it failed): the next call is due.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// Upserts the baselines for `symbol`.
///
/// # Errors
/// Returns the underlying [`sqlx::Error`] if the write fails.
pub async fn save(pool: &PgPool, symbol: &str, b: &RiskBaselines) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO risk_state (symbol, day, day_start_equity, peak_equity, capital_usd, updated_at) \
         VALUES ($1, $2, $3, $4, $5, now()) \
         ON CONFLICT (symbol) DO UPDATE SET day = EXCLUDED.day, day_start_equity = EXCLUDED.day_start_equity, \
         peak_equity = EXCLUDED.peak_equity, capital_usd = EXCLUDED.capital_usd, updated_at = now()",
    )
    .bind(symbol)
    .bind(b.day)
    .bind(b.day_start_equity)
    .bind(b.peak_equity)
    .bind(b.capital_usd)
    .execute(pool)
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use rust_decimal_macros::dec;

    use super::*;

    fn b(day: u32, start: rust_decimal::Decimal, peak: rust_decimal::Decimal) -> RiskBaselines {
        RiskBaselines {
            day: NaiveDate::from_ymd_opt(2026, 11, day).unwrap(),
            day_start_equity: start,
            peak_equity: peak,
            capital_usd: dec!(10000),
        }
    }

    #[test]
    fn should_write_first_and_on_day_change_at_once() {
        let mut t = WriteThrottle::default();
        let t0 = Instant::now();
        assert!(t.due(&b(20, dec!(10000), dec!(10000)), t0));
        assert!(!t.due(&b(20, dec!(10000), dec!(10000)), t0 + Duration::from_mins(1)), "unchanged");
        assert!(t.due(&b(21, dec!(9900), dec!(10000)), t0 + Duration::from_millis(10)), "rollover");
    }

    #[test]
    fn should_throttle_a_moving_peak() {
        let mut t = WriteThrottle::default();
        let t0 = Instant::now();
        assert!(t.due(&b(20, dec!(10000), dec!(10000)), t0));
        assert!(!t.due(&b(20, dec!(10000), dec!(10010)), t0 + Duration::from_secs(1)));
        assert!(t.due(&b(20, dec!(10000), dec!(10020)), t0 + PEAK_WRITE_INTERVAL));
    }

    #[test]
    fn should_retry_at_once_after_reset() {
        let mut t = WriteThrottle::default();
        let t0 = Instant::now();
        assert!(t.due(&b(20, dec!(10000), dec!(10000)), t0));
        t.reset();
        assert!(t.due(&b(20, dec!(10000), dec!(10000)), t0));
    }
}
