//! `quotes_sent` table repository (ТЗ §6.3).

use shared_core::types::{Quote, RegimeState};
use sqlx::PgPool;

/// Inserts a batch of [`Quote`]s as a single multi-row `INSERT` inside a
/// transaction (ADR-005).
///
/// `regime` is the most recently observed [`RegimeState`] (the `quotes_sent`
/// table has a `regime` column but [`Quote`] does not carry regime); `None`
/// is written as `"UNKNOWN"`.
///
/// # Errors
/// Returns the underlying [`sqlx::Error`] if the transaction fails.
pub async fn insert_batch(
    pool: &PgPool,
    symbol: &str,
    quotes: &[Quote],
    regime: Option<&RegimeState>,
) -> Result<(), sqlx::Error> {
    if quotes.is_empty() {
        return Ok(());
    }

    let regime_str = regime.map_or("UNKNOWN", |r| regime_to_str(r.regime));

    let mut tx = pool.begin().await?;

    let mut qb = sqlx::QueryBuilder::new(
        "INSERT INTO quotes_sent (venue, bid, ask, bid_size, ask_size, skew_bps, regime, ts, symbol) ",
    );
    qb.push_values(quotes, |mut b, quote| {
        b.push_bind(quote.venue.as_str())
            .push_bind(quote.bid)
            .push_bind(quote.ask)
            .push_bind(quote.bid_size)
            .push_bind(quote.ask_size)
            .push_bind(rust_decimal::Decimal::try_from(quote.skew_bps).unwrap_or_default())
            .push_bind(regime_str)
            .push_bind(quote.timestamp)
            .push_bind(symbol);
    });

    qb.build().execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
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
    fn regime_to_str_matches_display() {
        assert_eq!(
            regime_to_str(shared_core::types::Regime::Ranging),
            shared_core::types::Regime::Ranging.to_string()
        );
    }
}
