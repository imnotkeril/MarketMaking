//! Grid with an inventory cap and a trend stop.
//!
//! Not implemented yet: task F3-18 in docs/plan.md.

use crate::platform::runtime::{Category, FieldError, InstanceCfg, Params, Strategy, StrategyMeta};

/// Static description.
#[must_use]
pub const fn meta() -> StrategyMeta {
    StrategyMeta { name: "grid", category: Category::Grid, version: 0, description: "Grid with an inventory cap and a trend stop.", params: Vec::new() }
}

/// Builds the strategy from validated parameters.
///
/// # Errors
/// Always, until the plug-in is implemented.
pub fn build(_cfg: &InstanceCfg, _params: &Params) -> Result<Box<dyn Strategy>, FieldError> {
    Err(FieldError::new("strategy", "grid is not implemented yet"))
}
