//! Platform runtime pieces (docs/platform/BLUEPRINT.md): fee schedules,
//! public market-data connectors, recorder + data quality; instrument catalog;
//! paper order execution (F2).

pub mod catalog;
pub mod connectors;
pub mod dq;
pub mod exec;
pub mod fee_scenarios;
pub mod fees;
pub mod indicators;
pub mod recorder;
pub mod runtime;
pub mod strategies;
pub mod terminal;
