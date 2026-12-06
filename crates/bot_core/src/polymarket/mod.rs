//! S5 Polymarket paper rewards maker (`pm_bot`): public market data, a paper
//! venue with queue-aware fills, the official liquidity-rewards scoring, the
//! quoting / inventory / jump-guard strategy, a market selector, storage and
//! the engine that ties them together. Paper only: no keys, no wallet, no
//! order entry anywhere in this module tree.

pub mod book;
pub mod connector;
pub mod engine;
pub mod paper;
pub mod rewards;
pub mod selector;
pub mod store;
pub mod strategy;
pub mod types;
