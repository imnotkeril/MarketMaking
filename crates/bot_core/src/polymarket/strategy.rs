//! Rewards-maker strategy (S5-Q01): where to quote, how much inventory to
//! allow, and when to step away.
//!
//! Quotes: bid / ask `offset_c` cents from the size-adjusted mid, rounded away
//! from the mid to the tick, never crossing the touch, and only while inside
//! the reward band (`dist < v`): outside the band a quote earns nothing.
//!
//! Inventory: a prediction-market position can go to 0 or 1 in one print. A
//! long YES of `q` shares loses `q x p` if it resolves NO; a long NO (short
//! YES on the unified book) loses `q x (1 - p)` if it resolves YES. The side
//! that would push this worst case past `max_worst_loss_usd` stops quoting;
//! the reducing side always quotes.
//!
//! Jump guard: pull both sides for `cooldown_s` on a mid move larger than
//! `jump_c` within `jump_window_s`, or a print burst (`burst_prints` prints or
//! `burst_shares` shares within `burst_window_s`); stay out while the book is
//! stale, the mid is outside `[mid_min, mid_max]`, or the end date is within
//! `resolve_buffer_h` hours.
//!
//! PM-03 guards (all off by default; with the defaults the quotes are the
//! same as before): `cap_mode` picks the inventory cap's unit (`mark` = the
//! worst case above, `cost` = USD paid for the open position, `shares` = at
//! most `cap_k` quote sizes); `trend_c > 0` stops the side that adds to the
//! position against a mid move of more than `trend_c` cents over `trend_h`
//! hours (no selling YES into a rise, no buying YES into a fall).
//!
//! PM-04: [`targets_why`] also says why a side is empty; the engine records a
//! quote cancelled by the trend guard with the reason `trend` (the cap and the
//! reward band stay `cap_or_band`).

use std::collections::VecDeque;

use chrono::{DateTime, Utc};
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::Deserialize;

use super::book::YesBook;
use super::types::{BookSide, PmMarket};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyConfig {
    /// Quote distance from the adjusted mid, cents.
    pub offset_c: f64,
    /// Quote size = `size_mult` x max(rewards min size, min order size).
    pub size_mult: f64,
    /// Worst-case loss allowed per market (position to 0 or 1), USD.
    pub max_worst_loss_usd: f64,
    /// Placement latency of the paper venue, ms.
    pub latency_ms: i64,
    pub jump_c: f64,
    pub jump_window_s: i64,
    pub burst_prints: usize,
    pub burst_shares: f64,
    pub burst_window_s: i64,
    pub cooldown_s: i64,
    pub stale_book_s: i64,
    pub mid_min: f64,
    pub mid_max: f64,
    pub resolve_buffer_h: i64,
    /// Unit of the inventory cap (PM-03). `mark` (default) caps the worst case
    /// at the current mid; `cost` caps the cost basis at `max_worst_loss_usd`;
    /// `shares` caps |inventory| at `cap_k` x quote size.
    #[serde(default)]
    pub cap_mode: CapMode,
    /// Shares cap in quote sizes (`cap_mode: shares`).
    #[serde(default = "default_cap_k")]
    pub cap_k: f64,
    /// Trend guard: block the adding side against a mid move > `trend_c`
    /// cents over `trend_h` hours. 0 = off (default).
    #[serde(default)]
    pub trend_c: f64,
    #[serde(default = "default_trend_h")]
    pub trend_h: f64,
}

/// Unit of the per-market inventory cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CapMode {
    /// Worst case (position resolving against us) at the current mid.
    #[default]
    Mark,
    /// USD paid for the open position.
    Cost,
    /// |inventory| in quote sizes.
    Shares,
}

fn default_cap_k() -> f64 {
    2.0
}

fn default_trend_h() -> f64 {
    6.0
}

/// One trend sample per minute is enough for an hours-long window.
const TREND_SAMPLE_MS: i64 = 60_000;

impl Default for StrategyConfig {
    fn default() -> Self {
        Self {
            offset_c: 1.0,
            size_mult: 1.0,
            max_worst_loss_usd: 300.0,
            latency_ms: 500,
            jump_c: 3.0,
            jump_window_s: 60,
            burst_prints: 8,
            burst_shares: 5000.0,
            burst_window_s: 30,
            cooldown_s: 300,
            stale_book_s: 120,
            mid_min: 0.10,
            mid_max: 0.90,
            resolve_buffer_h: 48,
            cap_mode: CapMode::Mark,
            cap_k: default_cap_k(),
            trend_c: 0.0,
            trend_h: default_trend_h(),
        }
    }
}

impl StrategyConfig {
    /// # Errors
    /// A description of the first out-of-range field.
    pub fn validate(&self) -> Result<(), String> {
        let checks: [(bool, &str); 11] = [
            (self.offset_c >= 0.0, "offset_c >= 0"),
            (self.size_mult >= 1.0, "size_mult >= 1 (below the min size nothing scores)"),
            (self.max_worst_loss_usd > 0.0, "max_worst_loss_usd > 0"),
            (self.latency_ms >= 0, "latency_ms >= 0"),
            (self.jump_c > 0.0 && self.jump_window_s > 0, "jump_c, jump_window_s > 0"),
            (self.burst_window_s > 0 && self.burst_prints > 0, "burst_window_s, burst_prints > 0"),
            (self.cooldown_s >= 0 && self.stale_book_s > 0, "cooldown_s >= 0, stale_book_s > 0"),
            (0.0 < self.mid_min && self.mid_min < self.mid_max && self.mid_max < 1.0, "0 < mid_min < mid_max < 1"),
            (self.resolve_buffer_h >= 0, "resolve_buffer_h >= 0"),
            (self.cap_k >= 1.0, "cap_k >= 1 (below one quote size nothing quotes from flat)"),
            (self.trend_c >= 0.0 && self.trend_h > 0.0, "trend_c >= 0, trend_h > 0"),
        ];
        match checks.iter().find(|(ok, _)| !ok) {
            Some((_, what)) => Err(format!("polymarket strategy: {what}")),
            None => Ok(()),
        }
    }
}

