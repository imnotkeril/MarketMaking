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
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// Sources of nondeterminism or I/O a plug-in must not touch. The signal
    /// engine's `on_trade` stamps the wall clock: plug-ins call `on_trade_at`.
    const FORBIDDEN: [&str; 11] = [
        "Utc::now",
        "Local::now",
        "Instant::now",
        "SystemTime",
        "new_v4",
        "thread_rng",
        "HashMap",
        "HashSet",
        "std::fs",
        "tokio::",
        "signals.on_trade(",
    ];

    /// Code outside `platform/strategies` that plug-ins run (`mm`, `mm_pro`,
    /// `cvd_div`), relative to `src`.
    const IMPORTED: [&str; 4] = ["signals", "regime", "quoting", "platform/indicators"];

    /// Besides [`FORBIDDEN`], every call site of an `on_trade` there: the
    /// wall-clock variants of the signals are called that way.
    const CALLS: &str = ".on_trade(";

    /// What [`IMPORTED`] holds outside its tests, by file, token and count.
    /// Each was checked against the plug-in path (F3-25 R-02); a new one fails
    /// until it is checked the same way and listed here.
    const REVIEWED: &[(&str, &str, usize)] = &[
        // No plug-in uses it today; `poll` sorts what it reports by price.
        ("platform/indicators/iceberg.rs", "HashMap", 3),
        // Keyed by venue and read by key; the iterations are order-free (`min`,
        // exact `Decimal` sums). `on_trade(trade, now)` takes the caller's clock.
        ("quoting/core.rs", ".on_trade(", 1),
        ("quoting/core.rs", "HashMap", 16),
        ("quoting/core.rs", "HashSet", 7),
        // `QuotingEngine` of the old bot (channels, ids, its own clock): no plug-in builds it.
        ("quoting/engine.rs", ".on_trade(", 1),
        ("quoting/engine.rs", "new_v4", 1),
        ("quoting/engine.rs", "tokio::", 3),
        // Read and written by key only.
        ("quoting/event_requote.rs", "HashMap", 3),
        ("quoting/lead.rs", "HashMap", 5),
        // VPIN and momentum take no clock; large prints get `on_trade_at`.
        ("quoting/toxicity.rs", ".on_trade(", 2),
        // The classifier stamps the wall clock; plug-ins overwrite it (test below).
        ("regime/classifier.rs", "Utc::now", 1),
        ("regime/rules.rs", "Utc::now", 1),
        // `on_trade` of the old bot; plug-ins call `on_trade_at` (`signals.on_trade(` is forbidden).
        ("signals/cumulative_delta.rs", "Utc::now", 1),
        ("signals/large_print.rs", "Utc::now", 1),
        ("signals/mod.rs", ".on_trade(", 4),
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

    /// `text` without comment lines and without the items under `#[cfg(test)]`.
    fn production(text: &str) -> String {
        let mut out = String::new();
        let mut lines = text.lines();
        while let Some(line) = lines.next() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            let Some(rest) = trimmed.strip_prefix("#[cfg(test)]") else {
                out.push_str(line);
                out.push('\n');
                continue;
            };
            // The item: its other attributes, then up to its `;` or its last brace.
            let mut depth = 0_i64;
            let mut ended = false;
            for item in std::iter::once(rest).chain(lines.by_ref()) {
                let item = item.trim();
                if item.is_empty() || (depth == 0 && item.starts_with("#[")) {
                    continue;
                }
                depth += item.matches('{').count() as i64 - item.matches('}').count() as i64;
                assert!(depth >= 0, "unbalanced braces in a test item: {item}");
                if depth == 0 && (item.ends_with(';') || item.ends_with('}')) {
                    ended = true;
                    break;
                }
            }
            assert!(ended, "a test item that never ends");
        }
        out
    }

    #[test]
    fn production_drops_test_items_and_comments() {
        let text = "use a::B;\n#[cfg(test)]\nuse c::{\n    D,\n};\n// Utc::now\nfn x() {}\n#[cfg(test)]\n#[allow(x)]\nimpl Y {\n    fn z() { \"{}\"; }\n}\nfn w() {}\n#[cfg(test)]\nmod tests {\n    fn t() {}\n}\n";
        assert_eq!(production(text), "use a::B;\nfn x() {}\nfn w() {}\n");
    }

    /// R-02 (F3-25): the modules a plug-in imports keep their clocks, hash maps
    /// and wall-clock `on_trade` calls to the reviewed places.
    #[test]
    fn should_hold_clocks_and_hash_maps_beside_plugins_only_where_reviewed() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut found = BTreeMap::new();
        for dir in IMPORTED {
            let mut files = Vec::new();
            sources(&src.join(dir), &mut files);
            assert!(!files.is_empty(), "nothing in {dir}");
            for file in files {
                let text = production(&fs::read_to_string(&file).unwrap());
                let name = file.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
                for token in FORBIDDEN.into_iter().chain([CALLS]) {
                    let count = text.matches(token).count();
                    if count > 0 {
                        found.insert((name.clone(), token), count);
                    }
                }
            }
        }
        let reviewed: BTreeMap<_, _> = REVIEWED.iter().map(|&(file, token, count)| ((file.to_owned(), token), count)).collect();
        assert_eq!(found, reviewed, "check each new place against the plug-in path, then list it in REVIEWED");
    }

    /// The classifier stamps the wall clock: a plug-in overwrites the stamp with
    /// its own clock on the next line.
    #[test]
    fn should_restamp_every_classified_regime_in_plugins() {
        let mut files = Vec::new();
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/platform/strategies"), &mut files);
        let mut calls = 0;
        for file in files {
            let text = fs::read_to_string(&file).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            for (at, line) in lines.iter().enumerate() {
                if line.contains(".classify(") {
                    calls += 1;
                    let next = lines.get(at + 1).copied().unwrap_or_default();
                    assert!(next.contains(".timestamp = now"), "{}:{} keeps the classifier's wall clock", file.display(), at + 1);
                }
            }
        }
        assert!(calls >= 2, "mm and mm_pro classify");
    }
}
