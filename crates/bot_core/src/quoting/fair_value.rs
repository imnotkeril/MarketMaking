//! Fair value of the quotes (S2-T03, `research/s2_microprice/REPORT.md`).
//!
//! ```text
//! micro  = (bid1*ask_qty1 + ask1*bid_qty1) / (bid_qty1 + ask_qty1)   (lead venue touch)
//! e      = [bp>=bp0]*bq - [bp<=bp0]*bq0 - [ap<=ap0]*aq + [ap>=ap0]*aq0   (Cont-Kukanov-Stoikov, per update)
//! OFI_1s = sum of e over the trailing 1 s
//! depth  = trailing 60 s mean of (bid_qty1 + ask_qty1) / 2, sampled on a 250 ms clock
//! shift  = clamp(alpha * clip(OFI_1s / depth, +-ofi_clip), +-ofi_max_shift_bps)
//! fair   = venue_mid * (1 + (micro - lead_mid) / lead_mid) * (1 + shift / 1e4)
//! ```
//!
//! Only the *centre* of the quotes moves: spread, skew, sizing and the touch
//! clamps are untouched, so the shift never widens risk. All windows run on
//! the timestamps of the lead-venue book updates. The Binance adapter stamps
//! those with the local receive time (`Utc::now()`), so the windows are local-
//! clock based and immune to the exchange clock offset (tests inject the
//! stamps); `now` only decides which events are still in the 1 s window. With `fair_value: mid` and `ofi_alpha_bps: 0` the offset is exactly
//! zero and the engine is unchanged.

use std::collections::VecDeque;

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use shared_core::math::bps_to_fraction;
use shared_core::types::{Level, Orderbook};

use crate::config::{FairValueMode, QuotingConfig};

/// Trailing window of the OFI sum.
const OFI_WINDOW_MS: i64 = 1_000;
/// Trailing window of the depth reference.
const DEPTH_WINDOW_MS: i64 = 60_000;
/// Depth samples are taken at most this often (the 250 ms grid of the study).
const DEPTH_SAMPLE_MS: i64 = 250;
/// The depth reference is trusted only after this much history; OFI shift is 0 before.
const WARMUP_MS: i64 = 30_000;
/// A gap between lead updates longer than this drops the previous touch, so a
/// reconnect does not produce one huge fake flow event.
const MAX_UPDATE_GAP_MS: i64 = 5_000;
/// Fair-value prices are rounded to this many decimals (Decimal max scale is 28).
const PRICE_DP: u32 = 12;

/// The fair-value fields of [`QuotingConfig`] as plain data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FairValueSettings {
    pub mode: FairValueMode,
    pub ofi_alpha_bps: Decimal,
    pub ofi_clip: Decimal,
    pub ofi_max_shift_bps: Decimal,
}

impl Default for FairValueSettings {
    fn default() -> Self {
        Self {
            mode: FairValueMode::Mid,
            ofi_alpha_bps: Decimal::ZERO,
            ofi_clip: Decimal::from(3),
            ofi_max_shift_bps: Decimal::new(5, 1),
        }
    }
}

impl From<&QuotingConfig> for FairValueSettings {
    fn from(cfg: &QuotingConfig) -> Self {
        Self {
            mode: cfg.fair_value,
            ofi_alpha_bps: cfg.ofi_alpha_bps,
            ofi_clip: cfg.ofi_clip,
            ofi_max_shift_bps: cfg.ofi_max_shift_bps,
        }
    }
}

/// Size-weighted touch price: `(bid*ask_qty + ask*bid_qty) / (bid_qty + ask_qty)`.
///
/// `None` when a price is not positive, a size is negative, or both sizes are
/// zero (the caller falls back to the mid).
#[must_use]
pub fn microprice(bid: Level, ask: Level) -> Option<Decimal> {
    if bid.price <= Decimal::ZERO || ask.price <= Decimal::ZERO || bid.size < Decimal::ZERO || ask.size < Decimal::ZERO {
        return None;
    }
    let total = bid.size + ask.size;
    if total.is_zero() {
        return None;
    }
    Some((bid.price * ask.size + ask.price * bid.size) / total)
}

