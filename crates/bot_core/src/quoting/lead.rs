//! Lead-venue logic for the lagging venues (S3-E02, S3-E03).
//!
//! Binance usually moves first; Coinbase and Kraken follow a little later, and
//! the quotes resting on them are picked off in that gap (adverse selection).
//!
//! * **Lead fair value (E03).** `centre = binance_mid * (1 + basis_venue)`, with
//!   `basis_venue` an EWMA (half-life `basis_halflife_s`) of
//!   `(venue_mid - binance_mid) / binance_mid` sampled while both books are
//!   fresh. Spread, skew and size stay on the venue's own mid.
//! * **Lead-move side pull (E02).** When the Binance mid moves by at least
//!   `pull_move_bps` within `pull_window_ms`, the side the move runs into
//!   (asks on an up-move, bids on a down-move) is cancelled on the lagging
//!   venues and held off until the venue has caught up to within
//!   `pull_catchup_bps` of the basis-adjusted Binance mid, or `pull_max_ms`
//!   passed. A venue has at most one pulled side, so both sides are never off
//!   at once, and the hold is always bounded by `pull_max_ms`.

use std::collections::{HashMap, VecDeque};

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use shared_core::types::{Side, Venue};

/// `quoting.lead_pull` as plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LeadPullSettings {
    pub enabled: bool,
    /// Lead move that triggers a pull, bps.
    pub move_bps: Decimal,
    /// Window of the move, ms.
    pub window_ms: i64,
    /// A pull ends when the venue is within this many bps of the lead.
    pub catchup_bps: Decimal,
    /// A pull never lasts longer than this, ms.
    pub max_ms: i64,
}

impl Default for LeadPullSettings {
    fn default() -> Self {
        Self { enabled: false, move_bps: Decimal::TWO, window_ms: 500, catchup_bps: Decimal::new(5, 1), max_ms: 2_000 }
    }
}

/// `quoting.lead_fair_value` / `basis_halflife_s` and the pull settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LeadSettings {
    pub fair_value: bool,
    pub basis_halflife_s: f64,
    pub pull: LeadPullSettings,
}

impl Default for LeadSettings {
    fn default() -> Self {
        Self { fair_value: false, basis_halflife_s: 30.0, pull: LeadPullSettings::default() }
    }
}

impl LeadSettings {
    /// Any lead-venue feature is on (the engine tracks nothing otherwise).
    #[must_use]
    pub fn active(&self) -> bool {
        self.fair_value || self.pull.enabled
    }
}

/// All lead-venue state of the quoting engine.
#[derive(Debug, Clone, Default)]
pub struct LeadState {
    pub settings: LeadSettings,
    pub basis: BasisTracker,
    pub pull: LeadPull,
    /// Venues whose side was pulled by the last lead update and not yet acted on.
    pub new_pulls: Vec<Venue>,
}

impl LeadState {
    #[must_use]
    pub fn new(settings: LeadSettings) -> Self {
        Self {
            settings,
            basis: BasisTracker::new(settings.basis_halflife_s),
            pull: LeadPull::new(settings.pull),
            new_pulls: Vec::new(),
        }
    }
}

/// EWMA of `(venue_mid - lead_mid) / lead_mid` in bps, per venue.
#[derive(Debug, Clone, Default)]
pub struct BasisTracker {
    halflife_s: f64,
    state: HashMap<Venue, (f64, DateTime<Utc>)>,
}

impl BasisTracker {
    #[must_use]
    pub fn new(halflife_s: f64) -> Self {
        Self { halflife_s: halflife_s.max(0.001), state: HashMap::new() }
    }

    /// Adds one sample taken at `ts` (samples at or before the last one are ignored).
    pub fn sample(&mut self, venue: Venue, basis_bps: f64, ts: DateTime<Utc>) {
        if !basis_bps.is_finite() {
            return;
        }
        match self.state.get_mut(&venue) {
            None => {
                self.state.insert(venue, (basis_bps, ts));
            }
            Some((b, last)) => {
                let dt_s = (ts - *last).num_milliseconds() as f64 / 1_000.0;
                if dt_s <= 0.0 {
                    return;
                }
                let alpha = 1.0 - 0.5_f64.powf(dt_s / self.halflife_s);
                *b += alpha * (basis_bps - *b);
                *last = ts;
            }
        }
    }

