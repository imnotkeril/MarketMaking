//! Platform runtime pieces (docs/platform/BLUEPRINT.md): fee schedules,
//! public market-data connectors, recorder + data quality; instrument catalog.

pub mod catalog;
pub mod connectors;
pub mod dq;
pub mod fees;
pub mod recorder;