/// Best-level snapshot used for the OFI event.
#[derive(Debug, Clone, Copy)]
struct Touch {
    ts: DateTime<Utc>,
    bid: Level,
    ask: Level,
}

/// Order-flow imbalance of the lead venue's top of book (CKS, best level).
#[derive(Debug, Default)]
pub struct OfiTracker {
    prev: Option<Touch>,
    /// `(ts, e)` of the last second of updates.
    events: VecDeque<(DateTime<Utc>, Decimal)>,
    /// `(ts, (bid_qty1 + ask_qty1) / 2)` samples on the 250 ms clock.
    depth: VecDeque<(DateTime<Utc>, Decimal)>,
    depth_sum: Decimal,
    first_sample: Option<DateTime<Utc>>,
}

impl OfiTracker {
    /// Feeds one lead-venue book update (its exchange timestamp drives all windows).
    pub fn on_book(&mut self, book: &Orderbook) {
        let (Some(bid), Some(ask)) = (book.best_bid(), book.best_ask()) else {
            return;
        };
        if bid.price <= Decimal::ZERO || ask.price <= Decimal::ZERO || bid.size < Decimal::ZERO || ask.size < Decimal::ZERO {
            return;
        }
        let cur = Touch { ts: book.timestamp, bid, ask };
        if let Some(prev) = self.prev {
            if cur.ts < prev.ts {
                return; // out of order: ignore
            }
            if (cur.ts - prev.ts).num_milliseconds() <= MAX_UPDATE_GAP_MS {
                self.events.push_back((cur.ts, ofi_event(&prev, &cur)));
            }
        }
        self.prev = Some(cur);
        let cutoff = cur.ts - Duration::milliseconds(OFI_WINDOW_MS);
        while self.events.front().is_some_and(|(t, _)| *t <= cutoff) {
            self.events.pop_front();
        }
        self.sample_depth(&cur);
    }

    fn sample_depth(&mut self, cur: &Touch) {
        let due = self
            .depth
            .back()
            .is_none_or(|(t, _)| (cur.ts - *t).num_milliseconds() >= DEPTH_SAMPLE_MS);
        if !due {
            return;
        }
        let d = (cur.bid.size + cur.ask.size) / Decimal::TWO;
        self.first_sample.get_or_insert(cur.ts);
        self.depth.push_back((cur.ts, d));
        self.depth_sum += d;
        let cutoff = cur.ts - Duration::milliseconds(DEPTH_WINDOW_MS);
        while let Some(&(t, v)) = self.depth.front() {
            if t > cutoff {
                break;
            }
            self.depth_sum -= v;
            self.depth.pop_front();
        }
    }

    /// OFI summed over `(now - 1 s, now]`.
    #[must_use]
    pub fn ofi_1s(&self, now: DateTime<Utc>) -> Decimal {
        let from = now - Duration::milliseconds(OFI_WINDOW_MS);
        self.events.iter().filter(|(t, _)| *t > from && *t <= now).map(|(_, e)| *e).sum()
    }

    /// Trailing 60 s mean touch depth, `None` until 30 s of history exist
    /// (or while the mean is not positive).
    #[must_use]
    pub fn depth_ref(&self) -> Option<Decimal> {
        let (first, last) = (self.first_sample?, self.depth.back()?.0);
        if (last - first).num_milliseconds() < WARMUP_MS || self.depth.is_empty() {
            return None;
        }
        let mean = self.depth_sum / Decimal::from(self.depth.len());
        (mean > Decimal::ZERO).then_some(mean)
    }

    /// `OFI_1s / depth_ref`, `None` during warm-up.
    #[must_use]
    pub fn ofi_norm(&self, now: DateTime<Utc>) -> Option<Decimal> {
        Some(self.ofi_1s(now) / self.depth_ref()?)
    }
}

