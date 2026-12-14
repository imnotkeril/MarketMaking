//! Multi-venue market making (port of the quoting engine).
//!
//! Not implemented yet: task F3-15 in docs/plan.md.

use crate::platform::runtime::{Category, FieldError, InstanceCfg, Params, Strategy, StrategyMeta};

/// Static description.
#[must_use]
pub const fn meta() -> StrategyMeta {
    StrategyMeta { name: "mm", category: Category::MarketMaking, version: 0, description: "Multi-venue market making (port of the quoting engine).", params: Vec::new() }
}

/// Builds the strategy from validated parameters.
///
/// # Errors
/// Always, until the plug-in is implemented.
pub fn build(_cfg: &InstanceCfg, _params: &Params) -> Result<Box<dyn Strategy>, FieldError> {
    Err(FieldError::new("strategy", "mm is not implemented yet"))
}
