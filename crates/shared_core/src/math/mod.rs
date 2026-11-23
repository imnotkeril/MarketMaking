//! Pure-math helpers shared across signal/quoting/risk modules.
//!
//! No `tokio` dependency — usable from any crate regardless of the
//! `venues` feature.

pub mod attribution;
pub mod decimal;
pub mod markout;
pub mod rolling;
pub mod stats;

pub use decimal::{bps_to_fraction, fraction_to_bps, to_f64};
pub use rolling::{RollingWindow, TimeWindow};
pub use stats::{annualized_volatility, log_return, RealizedVolTracker};
