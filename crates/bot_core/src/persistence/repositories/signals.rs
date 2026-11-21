//! `signals` table repository (ТЗ §6.3).

use rust_decimal::Decimal;
use shared_core::types::{RegimeState, SignalState};
use sqlx::PgPool;

/// Inserts a batch of `(SignalState, Option<RegimeState>)` rows as a single
/// multi-row `INSERT` inside a transaction (ADR-005).
///
/// All numeric fields are stored as `NUMERIC` (nullable); `f64` -> `Decimal`
/// conversion failures (NaN/infinite) are written as `NULL`.
///
/// # Errors
/// Returns the underlying [`sqlx::Error`] if the transaction fails.
pub async fn insert_batch(
    pool: &PgPool,
    symbol: &str,
    rows: &[(SignalState, Option<RegimeState>)],
) -> Result<(), sqlx::Error> {
    if rows.is_empty() {
        return Ok(());
    }

    let mut tx = pool.begin().await?;

    let mut qb = sqlx::QueryBuilder::new(
        "INSERT INTO signals (cum_delta, ofi, momentum, vol_accel, spread_bps, regime, confidence, ts, symbol) ",
    );
    qb.push_values(rows, |mut b, (signal, regime)| {
        let regime_str: Option<&str> = regime.as_ref().map(|r| regime_to_str(r.regime));
        let confidence: Option<Decimal> = regime.as_ref().and_then(|r| f64_to_decimal(r.confidence));

        b.push_bind(f64_to_decimal(signal.cum_delta))
            .push_bind(f64_to_decimal(signal.ofi))
            .push_bind(f64_to_decimal(signal.momentum))
            .push_bind(f64_to_decimal(signal.vol_accel))
            .push_bind(f64_to_decimal(signal.spread_bps))
            .push_bind(regime_str)
            .push_bind(confidence)
            .push_bind(signal.timestamp)
            .push_bind(symbol);
    });

    qb.build().execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Converts `f64` to `Decimal`, returning `None` for NaN/infinite values
/// (written as SQL `NULL`) since `signals` columns are nullable.
fn f64_to_decimal(value: f64) -> Option<Decimal> {
    Decimal::try_from(value).ok()
}

fn regime_to_str(regime: shared_core::types::Regime) -> &'static str {
    match regime {
        shared_core::types::Regime::Ranging => "RANGING",
        shared_core::types::Regime::Trending => "TRENDING",
        shared_core::types::Regime::Chaotic => "CHAOTIC",
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn f64_to_decimal_handles_nan() {
        assert!(f64_to_decimal(f64::NAN).is_none());
        assert!(f64_to_decimal(1.5).is_some());
    }
}
