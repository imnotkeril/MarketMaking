//! `alerts` table repository (ARCHITECTURE §4).

use shared_core::types::{Alert, AlertKind, AlertSeverity};
use sqlx::PgPool;

/// Inserts a batch of [`Alert`]s as a single multi-row `INSERT` inside a
/// transaction (ADR-005).
///
/// # Errors
/// Returns the underlying [`sqlx::Error`] if the transaction fails.
pub async fn insert_batch(pool: &PgPool, symbol: &str, alerts: &[Alert]) -> Result<(), sqlx::Error> {
    if alerts.is_empty() {
        return Ok(());
    }

    let mut tx = pool.begin().await?;

    let mut qb = sqlx::QueryBuilder::new("INSERT INTO alerts (severity, kind, venue, message, ts, symbol) ");
    qb.push_values(alerts, |mut b, alert| {
        b.push_bind(severity_to_str(alert.severity))
            .push_bind(kind_to_str(alert.kind))
            .push_bind(alert.venue.map(shared_core::types::Venue::as_str))
            .push_bind(&alert.message)
            .push_bind(alert.timestamp)
            .push_bind(symbol);
    });

    qb.build().execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

fn severity_to_str(severity: AlertSeverity) -> &'static str {
    match severity {
        AlertSeverity::Info => "INFO",
        AlertSeverity::Warning => "WARNING",
        AlertSeverity::Error => "ERROR",
        AlertSeverity::Critical => "CRITICAL",
    }
}

fn kind_to_str(kind: AlertKind) -> &'static str {
    match kind {
        AlertKind::VenueError => "VenueError",
        AlertKind::StaleData => "StaleData",
        AlertKind::Reconciliation => "Reconciliation",
        AlertKind::RiskWarning => "RiskWarning",
        AlertKind::System => "System",
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn severity_and_kind_to_str_are_stable() {
        assert_eq!(severity_to_str(AlertSeverity::Critical), "CRITICAL");
        assert_eq!(kind_to_str(AlertKind::VenueError), "VenueError");
    }
}
