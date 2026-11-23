//! `fills` table repository (ТЗ §6.3).

use rust_decimal::Decimal;
use shared_core::types::Fill;
use sqlx::PgPool;

/// Inserts a batch of [`Fill`]s as a single multi-row `INSERT` inside a
/// transaction (ADR-005).
///
/// # Errors
/// Returns the underlying [`sqlx::Error`] if the transaction fails.
pub async fn insert_batch(pool: &PgPool, symbol: &str, fills: &[Fill]) -> Result<(), sqlx::Error> {
    if fills.is_empty() {
        return Ok(());
    }

    let mut tx = pool.begin().await?;

    let mut qb = sqlx::QueryBuilder::new(
        "INSERT INTO fills (fill_id, venue, side, size, price, fee, pnl, order_id, ts, symbol, mid_at_quote, mid_at_fill) ",
    );
    qb.push_values(fills, |mut b, fill| {
        let venue: &str = fill.venue.as_str();
        let side: &str = side_to_str(fill.side);
        let pnl: Option<Decimal> = fill.pnl;
        b.push_bind(&fill.fill_id)
            .push_bind(venue)
            .push_bind(side)
            .push_bind(fill.size)
            .push_bind(fill.price)
            .push_bind(fill.fee)
            .push_bind(pnl)
            .push_bind(&fill.order_id)
            .push_bind(fill.timestamp)
            .push_bind(symbol)
            .push_bind(fill.mid_at_quote)
            .push_bind(fill.mid_at_fill);
    });

    qb.build().execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

fn side_to_str(side: shared_core::types::Side) -> &'static str {
    match side {
        shared_core::types::Side::Buy => "BUY",
        shared_core::types::Side::Sell => "SELL",
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn side_to_str_matches_serde_rename() {
        assert_eq!(side_to_str(shared_core::types::Side::Buy), "BUY");
        assert_eq!(side_to_str(shared_core::types::Side::Sell), "SELL");
    }
}