/// Why a market is not quoted (both sides pulled).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullReason {
    Jump,
    Burst,
    StaleBook,
    MidOutOfBand,
    NearResolution,
    NoBook,
}

impl PullReason {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Jump => "jump",
            Self::Burst => "print_burst",
            Self::StaleBook => "stale_book",
            Self::MidOutOfBand => "mid_out_of_band",
            Self::NearResolution => "near_resolution",
            Self::NoBook => "no_book",
        }
    }
}

/// A guard trigger worth recording (timed pulls only; the state-based reasons
/// are reported as the market state).
#[derive(Debug, Clone, PartialEq)]
pub struct GuardTrigger {
    pub reason: PullReason,
    pub detail: String,
}

/// Per-market jump guard.
#[derive(Debug, Clone, Default)]
pub struct Guard {
    mids: VecDeque<(i64, f64)>,
    /// Sparse mid history for the trend guard (kept only while it is on).
    trend: VecDeque<(i64, f64)>,
    prints: VecDeque<(i64, f64)>,
    pulled_until_ms: i64,
    timed_reason: Option<PullReason>,
}

impl Guard {
    fn trip(&mut self, now_ms: i64, cfg: &StrategyConfig, reason: PullReason, detail: String) -> Option<GuardTrigger> {
        let fresh = now_ms >= self.pulled_until_ms;
        self.pulled_until_ms = now_ms + cfg.cooldown_s * 1000;
        self.timed_reason = Some(reason.clone());
        // A trigger inside a running cooldown extends it without a new event.
        fresh.then_some(GuardTrigger { reason, detail })
    }

    /// Feeds a new mid; trips on a move > `jump_c` within the window. The mid in
    /// force when the window starts counts too, however long ago it was set:
    /// after a quiet spell it is what the new mid jumped away from.
    pub fn on_mid(&mut self, now_ms: i64, mid: f64, cfg: &StrategyConfig) -> Option<GuardTrigger> {
        if cfg.trend_c > 0.0 {
            self.push_trend(now_ms, mid, cfg);
        }
        let horizon = now_ms - cfg.jump_window_s * 1000;
        // A mid is dropped once the one after it is already in force at the window start.
        while self.mids.get(1).is_some_and(|(t, _)| *t <= horizon) {
            self.mids.pop_front();
        }
        self.mids.push_back((now_ms, mid));
        let (lo, hi) = self.mids.iter().fold((f64::MAX, f64::MIN), |(lo, hi), (_, m)| (lo.min(*m), hi.max(*m)));
        let move_c = (hi - lo) * 100.0;
        if move_c > cfg.jump_c {
            self.mids.clear();
            self.mids.push_back((now_ms, mid));
            return self.trip(now_ms, cfg, PullReason::Jump, format!("mid moved {move_c:.1} c in {} s", cfg.jump_window_s));
        }
        None
    }

    fn push_trend(&mut self, now_ms: i64, mid: f64, cfg: &StrategyConfig) {
        let horizon = trend_horizon(now_ms, cfg);
        while self.trend.front().is_some_and(|(t, _)| *t < horizon) {
            self.trend.pop_front();
        }
        if self.trend.back().is_none_or(|(t, _)| now_ms - t >= TREND_SAMPLE_MS) {
            self.trend.push_back((now_ms, mid));
        }
    }

    /// Puts back the mid history of an earlier run (oldest first), so a restart
    /// does not leave the trend guard blind for `trend_h` hours. No effect while
    /// the guard is off.
    pub fn seed_trend(&mut self, samples: &[(i64, f64)], cfg: &StrategyConfig) {
        if cfg.trend_c > 0.0 {
            for &(t, mid) in samples {
                self.push_trend(t, mid, cfg);
            }
        }
    }

    /// Mid move in cents from the oldest sample within `trend_h` to `mid`;
    /// 0 while the guard is off or there is no history.
    #[must_use]
    pub fn trend_move_c(&self, now_ms: i64, mid: f64, cfg: &StrategyConfig) -> f64 {
        if cfg.trend_c <= 0.0 {
            return 0.0;
        }
        let horizon = trend_horizon(now_ms, cfg);
        self.trend.iter().find(|(t, _)| *t >= horizon).map_or(0.0, |(_, m)| (mid - m) * 100.0)
    }

    /// Feeds a print; trips on a burst of prints or shares.
    pub fn on_print(&mut self, now_ms: i64, size: f64, cfg: &StrategyConfig) -> Option<GuardTrigger> {
        let horizon = now_ms - cfg.burst_window_s * 1000;
        while self.prints.front().is_some_and(|(t, _)| *t < horizon) {
            self.prints.pop_front();
        }
        self.prints.push_back((now_ms, size));
        let n = self.prints.len();
        let shares: f64 = self.prints.iter().map(|(_, s)| s).sum();
        if n >= cfg.burst_prints || shares >= cfg.burst_shares {
            self.prints.clear();
            return self.trip(
                now_ms,
                cfg,
                PullReason::Burst,
                format!("{n} prints / {shares:.0} shares in {} s", cfg.burst_window_s),
            );
        }
        None
    }

    /// Current reason to stay out, if any.
    #[must_use]
    pub fn pull_reason(
        &self,
        now_ms: i64,
        book: &YesBook,
        mid: Option<f64>,
        end_date: Option<DateTime<Utc>>,
        cfg: &StrategyConfig,
    ) -> Option<PullReason> {
        if now_ms < self.pulled_until_ms {
            return self.timed_reason.clone();
        }
        if let Some(end) = end_date {
            if end.timestamp_millis() - now_ms < cfg.resolve_buffer_h * 3_600_000 {
                return Some(PullReason::NearResolution);
            }
        }
        if !book.has_snapshot {
            return Some(PullReason::NoBook);
        }
        if now_ms - book.last_update_ms > cfg.stale_book_s * 1000 {
            return Some(PullReason::StaleBook);
        }
        match mid {
            None => Some(PullReason::NoBook),
            Some(m) if m < cfg.mid_min || m > cfg.mid_max => Some(PullReason::MidOutOfBand),
            Some(_) => None,
        }
    }
}

