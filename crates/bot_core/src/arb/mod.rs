//! S6-ARB live arbitrage monitor (`arb_bot`): cross-exchange gaps after both
//! taker fees and a latency haircut, triangular cycles on one venue, spot-perp
//! funding / basis carry, and a paper "would-trade" log whose outcome is
//! re-priced `latency_ms` after the signal. Public data only: no keys, no
//! accounts, no order entry anywhere in this module tree.

pub mod math;
pub mod stats;
pub mod engine;
pub mod funding;
pub mod store;
