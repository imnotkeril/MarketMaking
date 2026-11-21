//! `BotError` — top-level error type (ТЗ §6.2).
//!
//! Per R-01/R-02: no `unwrap`/`expect`/`panic!` in production paths; every
//! fallible operation returns `Result<_, BotError>` and propagates with `?`.

use super::venue::Venue;

/// Top-level error type for `shared_core` and `bot_core`.
///
/// `DatabaseError` carries a pre-formatted message rather than wrapping
/// `sqlx::Error` directly: `shared_core` does not depend on `sqlx`, so
/// `bot_core`/`dashboard_api` convert via `BotError::DatabaseError(err.to_string())`
/// at the call site.
#[derive(Debug, thiserror::Error)]
pub enum BotError {
    #[error("Venue error [{venue}]: {message}")]
    VenueError { venue: Venue, message: String },

    #[error("Risk limit breached: {limit} = {value} (max {max})")]
    RiskLimitBreached {
        limit: String,
        value: f64,
        max: f64,
    },

    #[error("Stale market data: last update {age_ms}ms ago")]
    StaleData { age_ms: u64 },

    #[error("Kill switch activated")]
    KillSwitchActivated,

    #[error("Reconciliation mismatch: {details}")]
    ReconciliationError { details: String },

    #[error("Database error: {0}")]
    DatabaseError(String),

    #[error("Config error: {0}")]
    ConfigError(String),

    #[error("Order not found: {order_id} on {venue}")]
    OrderNotFound { venue: Venue, order_id: String },

    #[error("Serialization error: {0}")]
    SerializationError(String),
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn venue_error_display_includes_venue_and_message() {
        let err = BotError::VenueError {
            venue: Venue::Binance,
            message: "boom".into(),
        };
        let s = err.to_string();
        assert!(s.contains("binance"));
        assert!(s.contains("boom"));
    }
}
