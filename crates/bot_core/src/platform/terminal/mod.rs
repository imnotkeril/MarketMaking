//! Manual trading terminal backend (BLUEPRINT ADR-P7, plan Phase F2): the
//! `ManualTrader` paper account behind a risk gate, and its persistence.
//! Paper only: orders never leave the process. Account and gate are the ones of
//! every strategy instance ([`crate::platform::account`]), re-exported here.

pub mod alerts;
pub mod backfill;
pub mod book;
pub mod density_scan;
pub mod engine;
pub mod flow;
pub mod journal;
pub mod klines;
#[cfg(test)]
pub(crate) mod mock_venue;
pub mod rest_budget;
#[cfg(test)]
mod rest_shared_tests;
pub mod store;

pub use super::account::{self, risk, Account, AccountSnapshot, LockInfo, PositionSnap, RiskCfg, RiskDay, RiskGate, RiskView, StopCfg};