/// Oldest time (ms) the trend guard compares against at `now_ms`.
#[must_use]
pub fn trend_horizon(now_ms: i64, cfg: &StrategyConfig) -> i64 {
    let window_ms = (cfg.trend_h * 3_600_000.0) as i64;
    now_ms - window_ms
}

/// Worst-case loss of a YES position (`inv` > 0 long YES, < 0 long NO) marked
/// at `mid`: the position resolving against us.
#[must_use]
pub fn worst_loss(inv: f64, mid: f64) -> f64 {
    if inv >= 0.0 {
        inv * mid
    } else {
        -inv * (1.0 - mid)
    }
}

/// Desired quote on one side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub price: Decimal,
    pub size: Decimal,
}

/// Desired quotes; `None` = no order on that side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Targets {
    pub bid: Option<Target>,
    pub ask: Option<Target>,
}

/// What the quoting decision needs to know about our position.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct InvState {
    /// YES shares (> 0 long YES, < 0 long NO).
    pub inv: Decimal,
    /// USD paid for the open position (`cap_mode: cost`).
    pub cost: f64,
    /// Mid move over the trend window, cents (`trend_c > 0`).
    pub trend_move_c: f64,
}

impl InvState {
    /// A position with no cost basis and no trend.
    #[must_use]
    pub fn of(inv: Decimal) -> Self {
        Self { inv, ..Self::default() }
    }
}

/// Why one side of a market is not quoted while the market itself is (a
/// [`PullReason`] pulls both sides). Recorded as the cancel reason of the
/// quote (`pm_quotes.reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideBlock {
    /// The trend guard: adding against a mid move of more than `trend_c`.
    Trend,
    /// The inventory cap, or no price inside the reward band / the touch.
    CapOrBand,
}

impl SideBlock {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trend => "trend",
            Self::CapOrBand => "cap_or_band",
        }
    }
}

/// Would the inventory rules quote `side` (bid = buy YES) with a quote of
/// `size` shares? The reducing side always quotes. See [`side_block`].
#[must_use]
pub fn side_allowed(side: BookSide, st: &InvState, mid: f64, size: f64, cfg: &StrategyConfig) -> bool {
    side_block(side, st, mid, size, cfg).is_none()
}

/// Which rule, if any, stops `side` (bid = buy YES) from quoting `size`
/// shares. A side that only reduces is never stopped by the cap (one that flips
/// the position is judged by what it opens); the trend guard stops only a side
/// that adds, and is checked first. Reference:
/// `research/pm_02/policy.py::side_allowed` and `replay.py::side_ok`.
#[must_use]
pub fn side_block(side: BookSide, st: &InvState, mid: f64, size: f64, cfg: &StrategyConfig) -> Option<SideBlock> {
    let inv = st.inv.to_f64().unwrap_or(0.0);
    let after = match side {
        BookSide::Bid => inv + size,
        BookSide::Ask => inv - size,
    };
    if cfg.trend_c > 0.0 {
        // Adding = buying YES while long or flat, selling YES while short or flat.
        let adds = match side {
            BookSide::Bid => inv >= 0.0,
            BookSide::Ask => inv <= 0.0,
        };
        let against = match side {
            BookSide::Bid => st.trend_move_c < -cfg.trend_c,
            BookSide::Ask => st.trend_move_c > cfg.trend_c,
        };
        if adds && against {
            return Some(SideBlock::Trend);
        }
    }
    let ok = match cfg.cap_mode {
        CapMode::Mark => {
            let grows = worst_loss(after, mid) > worst_loss(inv, mid);
            !(grows && worst_loss(after, mid) > cfg.max_worst_loss_usd)
        }
        CapMode::Shares => after.abs() <= inv.abs() + 1e-9 || after.abs() <= cfg.cap_k * size + 1e-9,
        CapMode::Cost => {
            let unit = match side {
                BookSide::Bid => mid,
                BookSide::Ask => 1.0 - mid,
            };
            // A side against the position releases the basis first: only the shares past flat are paid for.
            let closes = match side {
                BookSide::Bid => inv < 0.0,
                BookSide::Ask => inv > 0.0,
            };
            let cost_after = if closes { (size - inv.abs()).max(0.0) * unit } else { st.cost + size * unit };
            after.abs() <= inv.abs() + 1e-9 || cost_after <= cfg.max_worst_loss_usd + 1e-9
        }
    };
    (!ok).then_some(SideBlock::CapOrBand)
}

/// Cost basis after a fill of `q` shares at `price` (bid = buy YES at `price`,
/// ask = sell YES = buy NO at `1 - price`): adding pays `q x unit`, reducing
/// releases the basis pro rata, a flip opens the rest at this fill's price.
/// `inv` is the position before the fill. Reference: `replay.py::apply_fill`.
#[must_use]
pub fn cost_after_fill(inv: Decimal, cost: Decimal, side: BookSide, price: Decimal, q: Decimal) -> Decimal {
    let (signed, unit) = match side {
        BookSide::Bid => (q, price),
        BookSide::Ask => (-q, Decimal::ONE - price),
    };
    let after = inv + signed;
    if after.is_zero() {
        return Decimal::ZERO;
    }
    if inv.is_zero() || inv.is_sign_positive() == signed.is_sign_positive() {
        return cost + q * unit;
    }
    let held = inv.abs();
    if q > held {
        (q - held) * unit
    } else {
        cost * (Decimal::ONE - q / held)
    }
}

