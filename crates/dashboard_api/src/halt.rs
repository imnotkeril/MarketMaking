//! Halt state (H-B12): why and when trading was halted by the kill switch,
//! shared between the bot (risk publisher records the reason), the control
//! endpoint (manual kill) and the stream aggregator (publishes it to the
//! dashboard). The kill itself stays in the lock-free `AtomicBool`; this only
//! carries the human-readable reason so the UI can show it.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};

/// Why and when trading was halted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HaltInfo {
    pub reason: String,
    pub at: DateTime<Utc>,
}

/// Cheap `Clone` handle; the first recorded reason wins (a later trigger of
/// the already-active kill must not overwrite the root cause).
#[derive(Debug, Clone, Default)]
pub struct HaltState {
    inner: Arc<Mutex<Option<HaltInfo>>>,
}

impl HaltState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the halt reason unless one is already recorded. Returns `true`
    /// if this call set it.
    pub fn record(&self, reason: impl Into<String>) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_some() {
            return false;
        }
        *guard = Some(HaltInfo {
            reason: reason.into(),
            at: Utc::now(),
        });
        true
    }

    #[must_use]
    pub fn get(&self) -> Option<HaltInfo> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_empty() {
        assert!(HaltState::new().get().is_none());
    }

    #[test]
    fn first_reason_wins_and_is_shared_by_clones() {
        let halt = HaltState::new();
        let clone = halt.clone();
        assert!(halt.record("daily loss"));
        assert!(!clone.record("manual"));
        assert_eq!(clone.get().expect("recorded").reason, "daily loss");
    }
}
