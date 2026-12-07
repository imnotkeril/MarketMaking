//! Manual trading terminal backend (BLUEPRINT ADR-P7, plan Phase F2): the
//! `ManualTrader` paper account behind a risk gate, and its persistence.
//! Paper only: orders never leave the process.

pub mod account;
pub mod backfill;
pub mod book;
pub mod engine;
pub mod flow;
pub mod journal;
pub mod klines;
pub mod risk;
pub mod store;

pub use account::{Account, AccountSnapshot, LockInfo, PositionSnap, RiskDay};
pub use risk::{RiskCfg, RiskGate, RiskView};
