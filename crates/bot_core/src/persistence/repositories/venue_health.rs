//! `venue_health` table repository (ARCHITECTURE §4).

use rust_decimal::Decimal;
use shared_core::types::{HealthSnapshot, VenueStatus};
use sqlx::PgPool;

/// Inserts a batch of [`HealthSnapshot`]s as a single multi-row `INSERT`
/// inside a transaction (ADR-005).
///
/// # Errors
/// Returns the underlying [`sqlx::Error`] if the transaction fails.
pub async fn insert_batch(pool: &PgPool, symbol: &str, snapshots: &[HealthSnapshot]) -> Result<(), sqlx::Error> {
    if snapshots.is_empty() {
        return Ok(());
    }

    let mut tx = pool.begin().await?;

    let mut qb = sqlx::QueryBuilder::new("INSERT INTO venue_health (venue, status, latency_ms, update_rate, ts, symbol) ");
    qb.push_values(snapshots, |mut b, snap| {
        let latency: Option<Decimal> = snap.latency_ms.and_then(|v| Decimal::try_from(v).ok());
        let update_rate: Option<Decimal> = snap.update_rate.and_then(|v| Decimal::try_from(v).ok());

        b.push_bind(snap.venue.as_str())
            .push_bind(status_to_str(snap.status))
            .push_bind(latency)
            .push_bind(update_rate)
            .push_bind(snap.timestamp)
            .push_bind(symbol);
    });

    qb.build().execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

fn status_to_str(status: VenueStatus) -> &'static str {
    match status {
        VenueStatus::Connected => "CONNECTED",
        VenueStatus::Degraded => "DEGRADED",
        VenueStatus::Down => "DOWN",
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn status_to_str_is_uppercase() {
        assert_eq!(status_to_str(VenueStatus::Connected), "CONNECTED");
    }
}