/// CKS order-flow event between two consecutive best-level snapshots.
fn ofi_event(prev: &Touch, cur: &Touch) -> Decimal {
    let mut e = Decimal::ZERO;
    if cur.bid.price >= prev.bid.price {
        e += cur.bid.size;
    }
    if cur.bid.price <= prev.bid.price {
        e -= prev.bid.size;
    }
    if cur.ask.price <= prev.ask.price {
        e -= cur.ask.size;
    }
    if cur.ask.price >= prev.ask.price {
        e += prev.ask.size;
    }
    e
}

/// Fair-value state of the quoting engine: settings plus the OFI tracker of the
/// lead venue.
#[derive(Debug)]
pub struct FairValue {
    settings: FairValueSettings,
    ofi: OfiTracker,
    /// Keep the OFI tracker running although `ofi_alpha_bps` is 0 (the
    /// toxicity layer reads `ofi_norm`, S2-T02).
    track_ofi: bool,
}

impl FairValue {
    #[must_use]
    pub fn new(settings: FairValueSettings) -> Self {
        Self { settings, ofi: OfiTracker::default(), track_ofi: false }
    }

    #[must_use]
    pub const fn settings(&self) -> &FairValueSettings {
        &self.settings
    }

    /// Keeps the OFI tracker fed even with `ofi_alpha_bps == 0` (the fair
    /// value itself is unaffected: the shift still uses alpha).
    pub fn set_track_ofi(&mut self, on: bool) {
        self.track_ofi = on;
    }

    /// Feeds a lead-venue book update (no-op when OFI is off).
    pub fn on_lead_book(&mut self, book: &Orderbook) {
        if self.track_ofi || !self.settings.ofi_alpha_bps.is_zero() {
            self.ofi.on_book(book);
        }
    }

    /// Normalised 1 s lead-venue OFI at `now` (`None` in warm-up or when not tracked).
    #[must_use]
    pub fn ofi_norm(&self, now: DateTime<Utc>) -> Option<Decimal> {
        self.ofi.ofi_norm(now)
    }

    /// OFI shift in bps at `now` (0 in warm-up, with alpha 0, or no flow).
    #[must_use]
    pub fn ofi_shift_bps(&self, now: DateTime<Utc>) -> Decimal {
        let s = &self.settings;
        if s.ofi_alpha_bps.is_zero() {
            return Decimal::ZERO;
        }
        let Some(norm) = self.ofi.ofi_norm(now) else {
            return Decimal::ZERO;
        };
        let clipped = norm.clamp(-s.ofi_clip, s.ofi_clip);
        (s.ofi_alpha_bps * clipped).clamp(-s.ofi_max_shift_bps, s.ofi_max_shift_bps)
    }

    /// Relative offset of the lead touch: `(micro - mid) / mid`, 0 for `mid` mode
    /// or an unusable book.
    #[must_use]
    pub fn microprice_offset(&self, lead: Option<&Orderbook>) -> Decimal {
        if self.settings.mode != FairValueMode::Microprice {
            return Decimal::ZERO;
        }
        let Some(book) = lead else { return Decimal::ZERO };
        let (Some(bid), Some(ask), Some(mid)) = (book.best_bid(), book.best_ask(), book.mid_price()) else {
            return Decimal::ZERO;
        };
        if mid <= Decimal::ZERO {
            return Decimal::ZERO;
        }
        microprice(bid, ask).map_or(Decimal::ZERO, |m| (m - mid) / mid)
    }

    /// Fair value for a venue whose own mid is `mid`. `lead` must be a fresh
    /// lead-venue book (pass `None` when it is stale or missing: fair = mid).
    #[must_use]
    pub fn fair(&self, mid: Decimal, lead: Option<&Orderbook>, now: DateTime<Utc>) -> Decimal {
        let micro = self.microprice_offset(lead);
        let shift = if lead.is_some() { self.ofi_shift_bps(now) } else { Decimal::ZERO };
        if micro.is_zero() && shift.is_zero() {
            return mid;
        }
        (mid * (Decimal::ONE + micro) * (Decimal::ONE + bps_to_fraction(shift))).round_dp(PRICE_DP)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::Venue;

    fn t0() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-23T10:00:00Z").unwrap().with_timezone(&Utc)
    }

