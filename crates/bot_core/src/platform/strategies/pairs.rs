//! Two-leg mean reversion with a static hedge ratio.
//!
//! Not implemented yet: task F3-20 in docs/plan.md.

use crate::platform::runtime::{Category, FieldError, InstanceCfg, Params, Strategy, StrategyMeta};

/// Static description.
#[must_use]
pub const fn meta() -> StrategyMeta {
    StrategyMeta { name: "pairs", category: Category::StatArb, version: 0, description: "Two-leg mean reversion with a static hedge ratio.", params: Vec::new() }
}

/// Builds the strategy from validated parameters.
///
/// # Errors
/// Always, until the plug-in is implemented.
pub fn build(_cfg: &InstanceCfg, _params: &Params) -> Result<Box<dyn Strategy>, FieldError> {
    Err(FieldError::new("strategy", "pairs is not implemented yet"))
}
