//! `pnl_snapshots` table repository (equity curve for `GET /api/history/pnl`).

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;

/// One sampled P&L / position point.
#[derive(Debug, Clone)]
pub struct PnlSnapshotRow {
    pub ts: DateTime<Utc>,
    pub realized: Decimal,
    pub unrealized: Decimal,
    pub fees: Decimal,
    pub net: Decimal,
    pub position: Decimal,
}

/// Inserts a batch of snapshots in a single multi-row `INSERT`.
///
/// # Errors
/// Returns the underlying [`sqlx::Error`] if the transaction fails.
pub async fn insert_batch(pool: &PgPool, symbol: &str, rows: &[PnlSnapshotRow]) -> Result<(), sqlx::Error> {
    if rows.is_empty() {
        return Ok(());
    }

    let mut tx = pool.begin().await?;
    let mut qb = sqlx::QueryBuilder::new(
        "INSERT INTO pnl_snapshots (symbol, ts, realized, unrealized, fees, net, position) ",
    );
    qb.push_values(rows, |mut b, row| {
        b.push_bind(symbol)
            .push_bind(row.ts)
            .push_bind(row.realized)
            .push_bind(row.unrealized)
            .push_bind(row.fees)
            .push_bind(row.net)
            .push_bind(row.position);
    });
    qb.build().execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}
