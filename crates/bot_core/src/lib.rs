//! `bot_core`: the MM Bot's core async runtime (ТЗ v2.0, ARCHITECTURE.md).
//!
//! This crate is built as the `mm_bot` binary (see `src/main.rs`) but
//! exposes its modules as a library so integration tests and
//! `dashboard_api` can depend on shared types like [`bus::Bus`] and
//! [`config::AppConfig`].

pub mod arb;
pub mod bus;
pub mod clock;
pub mod config;
#[cfg(feature = "fix")]
pub mod fix;
pub mod market_data;
pub mod markout;
pub mod monitors;
pub mod persistence;
pub mod platform;
pub mod polymarket;
pub mod quoting;
pub mod regime;
pub mod restore;
pub mod risk;
pub mod screener;
pub mod routing;
pub mod signals;
pub mod supervisor;
pub mod trading_alerts;
