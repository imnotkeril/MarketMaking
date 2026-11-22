//! Per-table repositories (ТЗ §6.3, ARCHITECTURE §4): thin batch-insert
//! wrappers over `sqlx::query()` (runtime API, no compile-time DB needed).

pub mod alerts;
pub mod fills;
pub mod pnl_snapshots;
pub mod quotes;
pub mod risk_state;
pub mod signals;
pub mod venue_health;