    fn at(ms: i64) -> DateTime<Utc> {
        t0() + Duration::milliseconds(ms)
    }

    fn book(ms: i64, bp: Decimal, bq: Decimal, ap: Decimal, aq: Decimal) -> Orderbook {
        Orderbook {
            venue: Venue::Binance,
            bids: vec![Level::new(bp, bq)],
            asks: vec![Level::new(ap, aq)],
            timestamp: at(ms),
            sequence: 1,
        }
    }

    fn settings(mode: FairValueMode, alpha: Decimal) -> FairValueSettings {
        FairValueSettings { mode, ofi_alpha_bps: alpha, ..FairValueSettings::default() }
    }

    // ---- microprice math ----

    #[test]
    fn microprice_weights_toward_the_thin_side() {
        // bid 100 x1, ask 101 x3: (100*3 + 101*1)/4 = 100.25 (closer to bid: thin bid side is wrong:
        // heavy ask pushes price down).
        let m = microprice(Level::new(dec!(100), dec!(1)), Level::new(dec!(101), dec!(3))).unwrap();
        assert_eq!(m, dec!(100.25));
        // equal sizes = mid
        let m = microprice(Level::new(dec!(100), dec!(2)), Level::new(dec!(101), dec!(2))).unwrap();
        assert_eq!(m, dec!(100.5));
        // heavy bid pushes up
        let m = microprice(Level::new(dec!(100), dec!(3)), Level::new(dec!(101), dec!(1))).unwrap();
        assert_eq!(m, dec!(100.75));
    }

    #[test]
    fn microprice_stays_inside_the_touch_and_guards_zero_qty() {
        let b = Level::new(dec!(100), dec!(0.000001));
        let a = Level::new(dec!(101), dec!(1000));
        let m = microprice(b, a).unwrap();
        assert!(m >= dec!(100) && m <= dec!(101));
        assert_eq!(microprice(Level::new(dec!(100), dec!(0)), Level::new(dec!(101), dec!(0))), None);
        assert_eq!(microprice(Level::new(dec!(100), dec!(-1)), Level::new(dec!(101), dec!(1))), None);
        assert_eq!(microprice(Level::new(dec!(0), dec!(1)), Level::new(dec!(101), dec!(1))), None);
        // one empty side is a defined price (all weight on the other price)
        assert_eq!(microprice(Level::new(dec!(100), dec!(0)), Level::new(dec!(101), dec!(1))), Some(dec!(100)));
    }

    #[test]
    fn mid_mode_and_zero_alpha_leave_the_mid_untouched() {
        let fv = FairValue::new(FairValueSettings::default());
        let lead = book(0, dec!(100), dec!(1), dec!(101), dec!(3));
        assert_eq!(fv.fair(dec!(2000), Some(&lead), at(0)), dec!(2000));
    }

    #[test]
    fn microprice_mode_moves_the_venue_mid_by_the_lead_offset() {
        let fv = FairValue::new(settings(FairValueMode::Microprice, Decimal::ZERO));
        let lead = book(0, dec!(100), dec!(1), dec!(101), dec!(3)); // mid 100.5, micro 100.25
        let fair = fv.fair(dec!(2000), Some(&lead), at(0));
        let expect = dec!(2000) * (dec!(100.25) / dec!(100.5));
        assert!((fair - expect).abs() < dec!(0.000000001), "{fair} vs {expect}");
        assert!(fair < dec!(2000));
        // lead missing or stale (None): plain mid
        assert_eq!(fv.fair(dec!(2000), None, at(0)), dec!(2000));
    }

    // ---- OFI ----

    fn tracker_with(updates: &[Orderbook]) -> OfiTracker {
        let mut t = OfiTracker::default();
        for u in updates {
            t.on_book(u);
        }
        t
    }

