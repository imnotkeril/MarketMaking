//! Smoke test: one small post-only order on a timer.
//!
//! Not implemented yet: task F3-03 in docs/plan.md.

use crate::platform::runtime::{Category, FieldError, InstanceCfg, Params, Strategy, StrategyMeta};

/// Static description.
#[must_use]
pub const fn meta() -> StrategyMeta {
    StrategyMeta { name: "probe", category: Category::Diagnostic, version: 0, description: "Smoke test: one small post-only order on a timer.", params: Vec::new() }
}

/// Builds the strategy from validated parameters.
///
/// # Errors
/// Always, until the plug-in is implemented.
pub fn build(_cfg: &InstanceCfg, _params: &Params) -> Result<Box<dyn Strategy>, FieldError> {
    Err(FieldError::new("strategy", "probe is not implemented yet"))
}
