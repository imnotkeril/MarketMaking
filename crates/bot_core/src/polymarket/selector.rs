//! Market selector (S5-Q01): which rewarded markets to make.
//!
//! Filters (cheap, from the rewards listing): two outcomes, a pool of at least
//! `min_pool_per_day`, last price inside the strategy's mid band, an end date
//! beyond `min_days_to_end`, a 1-day price change no larger than
//! `max_abs_day_change` (a calm market is cheaper to hold), and a band `v`
//! wide enough for our offset. The best `prefilter` by pool are then scored
//! against their live book: our two-sided quote's `Q_min` vs the displayed
//! crowd's -> estimated share -> estimated $/day = pool x share. The top
//! `max_markets` with at least `min_est_reward_day` are made.

use chrono::{DateTime, Utc};
use rust_decimal::prelude::ToPrimitive;
use serde::Deserialize;

use super::book::YesBook;
use super::rewards::{qmin, score_side, share};
use super::strategy::{targets, InvState, StrategyConfig};
use super::types::{BookSide, PmMarket};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectorConfig {
    pub max_markets: usize,
    pub prefilter: usize,
    pub min_pool_per_day: f64,
    pub min_days_to_end: i64,
    pub max_abs_day_change: f64,
    pub min_est_reward_day: f64,
    pub reselect_hours: i64,
}

impl Default for SelectorConfig {
    fn default() -> Self {
        Self {
            max_markets: 8,
            prefilter: 40,
            min_pool_per_day: 50.0,
            min_days_to_end: 3,
            max_abs_day_change: 0.10,
            min_est_reward_day: 1.0,
            reselect_hours: 6,
        }
    }
}

/// Why a listed market was not taken.
#[must_use]
pub fn reject_reason(m: &PmMarket, now: DateTime<Utc>, cfg: &SelectorConfig, strat: &StrategyConfig) -> Option<&'static str> {
    if m.rewards.rate_per_day < cfg.min_pool_per_day {
        return Some("pool too small");
    }
    if m.price < strat.mid_min || m.price > strat.mid_max {
        return Some("price outside the mid band");
    }
    if m.end_date.is_some_and(|end| (end - now).num_days() < cfg.min_days_to_end) {
        return Some("ends too soon");
    }
    if m.one_day_change.abs() > cfg.max_abs_day_change {
        return Some("moved too much today");
    }
    let v_c = m.rewards.max_spread_c.to_f64().unwrap_or(0.0);
    if v_c <= strat.offset_c {
        return Some("reward band narrower than our offset");
    }
    None
}

/// Estimated share and $/day of our quote on a market's current book.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Estimate {
    pub our_q: f64,
    pub crowd_q: f64,
    pub share: f64,
    pub reward_day: f64,
}

#[must_use]
pub fn estimate(m: &PmMarket, book: &YesBook, strat: &StrategyConfig) -> Option<Estimate> {
    let mid = book.adj_mid(m.rewards.min_size)?.to_f64()?;
    let v_c = m.rewards.max_spread_c.to_f64()?;
    let t = targets(m, book, &InvState::default(), strat);
    let px = |o: Option<super::strategy::Target>| o.and_then(|t| Some((t.price.to_f64()?, t.size.to_f64()?)));
    let our_q = qmin(
        score_side(px(t.bid), mid, v_c, true),
        score_side(px(t.ask), mid, v_c, false),
        mid,
    );
    let lv = |side| book.levels(side).filter_map(|(p, s)| Some((p.to_f64()?, s.to_f64()?))).collect::<Vec<_>>();
    let crowd_q = qmin(
        score_side(lv(BookSide::Bid), mid, v_c, true),
        score_side(lv(BookSide::Ask), mid, v_c, false),
        mid,
    );
    let sh = share(our_q, crowd_q);
    Some(Estimate { our_q, crowd_q, share: sh, reward_day: m.rewards.rate_per_day * sh })
}

/// A scored candidate (also shown on the dashboard).
#[derive(Debug, Clone)]
pub struct Candidate {
    pub market: PmMarket,
    pub estimate: Option<Estimate>,
    pub reject: Option<&'static str>,
    pub selected: bool,
}