    #[test]
    fn ofi_signs_follow_cks() {
        let base = book(0, dec!(100), dec!(5), dec!(101), dec!(5));
        // bid size up at same price: +2
        let t = tracker_with(&[base.clone(), book(100, dec!(100), dec!(7), dec!(101), dec!(5))]);
        assert_eq!(t.ofi_1s(at(100)), dec!(2));
        // bid price up: +new bid size
        let t = tracker_with(&[base.clone(), book(100, dec!(100.5), dec!(4), dec!(101), dec!(5))]);
        assert_eq!(t.ofi_1s(at(100)), dec!(4));
        // bid price down: -prev bid size
        let t = tracker_with(&[base.clone(), book(100, dec!(99.5), dec!(4), dec!(101), dec!(5))]);
        assert_eq!(t.ofi_1s(at(100)), dec!(-5));
        // ask size up at same price: -(+2) = ask side grows -> negative flow (e = -aq + aq0 = -2)
        let t = tracker_with(&[base.clone(), book(100, dec!(100), dec!(5), dec!(101), dec!(7))]);
        assert_eq!(t.ofi_1s(at(100)), dec!(-2));
        // ask price down: -new ask size
        let t = tracker_with(&[base.clone(), book(100, dec!(100), dec!(5), dec!(100.5), dec!(3))]);
        assert_eq!(t.ofi_1s(at(100)), dec!(-3));
        // ask price up: +prev ask size
        let t = tracker_with(&[base, book(100, dec!(100), dec!(5), dec!(101.5), dec!(3))]);
        assert_eq!(t.ofi_1s(at(100)), dec!(5));
    }

    #[test]
    fn ofi_window_is_one_second_trailing() {
        let t = tracker_with(&[
            book(0, dec!(100), dec!(5), dec!(101), dec!(5)),
            book(100, dec!(100), dec!(6), dec!(101), dec!(5)),  // +1
            book(900, dec!(100), dec!(9), dec!(101), dec!(5)),  // +3
        ]);
        assert_eq!(t.ofi_1s(at(900)), dec!(4));
        // at 1100 the 100 ms event (ts <= now-1s) has aged out
        assert_eq!(t.ofi_1s(at(1100)), dec!(3));
        assert_eq!(t.ofi_1s(at(2000)), dec!(0));
    }

    #[test]
    fn long_gap_drops_the_previous_touch() {
        let t = tracker_with(&[
            book(0, dec!(100), dec!(5), dec!(101), dec!(5)),
            book(10_000, dec!(100), dec!(500), dec!(101), dec!(5)),
        ]);
        assert_eq!(t.ofi_1s(at(10_000)), dec!(0));
    }

    /// Feeds a steady touch (depth 5) every 250 ms for `secs`, then returns it.
    fn warmed(secs: i64) -> OfiTracker {
        let mut t = OfiTracker::default();
        let mut ms = 0;
        while ms <= secs * 1000 {
            t.on_book(&book(ms, dec!(100), dec!(5), dec!(101), dec!(5)));
            ms += 250;
        }
        t
    }

    #[test]
    fn depth_ref_needs_30s_of_history() {
        assert_eq!(warmed(29).depth_ref(), None);
        assert_eq!(warmed(30).depth_ref(), Some(dec!(5)));
        // sampled on the 250 ms clock: a burst of updates inside one slot adds one sample
        let mut t = warmed(31);
        let n = t.depth.len();
        t.on_book(&book(31_050, dec!(100), dec!(5), dec!(101), dec!(5)));
        assert_eq!(t.depth.len(), n);
    }

    #[test]
    fn depth_window_is_trailing_60s() {
        let mut t = warmed(30);
        // 100 s of depth 10 afterwards: the mean converges to 10 once the 5s age out
        let mut ms = 30_250;
        while ms <= 130_000 {
            t.on_book(&book(ms, dec!(100), dec!(10), dec!(101), dec!(10)));
            ms += 250;
        }
        assert_eq!(t.depth_ref(), Some(dec!(10)));
    }

