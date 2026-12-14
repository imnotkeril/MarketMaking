//! Fade of a second extreme on CVD divergence.
//!
//! Not implemented yet: task F3-19 in docs/plan.md.

use crate::platform::runtime::{Category, FieldError, InstanceCfg, Params, Strategy, StrategyMeta};

/// Static description.
#[must_use]
pub const fn meta() -> StrategyMeta {
    StrategyMeta { name: "cvd_div", category: Category::OrderFlow, version: 0, description: "Fade of a second extreme on CVD divergence.", params: Vec::new() }
}

/// Builds the strategy from validated parameters.
///
/// # Errors
/// Always, until the plug-in is implemented.
pub fn build(_cfg: &InstanceCfg, _params: &Params) -> Result<Box<dyn Strategy>, FieldError> {
    Err(FieldError::new("strategy", "cvd_div is not implemented yet"))
}