/// Quote size for a market: `size_mult` x the larger minimum, whole shares.
#[must_use]
pub fn quote_size(m: &PmMarket, cfg: &StrategyConfig) -> Decimal {
    let base = m.rewards.min_size.max(m.min_order_size);
    let mult = Decimal::from_f64(cfg.size_mult).unwrap_or(Decimal::ONE);
    (base * mult).round_dp_with_strategy(0, RoundingStrategy::AwayFromZero)
}

/// Why each side of [`Targets`] is empty (`None` = quoted, or no usable book).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Blocks {
    pub bid: Option<SideBlock>,
    pub ask: Option<SideBlock>,
}

/// Targets for one market given its book and our YES inventory (shares).
/// The caller has already checked the guard.
#[must_use]
pub fn targets(m: &PmMarket, book: &YesBook, st: &InvState, cfg: &StrategyConfig) -> Targets {
    targets_why(m, book, st, cfg).0
}

/// [`targets`] plus the reason of every side that is not quoted although the
/// market has a usable book.
#[must_use]
pub fn targets_why(m: &PmMarket, book: &YesBook, st: &InvState, cfg: &StrategyConfig) -> (Targets, Blocks) {
    let (Some(mid), Some(bb), Some(ba)) = (book.adj_mid(m.rewards.min_size), book.best_bid(), book.best_ask()) else {
        return (Targets::default(), Blocks::default());
    };
    if bb >= ba || m.tick <= Decimal::ZERO {
        return (Targets::default(), Blocks::default());
    }
    let offset = Decimal::from_f64(cfg.offset_c / 100.0).unwrap_or_default();
    let tick = m.tick;
    let v = m.rewards.max_spread_c / Decimal::ONE_HUNDRED;
    let size = quote_size(m, cfg);
    let mid_f = mid.to_f64().unwrap_or(0.5);
    let size_f = size.to_f64().unwrap_or(0.0);
    let one_side = |side: BookSide| -> Result<Target, SideBlock> {
        let price = match side {
            BookSide::Bid => {
                let p = ((mid - offset) / tick).floor() * tick;
                p.min(ba - tick)
            }
            BookSide::Ask => {
                let p = ((mid + offset) / tick).ceil() * tick;
                p.max(bb + tick)
            }
        };
        let dist = match side {
            BookSide::Bid => mid - price,
            BookSide::Ask => price - mid,
        };
        if price <= Decimal::ZERO || price >= Decimal::ONE || dist < Decimal::ZERO || dist >= v {
            return Err(SideBlock::CapOrBand);
        }
        if let Some(why) = side_block(side, st, mid_f, size_f, cfg) {
            return Err(why);
        }
        Ok(Target { price: price.normalize(), size })
    };
    let (bid, ask) = (one_side(BookSide::Bid), one_side(BookSide::Ask));
    (Targets { bid: bid.ok(), ask: ask.ok() }, Blocks { bid: bid.err(), ask: ask.err() })
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    use super::*;
    use crate::polymarket::types::RewardParams;

    fn market(tick: Decimal) -> PmMarket {
        PmMarket {
            condition_id: "c".into(),
            question: "q".into(),
            slug: "s".into(),
            yes_token: "Y".into(),
            no_token: "N".into(),
            outcomes: ["Yes".into(), "No".into()],
            tick,
            min_order_size: dec!(5),
            rewards: RewardParams { rate_per_day: 500.0, min_size: dec!(100), max_spread_c: dec!(3) },
            end_date: None,
            price: 0.5,
            volume_24h: 0.0,
            competitiveness: 0.0,
            one_day_change: 0.0,
        }
    }

    fn book(bid: Decimal, ask: Decimal) -> YesBook {
        let mut b = YesBook::default();
        b.snapshot(&[(bid, dec!(500))], &[(ask, dec!(500))], 0);
        b
    }

    #[test]
    fn quotes_one_cent_out_on_the_tick() {
        let t = targets(&market(dec!(0.01)), &book(dec!(0.45), dec!(0.49)), &InvState::default(), &StrategyConfig::default());
        assert_eq!(t.bid, Some(Target { price: dec!(0.46), size: dec!(100) }));
        assert_eq!(t.ask, Some(Target { price: dec!(0.48), size: dec!(100) }));
    }

    #[test]
    fn quotes_never_cross_the_touch() {
        // Touch 0.47/0.48, mid 0.475, offset 0 -> raw 0.47 / 0.48 (round away), not crossing.
        let cfg = StrategyConfig { offset_c: 0.0, ..StrategyConfig::default() };
        let t = targets(&market(dec!(0.01)), &book(dec!(0.47), dec!(0.48)), &InvState::default(), &cfg);
        assert_eq!(t.bid.expect("bid").price, dec!(0.47));
        assert_eq!(t.ask.expect("ask").price, dec!(0.48));
        // Fine tick, 1 c offset on a 0.1 c spread: bid stays below the ask.
        let t = targets(&market(dec!(0.001)), &book(dec!(0.500), dec!(0.501)), &InvState::default(), &StrategyConfig::default());
        assert!(t.bid.expect("bid").price < dec!(0.501));
        assert_eq!(t.bid.expect("bid").price, dec!(0.49));
    }

    #[test]
    fn no_quote_outside_the_reward_band() {
        // v = 3 c; offset 3 c is not strictly inside.
        let cfg = StrategyConfig { offset_c: 3.0, ..StrategyConfig::default() };
        let t = targets(&market(dec!(0.01)), &book(dec!(0.45), dec!(0.55)), &InvState::default(), &cfg);
        assert_eq!(t, Targets::default());
    }

    #[test]
    fn worst_case_cap_stops_only_the_growing_side() {
        // mid 0.47, size 100; cap 300.
        let m = market(dec!(0.01));
        let b = book(dec!(0.45), dec!(0.49));
        let cfg = StrategyConfig::default();
        // Long 600 YES: worst 282; +100 -> 329 > 300 -> no bid; the ask reduces -> quotes.
        let t = targets(&m, &b, &InvState::of(dec!(600)), &cfg);
        assert!(t.bid.is_none());
        assert!(t.ask.is_some());
        // Long 500 NO (inv -500): worst 265; -100 -> 318 > 300 -> no ask.
        let t = targets(&m, &b, &InvState::of(dec!(-500)), &cfg);
        assert!(t.ask.is_none());
        assert!(t.bid.is_some());
    }

    #[test]
    fn worst_loss_is_the_position_resolving_against_us() {
        assert!((worst_loss(100.0, 0.3) - 30.0).abs() < 1e-9);
        assert!((worst_loss(-100.0, 0.3) - 70.0).abs() < 1e-9);
    }

    #[test]
    fn jump_trips_and_cooldown_expires() {
        let cfg = StrategyConfig::default();
        let b = book(dec!(0.45), dec!(0.49));
        let mut g = Guard::default();
        assert!(g.on_mid(0, 0.47, &cfg).is_none());
        assert!(g.on_mid(10_000, 0.49, &cfg).is_none());
        let trig = g.on_mid(20_000, 0.505, &cfg).expect("3.5 c move trips");
        assert_eq!(trig.reason, PullReason::Jump);
        assert_eq!(g.pull_reason(20_000, &b, Some(0.47), None, &cfg), Some(PullReason::Jump));
        // A second trigger during the cooldown extends it without a new event.
        assert!(g.on_mid(30_000, 0.40, &cfg).is_none());
        let until = 30_000 + cfg.cooldown_s * 1000;
        let mut fresh = b.clone();
        fresh.last_update_ms = until;
        assert_eq!(g.pull_reason(until - 1, &fresh, Some(0.47), None, &cfg), Some(PullReason::Jump));
        assert_eq!(g.pull_reason(until, &fresh, Some(0.47), None, &cfg), None);
    }

    #[test]
    fn slow_drift_does_not_trip() {
        let cfg = StrategyConfig::default();
        let mut g = Guard::default();
        for i in 0..10 {
            // 1 c per 70 s: never more than 1 c inside a 60 s window.
            assert!(g.on_mid(i * 70_000, 0.40 + 0.01 * i as f64, &cfg).is_none());
        }
    }

    #[test]
    fn a_jump_across_a_quiet_spell_trips() {
        let cfg = StrategyConfig::default();
        let mut g = Guard::default();
        assert!(g.on_mid(0, 0.50, &cfg).is_none());
        let later = (cfg.jump_window_s + 1) * 1000;
        assert_eq!(g.on_mid(later, 0.60, &cfg).expect("10 c since the last mid").reason, PullReason::Jump);
        // The trip cleared the history: the mid before the jump is not compared again (long after the cooldown).
        assert!(g.on_mid(later + 3_600_000, 0.60, &cfg).is_none());
    }

    #[test]
    fn the_mid_in_force_at_the_start_of_the_window_counts() {
        let cfg = StrategyConfig::default();
        let mut g = Guard::default();
        assert!(g.on_mid(0, 0.50, &cfg).is_none());
        assert!(g.on_mid(100_000, 0.52, &cfg).is_none(), "2 c");
        // The window starts at 70 s, when the mid was still 0.50.
        assert!(g.on_mid(130_000, 0.54, &cfg).is_some(), "4 c in the window");
    }

    #[test]
    fn a_drift_just_under_jump_c_per_window_does_not_trip() {
        let cfg = StrategyConfig::default();
        let mut g = Guard::default();
        for i in 0..30 {
            // 0.99 c every 20 s: 2.97 c in any 60 s. The mid older than the one set 60 s ago is not part of the window.
            assert!(g.on_mid(i * 20_000, 0.40 + 0.0099 * i as f64, &cfg).is_none(), "sample {i}");
        }
    }

    #[test]
    fn print_burst_trips() {
        let cfg = StrategyConfig::default();
        let mut g = Guard::default();
        for i in 0..7 {
            assert!(g.on_print(i * 1000, 10.0, &cfg).is_none());
        }
        assert_eq!(g.on_print(7000, 10.0, &cfg).expect("8th print").reason, PullReason::Burst);
        let mut g = Guard::default();
        assert_eq!(g.on_print(0, 6000.0, &cfg).expect("one big print").reason, PullReason::Burst);
    }

    #[test]
    fn state_reasons() {
        let cfg = StrategyConfig::default();
        let g = Guard::default();
        let mut b = book(dec!(0.45), dec!(0.49));
        b.last_update_ms = 1_000_000;
        assert_eq!(g.pull_reason(1_000_000, &b, Some(0.05), None, &cfg), Some(PullReason::MidOutOfBand));
        assert_eq!(g.pull_reason(1_000_000 + 121_000, &b, Some(0.47), None, &cfg), Some(PullReason::StaleBook));
        let end = Utc.timestamp_millis_opt(1_000_000 + 47 * 3_600_000).single().expect("ts");
        assert_eq!(g.pull_reason(1_000_000, &b, Some(0.47), Some(end), &cfg), Some(PullReason::NearResolution));
        assert_eq!(g.pull_reason(1_000_000, &YesBook::default(), None, None, &cfg), Some(PullReason::NoBook));
        assert_eq!(g.pull_reason(1_000_000, &b, Some(0.47), None, &cfg), None);
    }

    #[test]
    fn default_config_is_valid_and_bad_values_are_named() {
        assert!(StrategyConfig::default().validate().is_ok());
        let bad = StrategyConfig { size_mult: 0.5, ..StrategyConfig::default() };
        assert!(bad.validate().expect_err("bad").contains("size_mult"));
    }
    /// The pre-PM-03 `targets` body, kept verbatim as the identity reference.
    fn targets_before_pm03(m: &PmMarket, book: &YesBook, inv: Decimal, cfg: &StrategyConfig) -> Targets {
        let (Some(mid), Some(bb), Some(ba)) = (book.adj_mid(m.rewards.min_size), book.best_bid(), book.best_ask()) else {
            return Targets::default();
        };
        if bb >= ba || m.tick <= Decimal::ZERO {
            return Targets::default();
        }
        let offset = Decimal::from_f64(cfg.offset_c / 100.0).unwrap_or_default();
        let tick = m.tick;
        let v = m.rewards.max_spread_c / Decimal::ONE_HUNDRED;
        let size = quote_size(m, cfg);
        let mid_f = mid.to_f64().unwrap_or(0.5);
        let inv_f = inv.to_f64().unwrap_or(0.0);
        let size_f = size.to_f64().unwrap_or(0.0);
        let one_side = |side: BookSide| -> Option<Target> {
            let price = match side {
                BookSide::Bid => (((mid - offset) / tick).floor() * tick).min(ba - tick),
                BookSide::Ask => (((mid + offset) / tick).ceil() * tick).max(bb + tick),
            };
            let dist = match side {
                BookSide::Bid => mid - price,
                BookSide::Ask => price - mid,
            };
            if price <= Decimal::ZERO || price >= Decimal::ONE || dist < Decimal::ZERO || dist >= v {
                return None;
            }
            let after = match side {
                BookSide::Bid => inv_f + size_f,
                BookSide::Ask => inv_f - size_f,
            };
            let grows = worst_loss(after, mid_f) > worst_loss(inv_f, mid_f);
            if grows && worst_loss(after, mid_f) > cfg.max_worst_loss_usd {
                return None;
            }
            Some(Target { price: price.normalize(), size })
        };
        Targets { bid: one_side(BookSide::Bid), ask: one_side(BookSide::Ask) }
    }

    #[test]
    fn defaults_are_identical_to_the_pre_pm03_quotes() {
        // With every PM-03 flag at its default, cost basis and trend move are ignored.
        let cfg = StrategyConfig::default();
        let mut cases = 0;
        for tick in [dec!(0.01), dec!(0.001)] {
            let m = market(tick);
            for (bid, ask) in [(dec!(0.45), dec!(0.49)), (dec!(0.12), dec!(0.14)), (dec!(0.84), dec!(0.86)), (dec!(0.50), dec!(0.51))] {
                let b = book(bid, ask);
                for k in -20..=20 {
                    let inv = Decimal::from(k * 50);
                    for (cost, trend) in [(0.0, 0.0), (1e6, 40.0), (250.0, -40.0)] {
                        let st = InvState { inv, cost, trend_move_c: trend };
                        assert_eq!(targets(&m, &b, &st, &cfg), targets_before_pm03(&m, &b, inv, &cfg), "inv {inv} {bid}/{ask}");
                        cases += 1;
                    }
                }
            }
        }
        assert_eq!(cases, 2 * 4 * 41 * 3);
    }

    #[test]
    fn trend_guard_blocks_only_the_adding_side_against_the_move() {
        let m = market(dec!(0.01));
        let b = book(dec!(0.45), dec!(0.49));
        let cfg = StrategyConfig { trend_c: 5.0, ..StrategyConfig::default() };
        let rise = |inv| InvState { inv, cost: 0.0, trend_move_c: 30.0 };
        let fall = |inv| InvState { inv, cost: 0.0, trend_move_c: -30.0 };
        // A 30 c rise: flat or short, selling YES adds against it -> no ask; the bid quotes.
        for inv in [Decimal::ZERO, dec!(-200)] {
            let t = targets(&m, &b, &rise(inv), &cfg);
            assert!(t.ask.is_none() && t.bid.is_some(), "inv {inv}");
        }
        // Long: the ask reduces -> it quotes in a rise.
        let t = targets(&m, &b, &rise(dec!(200)), &cfg);
        assert!(t.ask.is_some() && t.bid.is_some());
        // A fall mirrors it.
        let t = targets(&m, &b, &fall(dec!(200)), &cfg);
        assert!(t.bid.is_none() && t.ask.is_some());
        let t = targets(&m, &b, &fall(dec!(-200)), &cfg);
        assert!(t.bid.is_some() && t.ask.is_some());
        // A move inside +-trend_c blocks nothing.
        let t = targets(&m, &b, &InvState { inv: Decimal::ZERO, cost: 0.0, trend_move_c: 5.0 }, &cfg);
        assert!(t.bid.is_some() && t.ask.is_some());
        // Off: the same 30 c rise changes nothing.
        let t = targets(&m, &b, &rise(Decimal::ZERO), &StrategyConfig::default());
        assert!(t.bid.is_some() && t.ask.is_some());
    }

    #[test]
    fn a_blocked_side_says_why_trend_or_cap_or_band() {
        let m = market(dec!(0.01));
        let b = book(dec!(0.45), dec!(0.49));
        let rise = |inv, cost| InvState { inv, cost, trend_move_c: 30.0 };
        // Trend: flat in a 30 c rise, the adding ask is blocked by the trend guard, the bid is not.
        let cfg = StrategyConfig { trend_c: 5.0, ..StrategyConfig::default() };
        let (t, why) = targets_why(&m, &b, &rise(Decimal::ZERO, 0.0), &cfg);
        assert!(t.bid.is_some() && t.ask.is_none());
        assert_eq!((why.bid, why.ask), (None, Some(SideBlock::Trend)));
        assert_eq!(SideBlock::Trend.as_str(), "trend");
        // Cap: short 200 at a 40 USD cost cap -> the adding ask is blocked by the cap, the reducing bid is not.
        let cap = StrategyConfig { cap_mode: CapMode::Cost, max_worst_loss_usd: 40.0, ..StrategyConfig::default() };
        let st = InvState { inv: dec!(-200), cost: 100.0, trend_move_c: 0.0 };
        let (t, why) = targets_why(&m, &b, &st, &cap);
        assert!(t.bid.is_some() && t.ask.is_none());
        assert_eq!((why.bid, why.ask), (None, Some(SideBlock::CapOrBand)));
        assert_eq!(SideBlock::CapOrBand.as_str(), "cap_or_band");
        // Both rules apply (short in a rise, over the cap): the trend guard is named first.
        let both = StrategyConfig { trend_c: 5.0, ..cap.clone() };
        let (_, why) = targets_why(&m, &b, &InvState { inv: dec!(-200), cost: 100.0, trend_move_c: 30.0 }, &both);
        assert_eq!(why.ask, Some(SideBlock::Trend));
        // Outside the reward band no price is quoted: not a trend, not a cap.
        let band = StrategyConfig { offset_c: 3.0, ..StrategyConfig::default() };
        let (t, why) = targets_why(&m, &book(dec!(0.45), dec!(0.55)), &InvState::default(), &band);
        assert_eq!(t, Targets::default());
        assert_eq!((why.bid, why.ask), (Some(SideBlock::CapOrBand), Some(SideBlock::CapOrBand)));
        // No usable book: nothing to explain.
        let (t, why) = targets_why(&m, &YesBook::default(), &InvState::default(), &cfg);
        assert_eq!((t, why), (Targets::default(), Blocks::default()));
    }

    #[test]
    fn targets_is_targets_why_without_the_reasons() {
        let m = market(dec!(0.01));
        let b = book(dec!(0.45), dec!(0.49));
        for cfg in [
            StrategyConfig::default(),
            StrategyConfig { trend_c: 5.0, ..StrategyConfig::default() },
            StrategyConfig { cap_mode: CapMode::Shares, cap_k: 1.0, ..StrategyConfig::default() },
            StrategyConfig { cap_mode: CapMode::Cost, max_worst_loss_usd: 30.0, ..StrategyConfig::default() },
        ] {
            for inv in [dec!(-300), dec!(-100), Decimal::ZERO, dec!(100), dec!(300)] {
                for trend_move_c in [-20.0, 0.0, 20.0] {
                    let st = InvState { inv, cost: inv.abs().to_f64().unwrap_or(0.0) * 0.5, trend_move_c };
                    let (t, why) = targets_why(&m, &b, &st, &cfg);
                    assert_eq!(targets(&m, &b, &st, &cfg), t);
                    // A side has either a quote or a reason (the book here is usable), never both.
                    assert_eq!(t.bid.is_some(), why.bid.is_none());
                    assert_eq!(t.ask.is_some(), why.ask.is_none());
                }
            }
        }
    }

    #[test]
    fn trend_move_uses_the_oldest_sample_within_the_window() {
        let cfg = StrategyConfig { trend_c: 5.0, trend_h: 6.0, jump_c: 99.0, ..StrategyConfig::default() };
        let h = 3_600_000;
        let mut g = Guard::default();
        assert!(g.trend_move_c(0, 0.40, &cfg).abs() < 1e-12, "no history -> 0");
        g.on_mid(0, 0.40, &cfg);
        // Updates inside a minute are not stored.
        g.on_mid(30_000, 0.90, &cfg);
        assert_eq!(g.trend.len(), 1);
        g.on_mid(2 * h, 0.45, &cfg);
        g.on_mid(4 * h, 0.55, &cfg);
        assert!((g.trend_move_c(5 * h, 0.70, &cfg) - 30.0).abs() < 1e-9);
        // At 7 h the 0 h sample is out of the window: the oldest is the 2 h one.
        assert!((g.trend_move_c(7 * h, 0.70, &cfg) - 25.0).abs() < 1e-9);
        g.on_mid(7 * h, 0.70, &cfg);
        assert_eq!(g.trend.len(), 3, "trimmed on push");
        // Off: no samples kept, no move reported.
        let off = StrategyConfig::default();
        let mut g = Guard::default();
        g.on_mid(0, 0.40, &off);
        assert!(g.trend.is_empty());
        assert!(g.trend_move_c(h, 0.70, &off).abs() < 1e-12);
    }

    #[test]
    fn shares_cap_limits_inventory_to_k_quote_sizes() {
        // Quote size 100, cap_k 2: |inventory after| <= 200.
        let m = market(dec!(0.01));
        let b = book(dec!(0.45), dec!(0.49));
        let cfg = StrategyConfig { cap_mode: CapMode::Shares, ..StrategyConfig::default() };
        let t = targets(&m, &b, &InvState::of(dec!(100)), &cfg);
        assert!(t.bid.is_some() && t.ask.is_some(), "100 -> 200 is inside");
        let t = targets(&m, &b, &InvState::of(dec!(200)), &cfg);
        assert!(t.bid.is_none() && t.ask.is_some(), "200 -> 300 is outside; the ask reduces");
        let t = targets(&m, &b, &InvState::of(dec!(-250)), &cfg);
        assert!(t.ask.is_none() && t.bid.is_some(), "already past the cap: only the reducing side");
        // Far below the old $300 mark cap (600 x 0.47 = $282) the shares cap already binds.
        let t = targets(&m, &b, &InvState::of(dec!(500)), &cfg);
        assert!(t.bid.is_none());
        let t = targets(&m, &b, &InvState::of(dec!(500)), &StrategyConfig::default());
        assert!(t.bid.is_some());
    }

    #[test]
    fn cost_cap_binds_where_the_mark_cap_shrinks_in_a_trend() {
        // PM-02 bug: short 400 YES sold near 0.47 (cost 400 x 0.53 = $212); the mid rises to 0.85.
        // At the mark the worst case is 400 x 0.15 = $60, so the mark cap keeps selling into the rise.
        let m = market(dec!(0.01));
        let b = book(dec!(0.84), dec!(0.86));
        let st = InvState { inv: dec!(-400), cost: 212.0, trend_move_c: 0.0 };
        let mark = StrategyConfig { max_worst_loss_usd: 200.0, ..StrategyConfig::default() };
        assert!(targets(&m, &b, &st, &mark).ask.is_some(), "mark: 500 x 0.15 = $75 < $200");
        let cost = StrategyConfig { cap_mode: CapMode::Cost, ..mark };
        let t = targets(&m, &b, &st, &cost);
        assert!(t.ask.is_none(), "cost: 212 + 100 x 0.15 > 200");
        assert!(t.bid.is_some(), "the reducing side quotes");
        // Under the cap the adding side quotes: flat, 100 x 0.85 = $85.
        assert!(targets(&m, &b, &InvState::default(), &cost).bid.is_some());
        // Long YES pays the mid per share: cost 150 + 100 x 0.85 > 200 -> no bid.
        let long = InvState { inv: dec!(150), cost: 150.0, trend_move_c: 0.0 };
        assert!(targets(&m, &b, &long, &cost).bid.is_none());
    }

    #[test]
    fn cost_cap_never_stops_the_side_that_closes_the_position() {
        // Quote 200 at mid 0.47 under a $110 cost cap: flat, both sides fit ($94 / $106).
        let m = market(dec!(0.01));
        let b = book(dec!(0.45), dec!(0.49));
        let cfg = StrategyConfig { cap_mode: CapMode::Cost, size_mult: 2.0, max_worst_loss_usd: 110.0, ..StrategyConfig::default() };
        let t = targets(&m, &b, &InvState::default(), &cfg);
        assert!(t.bid.is_some() && t.ask.is_some());
        // Short 40 after a partial fill (basis $21.20). The bid closes it and opens 160 YES: $75.20, inside the cap.
        // The basis it releases must not count, or both sides stop and the position is stuck.
        let st = InvState { inv: dec!(-40), cost: 21.2, trend_move_c: 0.0 };
        let t = targets(&m, &b, &st, &cfg);
        assert!(t.ask.is_none(), "21.2 + 200 x 0.53 > 110");
        assert!(t.bid.is_some(), "the closing side quotes");
        // The same from a long: 40 YES at $18.80, the ask closes them and buys 160 NO for $84.80.
        let st = InvState { inv: dec!(40), cost: 18.8, trend_move_c: 0.0 };
        assert!(targets(&m, &b, &st, &cfg).ask.is_some());
        // A flip whose new leg alone is over the cap stays blocked: (200 - 1) x 0.47 > 90.
        let tight = StrategyConfig { max_worst_loss_usd: 90.0, ..cfg };
        let st = InvState { inv: dec!(-1), cost: 0.53, trend_move_c: 0.0 };
        assert!(targets(&m, &b, &st, &tight).bid.is_none());
    }

    #[test]
    fn cost_basis_follows_fills() {
        let bid = BookSide::Bid;
        let ask = BookSide::Ask;
        // Buy 100 YES at 0.40, 100 more at 0.50: $90.
        let c = cost_after_fill(Decimal::ZERO, Decimal::ZERO, bid, dec!(0.40), dec!(100));
        let c = cost_after_fill(dec!(100), c, bid, dec!(0.50), dec!(100));
        assert_eq!(c, dec!(90));
        // Sell 50 of the 200: a quarter of the basis is released.
        let c = cost_after_fill(dec!(200), c, ask, dec!(0.60), dec!(50));
        assert_eq!(c, dec!(67.5));
        // Sell 250 from 150 long: flips to 100 short, opened at 1 - 0.70 = 0.30 per NO share.
        assert_eq!(cost_after_fill(dec!(150), c, ask, dec!(0.70), dec!(250)), dec!(30));
        // Closing exactly to flat clears it.
        assert_eq!(cost_after_fill(dec!(150), c, ask, dec!(0.70), dec!(150)), Decimal::ZERO);
        // Selling YES from flat buys NO at 1 - price.
        assert_eq!(cost_after_fill(Decimal::ZERO, Decimal::ZERO, ask, dec!(0.47), dec!(100)), dec!(53));
    }

    #[test]
    fn old_config_files_parse_with_the_guards_off() {
        let base = "offset_c: 1.0\nsize_mult: 1.0\nmax_worst_loss_usd: 300.0\nlatency_ms: 500\njump_c: 3.0\n\
                    jump_window_s: 60\nburst_prints: 8\nburst_shares: 5000.0\nburst_window_s: 30\ncooldown_s: 300\n\
                    stale_book_s: 600\nmid_min: 0.10\nmid_max: 0.90\nresolve_buffer_h: 48\n";
        let parse = |yaml: &str| -> StrategyConfig {
            ::config::Config::builder()
                .add_source(::config::File::from_str(yaml, ::config::FileFormat::Yaml))
                .build()
                .and_then(::config::Config::try_deserialize)
                .expect("parses")
        };
        let old = parse(base);
        assert_eq!(old.cap_mode, CapMode::Mark);
        assert!((old.cap_k - 2.0).abs() < 1e-12 && old.trend_c.abs() < 1e-12 && (old.trend_h - 6.0).abs() < 1e-12);
        let new = parse(&format!("{base}cap_mode: shares\ncap_k: 2.0\ntrend_c: 5.0\ntrend_h: 6.0\n"));
        assert_eq!(new.cap_mode, CapMode::Shares);
        assert!((new.trend_c - 5.0).abs() < 1e-12);
        assert!(new.validate().is_ok());
        assert_eq!(parse(&format!("{base}cap_mode: cost\n")).cap_mode, CapMode::Cost);
    }

    #[test]
    fn bad_guard_values_are_named() {
        let bad = StrategyConfig { cap_k: 0.5, ..StrategyConfig::default() };
        assert!(bad.validate().expect_err("bad").contains("cap_k"));
        let bad = StrategyConfig { trend_c: 5.0, trend_h: 0.0, ..StrategyConfig::default() };
        assert!(bad.validate().expect_err("bad").contains("trend_h"));
    }
}
