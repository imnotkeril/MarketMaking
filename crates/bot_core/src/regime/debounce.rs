//! Regime debounce: the classifier runs every second on raw features, and a
//! signal hovering at a threshold (|momentum| ~ 0.70) used to flip the regime
//! every 2-3 s (2,581 "Regime ->" alerts in 2 h on 2026-11-23), which also
//! flipped the spread/size multipliers. A new regime is now accepted only
//! after it was classified on `confirm_ticks` consecutive ticks; escalation to
//! CHAOTIC is immediate because widening must never wait.

use shared_core::types::{Regime, RegimeState};

/// Holds the confirmed regime and the candidate that would replace it.
#[derive(Debug)]
pub struct RegimeDebouncer {
    confirm_ticks: u32,
    confirmed: Option<RegimeState>,
    candidate: Option<(Regime, u32)>,
}

impl RegimeDebouncer {
    /// `confirm_ticks` of 0 or 1 disables debouncing (every change applies).
    #[must_use]
    pub fn new(confirm_ticks: u32) -> Self {
        Self { confirm_ticks: confirm_ticks.max(1), confirmed: None, candidate: None }
    }

    /// Feeds one raw classification; returns the state to publish and whether
    /// the published regime changed on this tick.
    pub fn update(&mut self, raw: RegimeState) -> (RegimeState, bool) {
        let Some(current) = self.confirmed.as_ref() else {
            self.confirmed = Some(raw.clone());
            return (raw, true);
        };
        if raw.regime == current.regime {
            self.candidate = None;
            self.confirmed = Some(raw.clone());
            return (raw, false);
        }
        let seen = match self.candidate {
            Some((r, n)) if r == raw.regime => n + 1,
            _ => 1,
        };
        if raw.regime == Regime::Chaotic || seen >= self.confirm_ticks {
            self.candidate = None;
            self.confirmed = Some(raw.clone());
            return (raw, true);
        }
        self.candidate = Some((raw.regime, seen));
        let mut held = current.clone();
        held.timestamp = raw.timestamp;
        (held, false)
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    fn st(regime: Regime) -> RegimeState {
        let (spread_mult, size_mult) = match regime {
            Regime::Ranging => (1.0, 1.0),
            Regime::Trending => (1.5, 0.7),
            Regime::Chaotic => (2.5, 0.4),
        };
        RegimeState { regime, confidence: 0.5, spread_mult, size_mult, timestamp: Utc::now() }
    }

    #[test]
    fn should_publish_the_first_classification_as_a_change() {
        let mut d = RegimeDebouncer::new(5);
        let (s, changed) = d.update(st(Regime::Ranging));
        assert_eq!(s.regime, Regime::Ranging);
        assert!(changed);
    }

    #[test]
    fn should_hold_the_regime_while_the_raw_signal_flaps() {
        let mut d = RegimeDebouncer::new(5);
        d.update(st(Regime::Ranging));
        let mut changes = 0;
        for i in 0..100 {
            let raw = if i % 2 == 0 { Regime::Trending } else { Regime::Ranging };
            let (s, changed) = d.update(st(raw));
            assert_eq!(s.regime, Regime::Ranging);
            assert!((s.spread_mult - 1.0).abs() < 1e-9);
            changes += usize::from(changed);
        }
        assert_eq!(changes, 0);
    }

    #[test]
    fn should_switch_after_the_confirm_ticks() {
        let mut d = RegimeDebouncer::new(3);
        d.update(st(Regime::Ranging));
        assert!(!d.update(st(Regime::Trending)).1);
        assert!(!d.update(st(Regime::Trending)).1);
        let (s, changed) = d.update(st(Regime::Trending));
        assert!(changed);
        assert_eq!(s.regime, Regime::Trending);
        assert!((s.spread_mult - 1.5).abs() < 1e-9);
    }

    #[test]
    fn should_restart_the_count_when_the_candidate_is_interrupted() {
        let mut d = RegimeDebouncer::new(3);
        d.update(st(Regime::Ranging));
        d.update(st(Regime::Trending));
        d.update(st(Regime::Trending));
        d.update(st(Regime::Ranging));
        assert!(!d.update(st(Regime::Trending)).1);
        assert!(!d.update(st(Regime::Trending)).1);
        assert!(d.update(st(Regime::Trending)).1);
    }

    #[test]
    fn should_escalate_to_chaotic_immediately() {
        let mut d = RegimeDebouncer::new(10);
        d.update(st(Regime::Ranging));
        let (s, changed) = d.update(st(Regime::Chaotic));
        assert!(changed);
        assert_eq!(s.regime, Regime::Chaotic);
        // leaving CHAOTIC still needs confirmation
        assert_eq!(d.update(st(Regime::Ranging)).0.regime, Regime::Chaotic);
    }

    #[test]
    fn should_apply_every_change_when_confirmation_is_off() {
        let mut d = RegimeDebouncer::new(0);
        d.update(st(Regime::Ranging));
        assert!(d.update(st(Regime::Trending)).1);
        assert!(d.update(st(Regime::Ranging)).1);
    }
}