    /// Current basis of `venue` in bps, `None` before the first sample.
    #[must_use]
    pub fn bps(&self, venue: Venue) -> Option<f64> {
        self.state.get(&venue).map(|(b, _)| *b)
    }

    /// `lead_mid` moved by the venue's basis (`None` before the first sample).
    #[must_use]
    pub fn centre(&self, venue: Venue, lead_mid: Decimal) -> Option<Decimal> {
        let frac = Decimal::try_from(self.bps(venue)? / 10_000.0).ok()?;
        Some((lead_mid * (Decimal::ONE + frac)).round_dp(12))
    }
}

/// Lead mid history plus the per-venue pulled side.
#[derive(Debug, Clone, Default)]
pub struct LeadPull {
    settings: LeadPullSettings,
    history: VecDeque<(DateTime<Utc>, Decimal)>,
    pulled: HashMap<Venue, (Side, DateTime<Utc>)>,
}

impl LeadPull {
    #[must_use]
    pub fn new(settings: LeadPullSettings) -> Self {
        Self { settings, history: VecDeque::new(), pulled: HashMap::new() }
    }

    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.settings.enabled
    }

    /// Feeds one lead mid. Returns the side to pull when the move over the
    /// window reaches `move_bps` (asks on an up-move, bids on a down-move).
    pub fn on_lead_mid(&mut self, ts: DateTime<Utc>, mid: Decimal) -> Option<Side> {
        if !self.settings.enabled || mid <= Decimal::ZERO {
            return None;
        }
        if self.history.back().is_some_and(|(t, _)| ts < *t) {
            return None; // out of order
        }
        self.history.push_back((ts, mid));
        let cutoff = ts - Duration::milliseconds(self.settings.window_ms);
        while self.history.front().is_some_and(|(t, _)| *t < cutoff) {
            self.history.pop_front();
        }
        let (lo, hi) = self.history.iter().fold((mid, mid), |(lo, hi), (_, m)| (lo.min(*m), hi.max(*m)));
        let thousand = Decimal::from(10_000);
        let up = (mid - lo) / lo * thousand;
        let down = (hi - mid) / hi * thousand;
        let thr = self.settings.move_bps;
        match (up >= thr, down >= thr) {
            (true, true) => Some(if up >= down { Side::Sell } else { Side::Buy }),
            (true, false) => Some(Side::Sell),
            (false, true) => Some(Side::Buy),
            (false, false) => None,
        }
    }

    /// Pulls `side` on `venue` from `ts`. A pull of the same side keeps its
    /// start (the hold stays bounded); the opposite side replaces it, so a
    /// venue never has both sides pulled. Returns whether the state changed.
    pub fn start(&mut self, venue: Venue, side: Side, ts: DateTime<Utc>) -> bool {
        match self.pulled.get(&venue) {
            Some((s, _)) if *s == side => false,
            _ => {
                self.pulled.insert(venue, (side, ts));
                true
            }
        }
    }

    /// The pulled side of `venue` and when it started.
    #[must_use]
    pub fn get(&self, venue: Venue) -> Option<(Side, DateTime<Utc>)> {
        self.pulled.get(&venue).copied()
    }

    /// Ends the pull of `venue`.
    pub fn clear(&mut self, venue: Venue) {
        self.pulled.remove(&venue);
    }

    /// The pull of `venue` is over at `now`: `pull_max_ms` passed, or the
    /// venue caught up (see [`caught_up`]).
    #[must_use]
    pub fn expired(&self, venue: Venue, now: DateTime<Utc>, caught_up: bool) -> bool {
        self.get(venue).is_none_or(|(_, since)| caught_up || (now - since).num_milliseconds() >= self.settings.max_ms)
    }

    #[must_use]
    pub const fn catchup_bps(&self) -> Decimal {
        self.settings.catchup_bps
    }
}