/// Ranks scored candidates and marks the selection. `keep` are condition ids
/// that must stay selected (open inventory), ahead of the ranking.
pub fn select(cands: &mut [Candidate], keep: &[String], cfg: &SelectorConfig) {
    cands.sort_by(|a, b| {
        let ra = a.estimate.map_or(-1.0, |e| e.reward_day);
        let rb = b.estimate.map_or(-1.0, |e| e.reward_day);
        rb.total_cmp(&ra)
    });
    let mut n = 0;
    for c in cands.iter_mut() {
        if keep.contains(&c.market.condition_id) {
            c.selected = true;
            n += 1;
        }
    }
    for c in cands.iter_mut() {
        if n >= cfg.max_markets {
            break;
        }
        if c.selected || c.reject.is_some() {
            continue;
        }
        match c.estimate {
            Some(e) if e.reward_day >= cfg.min_est_reward_day => {
                c.selected = true;
                n += 1;
            }
            Some(_) => c.reject = Some("estimated reward too small"),
            None => c.reject = Some("no two-sided book"),
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;

    use super::*;
    use crate::polymarket::types::RewardParams;

    fn market(id: &str, pool: f64) -> PmMarket {
        PmMarket {
            condition_id: id.into(),
            question: id.into(),
            slug: id.into(),
            yes_token: format!("{id}Y"),
            no_token: format!("{id}N"),
            outcomes: ["Yes".into(), "No".into()],
            tick: dec!(0.01),
            min_order_size: dec!(5),
            rewards: RewardParams { rate_per_day: pool, min_size: dec!(100), max_spread_c: dec!(3) },
            end_date: None,
            price: 0.5,
            volume_24h: 0.0,
            competitiveness: 0.0,
            one_day_change: 0.0,
        }
    }

    fn book(crowd: Decimal) -> YesBook {
        let mut b = YesBook::default();
        b.snapshot(&[(dec!(0.49), crowd)], &[(dec!(0.51), crowd)], 0);
        b
    }

    #[test]
    fn filters_name_the_reason() {
        let now = Utc::now();
        let s = StrategyConfig::default();
        let c = SelectorConfig::default();
        assert_eq!(reject_reason(&market("a", 10.0), now, &c, &s), Some("pool too small"));
        let m = PmMarket { price: 0.95, ..market("a", 500.0) };
        assert_eq!(reject_reason(&m, now, &c, &s), Some("price outside the mid band"));
        let m = PmMarket { end_date: Some(now + Duration::days(1)), ..market("a", 500.0) };
        assert_eq!(reject_reason(&m, now, &c, &s), Some("ends too soon"));
        let m = PmMarket { one_day_change: -0.2, ..market("a", 500.0) };
        assert_eq!(reject_reason(&m, now, &c, &s), Some("moved too much today"));
        assert_eq!(reject_reason(&market("a", 500.0), now, &c, &s), None);
    }

    #[test]
    fn estimate_is_pool_times_share_vs_the_crowd() {
        let s = StrategyConfig::default();
        // mid 0.50, our 100 x 0.49 / 0.51 (1 c, v 3): 100 x (2/3)^2 each side.
        // crowd 300 at the same prices: 300 x (2/3)^2 -> share 1/4.
        let e = estimate(&market("a", 400.0), &book(dec!(300)), &s).expect("estimate");
        assert!((e.share - 0.25).abs() < 1e-9, "{e:?}");
        assert!((e.reward_day - 100.0).abs() < 1e-6);
    }

    #[test]
    fn selection_ranks_by_estimated_reward_and_keeps_inventory() {
        let s = StrategyConfig::default();
        let mk = |id: &str, pool: f64, crowd: Decimal| {
            let m = market(id, pool);
            let e = estimate(&m, &book(crowd), &s);
            Candidate { market: m, estimate: e, reject: None, selected: false }
        };
        let mut c = vec![mk("small", 100.0, dec!(100)), mk("big", 1000.0, dec!(900)), mk("crowded", 1000.0, dec!(100_000)), mk("held", 60.0, dec!(100_000))];
        let cfg = SelectorConfig { max_markets: 2, ..SelectorConfig::default() };
        select(&mut c, &["held".to_string()], &cfg);
        let picked: Vec<&str> = c.iter().filter(|c| c.selected).map(|c| c.market.condition_id.as_str()).collect();
        // big: 1000 x 0.1 = 100/day; small: 100 x 0.5 = 50/day; held kept regardless.
        assert_eq!(picked, vec!["big", "held"]);
        assert_eq!(c[0].market.condition_id, "big");
    }
}
