//! S6 market-making coin screener (`screener` binary, ADR-S6): samples coins on
//! Gate.io / MEXC / Binance through public REST, measures spread, depth,
//! volume, volatility and the economics of a simulated passive touch quote
//! (edge, 5 s / 30 s markout, net after the maker fee), stores one row per coin
//! window and rolls them up per day. Read-only towards the venues: no keys,
//! accounts or orders anywhere in this module tree.

pub mod metrics;
pub mod venues;
pub mod collector;
pub mod store;
