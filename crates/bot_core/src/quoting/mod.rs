//! Quoting Engine (§5.4): spread calculation, inventory skew, sizing, and
//! the cyclic [`engine::QuotingEngine`] task that ties them together.

pub mod engine;
pub mod sizer;
pub mod skew;
pub mod spread;

pub use engine::{QuotingEngine, QuotingEngineConfig, QuotingConfigValues};
pub use sizer::quote_size;
pub use skew::{inventory_skew_bps, skewed_quotes};
pub use spread::effective_spread;