/// The venue has caught up with the lead after a move that pulled `side`:
/// its mid is within `catchup_bps` of the lead mid moved by the venue's basis
/// (or beyond it). `basis_bps` is the venue's EWMA basis (0 when unknown).
#[must_use]
pub fn caught_up(side: Side, venue_mid: Decimal, lead_mid: Decimal, basis_bps: f64, catchup_bps: Decimal) -> bool {
    let frac = Decimal::try_from(basis_bps / 10_000.0).unwrap_or(Decimal::ZERO);
    let target = lead_mid * (Decimal::ONE + frac);
    if target <= Decimal::ZERO {
        return true;
    }
    let dev_bps = (venue_mid - target) / target * Decimal::from(10_000);
    match side {
        // up-move: the venue has to rise to the lead
        Side::Sell => dev_bps >= -catchup_bps,
        // down-move: the venue has to fall to the lead
        Side::Buy => dev_bps <= catchup_bps,
    }
}

/// The `(post bid, post ask, cancel first)` action of a requote with the
/// pulled side removed. `resting` is the bid/ask on the book now (`None` =
/// not resting), `held` says whether the kept side already rests at the price
/// to send, `kept_ok` whether the kept side may be posted (no reject backoff).
///
/// * the pulled side rests: cancel the venue and re-post only the kept side;
/// * the pulled side is off and the kept side is in place: nothing to send;
/// * otherwise the original action without the pulled side.
#[must_use]
pub fn mask_pulled(
    action: Option<(bool, bool, bool)>,
    pulled: Side,
    (bid_rests, ask_rests): (bool, bool),
    kept_held: bool,
    kept_ok: bool,
) -> Option<(bool, bool, bool)> {
    let pulled_rests = if pulled == Side::Sell { ask_rests } else { bid_rests };
    if pulled_rests {
        return Some(if pulled == Side::Sell { (kept_ok, false, true) } else { (false, kept_ok, true) });
    }
    if kept_held {
        return None;
    }
    let (pb, pa, cancel) = action?;
    let (pb, pa) = if pulled == Side::Sell { (pb, false) } else { (false, pa) };
    (pb || pa || cancel).then_some((pb, pa, cancel))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn t0() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-26T10:00:00Z").unwrap().with_timezone(&Utc)
    }

    fn at(ms: i64) -> DateTime<Utc> {
        t0() + Duration::milliseconds(ms)
    }

    fn pull_on() -> LeadPull {
        LeadPull::new(LeadPullSettings { enabled: true, ..LeadPullSettings::default() })
    }

    #[test]
    fn basis_first_sample_then_time_weighted_ewma() {
        let mut b = BasisTracker::new(10.0);
        assert_eq!(b.bps(Venue::Coinbase), None);
        b.sample(Venue::Coinbase, 4.0, at(0));
        assert_eq!(b.bps(Venue::Coinbase), Some(4.0));
        // one half-life later a sample of 0 pulls the basis halfway: 4 + 0.5 * (0 - 4) = 2
        b.sample(Venue::Coinbase, 0.0, at(10_000));
        let v = b.bps(Venue::Coinbase).unwrap();
        assert!((v - 2.0).abs() < 1e-9, "{v}");
        // same or older timestamp is ignored
        b.sample(Venue::Coinbase, 100.0, at(10_000));
        b.sample(Venue::Coinbase, 100.0, at(5_000));
        assert!((b.bps(Venue::Coinbase).unwrap() - 2.0).abs() < 1e-9);
        // venues are independent; non-finite samples are dropped
        b.sample(Venue::Kraken, f64::NAN, at(0));
        assert_eq!(b.bps(Venue::Kraken), None);
    }

    #[test]
    fn basis_centre_moves_the_lead_mid_by_the_basis() {
        let mut b = BasisTracker::new(30.0);
        assert_eq!(b.centre(Venue::Coinbase, dec!(2000)), None);
        b.sample(Venue::Coinbase, -5.0, at(0)); // venue 5 bps below the lead
        assert_eq!(b.centre(Venue::Coinbase, dec!(2000)), Some(dec!(1999)));
    }

    #[test]
    fn up_move_pulls_asks_down_move_pulls_bids() {
        let mut p = pull_on();
        assert_eq!(p.on_lead_mid(at(0), dec!(2000)), None);
        assert_eq!(p.on_lead_mid(at(200), dec!(2000.2)), None); // 1 bps
        assert_eq!(p.on_lead_mid(at(300), dec!(2000.6)), Some(Side::Sell)); // 3 bps over 300 ms

        let mut p = pull_on();
        p.on_lead_mid(at(0), dec!(2000));
        assert_eq!(p.on_lead_mid(at(100), dec!(1999.4)), Some(Side::Buy));
    }

    #[test]
    fn a_slow_drift_outside_the_window_does_not_trigger() {
        let mut p = pull_on();
        for i in 0..20 {
            // +0.5 bps per 250 ms = +2 bps per 1 s, 1 bps inside the 500 ms window
            let mid = dec!(2000) + dec!(0.1) * Decimal::from(i);
            assert_eq!(p.on_lead_mid(at(i64::from(i) * 250), mid), None, "step {i}");
        }
    }

    #[test]
    fn disabled_never_triggers() {
        let mut p = LeadPull::new(LeadPullSettings::default());
        p.on_lead_mid(at(0), dec!(2000));
        assert_eq!(p.on_lead_mid(at(10), dec!(2100)), None);
    }

    #[test]
    fn opposite_side_replaces_so_both_are_never_pulled() {
        let mut p = pull_on();
        assert!(p.start(Venue::Coinbase, Side::Sell, at(0)));
        assert!(!p.start(Venue::Coinbase, Side::Sell, at(100)), "same side keeps its start");
        assert_eq!(p.get(Venue::Coinbase), Some((Side::Sell, at(0))));
        assert!(p.start(Venue::Coinbase, Side::Buy, at(200)));
        assert_eq!(p.get(Venue::Coinbase), Some((Side::Buy, at(200))));
    }

    #[test]
    fn pull_expires_on_catch_up_or_after_max_ms() {
        let mut p = pull_on();
        p.start(Venue::Kraken, Side::Sell, at(0));
        assert!(!p.expired(Venue::Kraken, at(1_999), false));
        assert!(p.expired(Venue::Kraken, at(1_999), true), "caught up");
        assert!(p.expired(Venue::Kraken, at(2_000), false), "max_ms");
        p.clear(Venue::Kraken);
        assert!(p.expired(Venue::Kraken, at(0), false), "no pull = expired");
    }

    #[test]
    fn catch_up_is_directional_and_basis_adjusted() {
        // up-move (asks pulled): venue 3 bps under the lead is not caught up, 0.4 is
        assert!(!caught_up(Side::Sell, dec!(1999.4), dec!(2000), 0.0, dec!(0.5)));
        assert!(caught_up(Side::Sell, dec!(1999.92), dec!(2000), 0.0, dec!(0.5)));
        // venue above the lead after an up-move: caught up
        assert!(caught_up(Side::Sell, dec!(2000.5), dec!(2000), 0.0, dec!(0.5)));
        // a structural basis of -5 bps: venue at 1999 IS on target
        assert!(caught_up(Side::Sell, dec!(1999), dec!(2000), -5.0, dec!(0.5)));
        // down-move (bids pulled): venue above the lead is not caught up
        assert!(!caught_up(Side::Buy, dec!(2000.6), dec!(2000), 0.0, dec!(0.5)));
        assert!(caught_up(Side::Buy, dec!(2000.08), dec!(2000), 0.0, dec!(0.5)));
    }

    #[test]
    fn mask_removes_the_pulled_side_and_keeps_the_other() {
        let all = Some((true, true, true));
        // ask rests: cancel and re-post the bid only
        assert_eq!(mask_pulled(all, Side::Sell, (true, true), true, true), Some((true, false, true)));
        assert_eq!(mask_pulled(all, Side::Buy, (true, true), true, true), Some((false, true, true)));
        // ask already off and the bid rests at the target: nothing to send
        assert_eq!(mask_pulled(all, Side::Sell, (true, false), true, true), None);
        // ask off, bid needs a move: bid only
        assert_eq!(mask_pulled(all, Side::Sell, (true, false), false, true), Some((true, false, true)));
        // re-post-only-the-ask action while asks are pulled: no-op
        assert_eq!(mask_pulled(Some((false, true, false)), Side::Sell, (true, false), false, true), None);
        // kept side in backoff: just the cancel
        assert_eq!(mask_pulled(all, Side::Sell, (true, true), true, false), Some((false, false, true)));
    }
}
