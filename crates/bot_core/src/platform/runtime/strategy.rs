//! The plug-in contract (BLUEPRINT ADR-P2).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use shared_core::market::Subscription;

use super::ctx::Ctx;
use super::event::Event;
use super::params::{json_schema, ParamSpec};

/// Strategy family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    MarketMaking,
    Grid,
    StatArb,
    Carry,
    Directional,
    OrderFlow,
    Prediction,
    Lp,
    Manual,
    Options,
    /// Plumbing checks such as `probe`, not a trading idea.
    Diagnostic,
}

/// Static description of a plug-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrategyMeta {
    pub name: &'static str,
    pub category: Category,
    /// Bump on any change of behaviour.
    pub version: u32,
    pub description: &'static str,
    pub params: Vec<ParamSpec>,
}

impl StrategyMeta {
    /// JSON schema of the parameters.
    #[must_use]
    pub fn params_schema(&self) -> Value {
        json_schema(&self.params)
    }
}

/// A trading strategy: a synchronous, deterministic event handler.
///
/// Same events in the same order must give the same actions. So: no I/O, no
/// wall clock, no randomness, no hash-map iteration; time comes from
/// [`Ctx::now`]. Orders are requests: they pass the risk gate first, and the
/// outcome comes back as an [`Event`].
pub trait Strategy: Send {
    /// Static description.
    fn meta(&self) -> StrategyMeta;

    /// Streams the instance needs; read once at start.
    fn subscriptions(&self) -> Vec<Subscription>;

    /// Called once before the first event (after [`Self::restore`], if any).
    fn on_start(&mut self, ctx: &mut Ctx<'_>);

    /// Handles one event.
    fn on_event(&mut self, ev: &Event, ctx: &mut Ctx<'_>);

    /// Clean stop; the runtime cancels resting orders itself.
    fn on_stop(&mut self, ctx: &mut Ctx<'_>);

    /// State for the dashboard and for [`Self::restore`].
    fn snapshot(&self) -> Value;

    /// Loads a [`Self::snapshot`] of the same strategy and version. It comes
    /// before [`Self::on_start`] and can be minutes or days old:
    /// - Order ids in it may belong to orders that ended since. Nobody will ever
    ///   report them, so a strategy that waits for one is silent for good. Drop
    ///   every id that is not in [`Ctx::open_orders`] in [`Self::on_start`], and
    ///   take the position from [`Ctx`], not from the snapshot.
    /// - The strategy may have been warmed up over recorded history already. Do
    ///   not put older prices over newer ones, and do not treat the break as if
    ///   no time had passed.
    ///
    /// # Errors
    /// Why the snapshot cannot be used; the instance then stays stopped.
    fn restore(&mut self, snapshot: &Value) -> Result<(), String>;
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    /// Sources of nondeterminism or I/O a plug-in must not touch.
    const FORBIDDEN: [&str; 9] = [
        "Utc::now",
        "Local::now",
        "Instant::now",
        "SystemTime",
        "new_v4",
        "thread_rng",
        "HashMap",
        "std::fs",
        "tokio::",
    ];

    fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn should_keep_plugins_free_of_clocks_randomness_and_io() {
        let mut files = Vec::new();
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/platform/strategies"), &mut files);
        assert!(files.len() >= 7, "found only {files:?}");
        for file in files {
            let text = fs::read_to_string(&file).unwrap();
            for token in FORBIDDEN {
                assert!(!text.contains(token), "{} uses {token}", file.display());
            }
        }
    }
}
