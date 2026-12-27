//! Strategy runtime (BLUEPRINT ADR-P2, docs/plan.md Phase F3).
//!
//! One synchronous core per strategy instance, fed by two thin hosts (live and
//! replay). Everything here is clock-explicit; paper execution only.

pub mod capture;
pub mod config;
pub mod control;
pub mod core;
pub mod ctx;
pub mod event;
pub mod fence;
pub mod health;
pub mod host;
pub mod journal;
pub mod kill;
pub mod latency;
pub mod params;
pub mod portfolio;
pub mod records;
pub mod replay;
pub mod restore;
pub mod source_md;
pub mod source_pf;
pub mod stats;
pub mod store;
pub mod strategy;
#[doc(hidden)]
pub mod testkit;

pub use config::{InstanceCfg, KillPolicy, LatencyCfg, LimitsCfg};
pub use ctx::{Action, Ctx, MarketView, NewOrder, Outbox, World};
pub use event::{Event, TimerId};
pub use params::{FieldError, ParamKind, ParamSpec, Params};
pub use strategy::{Category, Strategy, StrategyMeta};