    fn fv_after_warmup(alpha: Decimal) -> FairValue {
        let mut fv = FairValue::new(settings(FairValueMode::Mid, alpha));
        let mut ms = 0;
        while ms <= 30_000 {
            fv.on_lead_book(&book(ms, dec!(100), dec!(5), dec!(101), dec!(5)));
            ms += 250;
        }
        fv
    }

    #[test]
    fn shift_is_zero_in_warmup_even_with_flow() {
        let mut fv = FairValue::new(settings(FairValueMode::Mid, dec!(0.1)));
        fv.on_lead_book(&book(0, dec!(100), dec!(5), dec!(101), dec!(5)));
        fv.on_lead_book(&book(250, dec!(100), dec!(25), dec!(101), dec!(5)));
        assert_eq!(fv.ofi_shift_bps(at(250)), Decimal::ZERO);
        assert_eq!(fv.fair(dec!(2000), Some(&book(250, dec!(100), dec!(25), dec!(101), dec!(5))), at(250)), dec!(2000));
    }

    #[test]
    fn shift_scales_with_normalised_ofi_and_alpha() {
        let mut fv = fv_after_warmup(dec!(0.1));
        // +5 bid qty over ~5 depth: ofi_norm ~ +1 (depth shifts slightly with the new sample)
        fv.on_lead_book(&book(30_300, dec!(100), dec!(10), dec!(101), dec!(5)));
        let shift = fv.ofi_shift_bps(at(30_300));
        assert!(shift > dec!(0.09) && shift < dec!(0.11), "{shift}");
        // sell pressure: negative
        let mut fv = fv_after_warmup(dec!(0.1));
        fv.on_lead_book(&book(30_300, dec!(100), dec!(5), dec!(101), dec!(10)));
        let shift = fv.ofi_shift_bps(at(30_300));
        assert!(shift < dec!(-0.09) && shift > dec!(-0.11), "{shift}");
        // flow ages out after 1 s
        assert_eq!(fv.ofi_shift_bps(at(31_400)), Decimal::ZERO);
    }

    #[test]
    fn ofi_norm_is_clipped_then_capped() {
        // huge flow: ofi_norm >> 3 -> clip 3 -> shift = alpha*3
        let mut fv = fv_after_warmup(dec!(0.1));
        fv.on_lead_book(&book(30_300, dec!(100), dec!(500), dec!(101), dec!(5)));
        assert_eq!(fv.ofi_shift_bps(at(30_300)), dec!(0.3));
        // alpha 1.0 with clip 3 would be 3 bps: hard cap 0.5 wins
        let mut fv = fv_after_warmup(dec!(1));
        fv.on_lead_book(&book(30_300, dec!(100), dec!(500), dec!(101), dec!(5)));
        assert_eq!(fv.ofi_shift_bps(at(30_300)), dec!(0.5));
        let mut fv = fv_after_warmup(dec!(1));
        fv.on_lead_book(&book(30_300, dec!(100), dec!(5), dec!(101), dec!(500)));
        assert_eq!(fv.ofi_shift_bps(at(30_300)), dec!(-0.5));
    }

    #[test]
    fn fair_applies_the_shift_multiplicatively() {
        let mut fv = fv_after_warmup(dec!(0.1));
        let lead = book(30_300, dec!(100), dec!(500), dec!(101), dec!(5));
        fv.on_lead_book(&lead);
        // shift +0.3 bps (clipped), mid mode: fair = 2000 * (1 + 0.3e-4) = 2000.06
        assert_eq!(fv.fair(dec!(2000), Some(&lead), at(30_300)), dec!(2000.06));
        // stale/missing lead: no shift
        assert_eq!(fv.fair(dec!(2000), None, at(30_300)), dec!(2000));
    }

    #[test]
    fn alpha_zero_does_not_track_flow() {
        let mut fv = fv_after_warmup(Decimal::ZERO);
        fv.on_lead_book(&book(30_300, dec!(100), dec!(500), dec!(101), dec!(5)));
        assert_eq!(fv.ofi_shift_bps(at(30_300)), Decimal::ZERO);
        assert!(fv.ofi.depth.is_empty());
    }
}
