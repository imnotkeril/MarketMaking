//! Static list of compiled-in strategies.

use super::{absorb, brk, cvd_div, fbo, grid, mm, mm_pro, pairs, probe};
use crate::platform::runtime::{FieldError, InstanceCfg, Params, Strategy, StrategyMeta};

/// A ready strategy, or the config field that prevents it.
pub type Built = Result<Box<dyn Strategy>, FieldError>;

/// One plug-in: its description and its constructor.
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    pub meta: fn() -> StrategyMeta,
    pub build: fn(&InstanceCfg, &Params) -> Built,
}

/// Every plug-in, in display order.
pub const ALL: [Entry; 9] = [
    Entry { meta: probe::meta, build: probe::build },
    Entry { meta: mm::meta, build: mm::build },
    Entry { meta: grid::meta, build: grid::build },
    Entry { meta: cvd_div::meta, build: cvd_div::build },
    Entry { meta: pairs::meta, build: pairs::build },
    Entry { meta: mm_pro::meta, build: mm_pro::build },
    Entry { meta: fbo::meta, build: fbo::build },
    Entry { meta: brk::meta, build: brk::build },
    Entry { meta: absorb::meta, build: absorb::build },
];

/// Entry by strategy name.
#[must_use]
pub fn find(name: &str) -> Option<Entry> {
    ALL.into_iter().find(|e| (e.meta)().name == name)
}

/// Validates the instance and builds its strategy.
///
/// # Errors
/// The invalid field: unknown strategy, a bad parameter or limit, or a plug-in
/// that is registered but not implemented.
pub fn build(cfg: &InstanceCfg) -> Built {
    cfg.validate()?;
    let entry = find(&cfg.strategy)
        .ok_or_else(|| FieldError::new("strategy", format!("unknown strategy {:?}", cfg.strategy)))?;
    let params = Params::validate(&(entry.meta)().params, &cfg.params)?;
    (entry.build)(cfg, &params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn cfg(strategy: &str, params: &str) -> InstanceCfg {
        InstanceCfg::from_yaml(&format!(
            "id: t\nstrategy: {strategy}\nparams: {params}\ninstruments: [\"gate:BTC_USDT:spot\"]\n\
             fee_tier: {{ gate: retail }}\nlatency: {{ gate: {{ order_ms: 1, cancel_ms: 1 }} }}\n"
        ))
        .unwrap()
    }

    fn error(c: &InstanceCfg) -> FieldError {
        build(c).err().expect("must be refused")
    }

    #[test]
    fn should_have_unique_names_and_find_each() {
        let names: BTreeSet<_> = ALL.iter().map(|e| (e.meta)().name).collect();
        assert_eq!(names, BTreeSet::from(["probe", "mm", "grid", "cvd_div", "pairs", "mm_pro", "fbo", "brk", "absorb"]));
        for name in names {
            assert_eq!((find(name).unwrap().meta)().name, name);
        }
    }

    #[test]
    fn should_refuse_an_unknown_strategy() {
        assert_eq!(error(&cfg("martingale", "{}")).field, "strategy");
    }

    #[test]
    fn should_refuse_an_unknown_param_by_name() {
        assert_eq!(error(&cfg("mm", "{ no_such_param: 1 }")).field, "params.no_such_param");
    }
}
