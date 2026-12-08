//! `shared_core` — types, math, and venue abstractions shared between
//! `bot_core` and (future) `AlphaLab`.
//!
//! Pure-math modules (`types`, `math`) have zero `tokio` dependency.
//! The `venues` module (default feature `venues`) adds `tokio` for
//! broadcast subscriptions and sleep-based latency simulation (ADR-001).

pub mod fees;
pub mod market;
pub mod math;
pub mod types;

#[cfg(feature = "venues")]
pub mod venues;
