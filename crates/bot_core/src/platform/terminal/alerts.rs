//! Alerts of the manual terminal (TERM-04), kept by the server so that they
//! work with the page closed. An alert fires once, then it is off until the
//! owner arms it again. It never sends an order.
//!
//! A `price` or `level` alert compares every trade with the price it was armed
//! at ([`Seen::price`]): it fires when the trades come into the zone or jump
//! over it, so neither arming nor the first price after a restart fires by
//! itself. That price is stored; a first price after a restart that is already
//! in or beyond the zone means the level was reached while the process was
//! down, and the alert says so. A level that was reached and left again in
//! that time is not noticed: nobody was watching.
//!
//! A `density` alert leaves out the walls that stood when it was armed
//! ([`Seen::walls`]) until they are gone. How long a wall stands is counted
//! from when it was first seen as a density, not from the age of its price
//! level: a small old level can grow into a wall at any time.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use dashboard_api::serializers::TmAlertDto;
use dashboard_api::terminal::{AlertRule, Near};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use shared_core::math::decimal::to_f64;

use super::book::{density_mode, WallCfg};
use crate::platform::indicators::density::Density;

/// Alerts of the account, armed or not.
pub const MAX_ALERTS: usize = 50;
/// Without a book for longer than this nothing is known about the walls meanwhile: they start to stand again.
const MAX_BLIND_MS: i64 = 15_000;

/// A wall: side (`true` = bid) and row price.
type Wall = (bool, Decimal);

/// What an armed alert compares with; stored with it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    /// Price when armed (the first one after, when there was none).
    pub price: Option<Decimal>,
    /// Walls that were there when armed and still are; `None`: no book was seen yet.
    pub walls: Option<BTreeSet<Wall>>,
}

/// How an alert fired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fired {
    pub at: DateTime<Utc>,
    pub price: Decimal,
    pub text: String,
    /// The price got there while the process was down.
    pub while_down: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub id: String,
    pub symbol: String,
    pub rule: AlertRule,
    pub note: String,
    pub created_at: DateTime<Utc>,
    pub armed_at: DateTime<Utc>,
    pub seen: Seen,
    /// `None`: armed.
    pub fired: Option<Fired>,
    /// Since when each wall stands (ms), and when the book was last seen.
    pub(super) standing: BTreeMap<Wall, i64>,
    pub(super) book_ts: Option<i64>,
    /// Read from the database and no price seen since.
    pub(super) restored: bool,
}

impl Alert {
    /// An armed alert; `last`: the last trade price, if there is one.
    #[must_use]
    pub fn new(id: String, symbol: String, rule: AlertRule, note: String, last: Option<Decimal>, now: DateTime<Utc>) -> Self {
        Self {
            id,
            symbol,
            rule,
            note,
            created_at: now,
            armed_at: now,
            seen: Seen { price: last, walls: None },
            fired: None,
            standing: BTreeMap::new(),
            book_ts: None,
            restored: false,
        }
    }

    #[must_use]
    pub const fn armed(&self) -> bool {
        self.fired.is_none()
    }

    /// The book view a density alert needs.
    #[must_use]
    pub fn wall_cfg(&self) -> Option<WallCfg> {
        match &self.rule {
            AlertRule::Density { step, mode, big, huge, .. } => Some(WallCfg { step: *step, mode: density_mode(mode, *big, *huge) }),
            _ => None,
        }
    }

    /// Takes a trade. `true` when something that is stored changed.
    pub fn on_price(&mut self, price: Decimal, tick: Decimal, now: DateTime<Utc>) -> bool {
        let (level, near) = match &self.rule {
            AlertRule::Price { price } => (*price, Decimal::ZERO),
            AlertRule::Level { price, near: Near::Ticks(t) } => (*price, tick * Decimal::from(*t)),
            AlertRule::Level { price, near: Near::Pct(p) } => (*price, *price * *p / Decimal::ONE_HUNDRED),
            AlertRule::Density { .. } => return false,
        };
        if !self.armed() {
            return false;
        }
        // Above the zone, below it, or in it.
        let side = |p: Decimal| match p - level {
            d if d > near => Ordering::Greater,
            d if d < -near => Ordering::Less,
            _ => Ordering::Equal,
        };
        let while_down = std::mem::take(&mut self.restored);
        let here = side(price);
        match self.seen.price.map(side) {
            Some(from) if from == here => return false,
            None | Some(Ordering::Equal) => {
                self.seen.price = Some(price);
                return true;
            }
            Some(_) => {}
        }
        let (s, at, last) = (&self.symbol, level.normalize(), price.normalize());
        let text = if while_down {
            format!("{s} got to {at} while the terminal was down (now {last})")
        } else if here != Ordering::Equal {
            format!("{s} went through {at} (last {last})")
        } else if near.is_zero() {
            format!("{s} reached {at}")
        } else {
            format!("{s} is near {at} (last {last})")
        };
        self.fired = Some(Fired { at: now, price, text, while_down });
        true
    }

    /// Takes the densities of the book at `ts` (ms). `true` when something that is stored changed.
    pub fn on_walls(&mut self, walls: &[Density], price: Decimal, ts: i64, now: DateTime<Utc>) -> bool {
        let AlertRule::Density { within_pct, huge_only, secs, .. } = &self.rule else { return false };
        if !self.armed() || self.book_ts.is_some_and(|last| ts <= last) {
            return false;
        }
        let walls: BTreeMap<Wall, &Density> = walls.iter().filter(|d| d.huge || !huge_only).map(|d| ((d.bid, d.price), d)).collect();
        if self.book_ts.is_some_and(|last| ts - last > MAX_BLIND_MS) {
            self.standing.clear();
        }
        self.book_ts = Some(ts);
        self.standing.retain(|w, _| walls.contains_key(w));
        for w in walls.keys() {
            self.standing.entry(*w).or_insert(ts);
        }
        let away = |w: &Wall| (w.1 - price).abs() * Decimal::ONE_HUNDRED;
        let near: BTreeSet<Wall> = walls.keys().filter(|w| away(w) <= *within_pct * price).copied().collect();
        let Some(known) = &mut self.seen.walls else {
            self.seen.walls = Some(near);
            return true;
        };
        let before = known.len();
        known.retain(|w| near.contains(w));
        let changed = known.len() != before;
        let stood = |w: &Wall| self.standing.get(w).is_some_and(|since| ts - since >= i64::from(*secs) * 1000);
        let Some(w) = near.iter().filter(|w| !known.contains(*w) && stood(w)).min_by_key(|w| away(w)) else { return changed };
        let d = walls[w];
        let text = format!(
            "{} {} {} density {} at {} stood {secs} s, {}% from the price",
            self.symbol,
            if d.huge { "huge" } else { "big" },
            if d.bid { "bid" } else { "ask" },
            d.size.normalize(),
            d.price.normalize(),
            (away(w) / price).round_dp(2).normalize(),
        );
        self.fired = Some(Fired { at: now, price: d.price, text, while_down: false });
        true
    }

    #[must_use]
    pub fn dto(&self, watched: bool) -> TmAlertDto {
        let ms = |t: DateTime<Utc>| t.timestamp_millis();
        let base = TmAlertDto {
            id: self.id.clone(),
            symbol: self.symbol.clone(),
            note: self.note.clone(),
            armed: self.armed(),
            armed_at: ms(self.armed_at),
            watched,
            created: ms(self.created_at),
            fired_at: self.fired.as_ref().map(|f| ms(f.at)),
            fired_price: self.fired.as_ref().map(|f| to_f64(f.price)),
            text: self.fired.as_ref().map(|f| f.text.clone()),
            while_down: self.fired.as_ref().is_some_and(|f| f.while_down),
            ..TmAlertDto::default()
        };
        match &self.rule {
            AlertRule::Price { price } => TmAlertDto { kind: "price".into(), price: Some(to_f64(*price)), ..base },
            AlertRule::Level { price, near } => {
                let (ticks, pct) = match near {
                    Near::Ticks(t) => (Some(*t), None),
                    Near::Pct(p) => (None, Some(to_f64(*p))),
                };
                TmAlertDto { kind: "level".into(), price: Some(to_f64(*price)), ticks, pct, ..base }
            }
            AlertRule::Density { within_pct, huge_only, secs, step, mode, big, huge } => TmAlertDto {
                kind: "density".into(),
                pct: Some(to_f64(*within_pct)),
                huge_only: *huge_only,
                secs: Some(*secs),
                step: Some(*step),
                mode: Some(mode.clone()),
                big: Some(to_f64(*big)),
                huge: Some(to_f64(*huge)),
                ..base
            },
        }
    }
}

/// The alerts of the account, oldest first, and which of them still have to be stored.
#[derive(Debug, Default)]
pub struct Alerts {
    list: Vec<Alert>,
    dirty: BTreeSet<String>,
}

impl Alerts {
    #[must_use]
    pub fn restored(list: Vec<Alert>) -> Self {
        Self { list, dirty: BTreeSet::new() }
    }

    #[must_use]
    pub fn all(&self) -> &[Alert] {
        &self.list
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Alert> {
        self.list.iter().find(|a| a.id == id)
    }

    /// Adds an alert, or puts a changed one in the place of the old.
    pub fn put(&mut self, alert: Alert) {
        self.dirty.remove(&alert.id);
        match self.list.iter_mut().find(|a| a.id == alert.id) {
            Some(a) => *a = alert,
            None => self.list.push(alert),
        }
    }

    pub fn remove(&mut self, id: &str) {
        self.list.retain(|a| a.id != id);
        self.dirty.remove(id);
    }

    /// Symbols with an armed alert: they need a feed.
    #[must_use]
    pub fn symbols(&self) -> BTreeSet<&str> {
        self.list.iter().filter(|a| a.armed()).map(|a| a.symbol.as_str()).collect()
    }

    /// Book views the armed density alerts of `symbol` need.
    #[must_use]
    pub fn walls_wanted(&self, symbol: &str) -> Vec<WallCfg> {
        let mut out: Vec<WallCfg> = Vec::new();
        for c in self.list.iter().filter(|a| a.armed() && a.symbol == symbol).filter_map(Alert::wall_cfg) {
            if !out.contains(&c) {
                out.push(c);
            }
        }
        out
    }

    /// Hands something to the armed alerts of `symbol`; `true` when one fired.
    fn feed(&mut self, symbol: &str, mut f: impl FnMut(&mut Alert) -> bool) -> bool {
        let mut fired = false;
        for a in self.list.iter_mut().filter(|a| a.armed() && a.symbol == symbol) {
            if f(a) {
                self.dirty.insert(a.id.clone());
            }
            if let Some(x) = &a.fired {
                tracing::info!(id = %a.id, text = %x.text, "terminal alert fired");
                fired = true;
            }
        }
        fired
    }

    /// A trade of `symbol`; `true` when an alert fired.
    pub fn on_price(&mut self, symbol: &str, price: Decimal, tick: Decimal, now: DateTime<Utc>) -> bool {
        self.feed(symbol, |a| a.on_price(price, tick, now))
    }

    /// The walls of `symbol` as `cfg` sees them; `true` when an alert fired.
    pub fn on_walls(&mut self, symbol: &str, cfg: &WallCfg, walls: &[Density], price: Decimal, ts: i64, now: DateTime<Utc>) -> bool {
        self.feed(symbol, |a| a.wall_cfg().as_ref() == Some(cfg) && a.on_walls(walls, price, ts, now))
    }

    /// Alerts that changed since they were stored.
    #[must_use]
    pub fn unsaved(&self) -> Vec<Alert> {
        self.list.iter().filter(|a| self.dirty.contains(&a.id)).cloned().collect()
    }

    pub fn saved(&mut self, id: &str) {
        self.dirty.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    const TICK: Decimal = dec!(0.1);

    fn t(ms: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(1_765_000_000_000 + ms).unwrap()
    }

    fn alert(rule: AlertRule, last: Option<Decimal>) -> Alert {
        Alert::new("a".into(), "BTCUSDT".into(), rule, String::new(), last, t(0))
    }

    fn price(last: Option<Decimal>) -> Alert {
        alert(AlertRule::Price { price: dec!(100) }, last)
    }

    fn level(near: Near, last: Option<Decimal>) -> Alert {
        alert(AlertRule::Level { price: dec!(100), near }, last)
    }

    /// The price it fired at while `prices` came in.
    fn run(a: &mut Alert, prices: &[Decimal]) -> Option<Decimal> {
        for p in prices {
            a.on_price(*p, TICK, t(1));
        }
        a.fired.as_ref().map(|f| f.price)
    }

    /// As the next process reads it from the database.
    fn restart(a: &Alert) -> Alert {
        let seen = serde_json::from_str(&serde_json::to_string(&a.seen).unwrap()).unwrap();
        Alert { seen, standing: BTreeMap::new(), book_ts: None, restored: true, ..a.clone() }
    }

    #[test]
    fn a_price_alert_fires_once_from_either_side() {
        for (from, path, at) in [
            (dec!(99), [dec!(99.9), dec!(100), dec!(99)], dec!(100)),
            (dec!(101), [dec!(100.1), dec!(99.9), dec!(101)], dec!(99.9)),
        ] {
            let mut a = price(Some(from));
            assert_eq!(run(&mut a, &path[..1]), None, "not there yet");
            assert_eq!(run(&mut a, &path), Some(at));
            let first = a.fired.clone();
            assert!(!a.on_price(dec!(100), TICK, t(9)), "off after it fired");
            assert_eq!(a.fired, first);
            assert!(!first.unwrap().while_down);
        }
    }

    #[test]
    fn arming_does_not_fire() {
        // The same price again, the price on the level itself, and no price yet.
        assert_eq!(run(&mut price(Some(dec!(101))), &[dec!(101), dec!(100.5)]), None);
        let mut on_it = price(Some(dec!(100)));
        assert_eq!(run(&mut on_it, &[dec!(100), dec!(100.2), dec!(100.4)]), None, "it left the level");
        assert_eq!(run(&mut on_it, &[dec!(100)]), Some(dec!(100)), "and came back");
        let mut blind = price(None);
        assert_eq!(run(&mut blind, &[dec!(102), dec!(100.1)]), None, "the first price is the one to compare with");
        assert_eq!(run(&mut blind, &[dec!(99)]), Some(dec!(99)));
    }

    #[test]
    fn a_level_alert_fires_near_the_level() {
        let mut a = level(Near::Ticks(5), Some(dec!(101)));
        assert_eq!(run(&mut a, &[dec!(100.6)]), None);
        assert_eq!(run(&mut a, &[dec!(100.5)]), Some(dec!(100.5)));
        let mut a = level(Near::Pct(dec!(1)), Some(dec!(95)));
        assert_eq!(run(&mut a, &[dec!(98.9)]), None);
        assert_eq!(run(&mut a, &[dec!(99)]), Some(dec!(99)));
        let mut inside = level(Near::Ticks(5), Some(dec!(100.2)));
        assert_eq!(run(&mut inside, &[dec!(100.1), dec!(99.9), dec!(99)]), None, "it was near when armed");
        assert_eq!(run(&mut inside, &[dec!(99.5)]), Some(dec!(99.5)));
    }

    #[test]
    fn a_gap_through_the_level_fires() {
        let mut a = level(Near::Ticks(5), Some(dec!(110)));
        assert_eq!(run(&mut a, &[dec!(90)]), Some(dec!(90)));
        assert!(a.fired.unwrap().text.contains("went through 100"));
        assert_eq!(run(&mut price(Some(dec!(90))), &[dec!(110)]), Some(dec!(110)));
    }

    #[test]
    fn the_first_price_after_a_restart_fires_only_when_the_level_was_crossed_meanwhile() {
        let mut armed = price(Some(dec!(101)));
        run(&mut armed, &[dec!(105)]);
        let mut same_side = restart(&armed);
        assert_eq!(run(&mut same_side, &[dec!(100.1)]), None);
        assert_eq!(run(&mut same_side, &[dec!(99)]), Some(dec!(99)));
        assert!(!same_side.fired.unwrap().while_down, "that one was seen");
        let mut crossed = restart(&armed);
        assert_eq!(run(&mut crossed, &[dec!(99)]), Some(dec!(99)));
        let f = crossed.fired.unwrap();
        assert!(f.while_down && f.text.contains("while the terminal was down"), "{f:?}");
        // Armed before there was any price: nothing to compare with.
        let mut blind = restart(&price(None));
        assert_eq!(run(&mut blind, &[dec!(99)]), None);
    }

    fn wall(price: Decimal, huge: bool) -> Density {
        // An old price level: only since when it is a density may count.
        Density { price, size: dec!(50), bid: price < dec!(100), huge, since: 0, touches: 0 }
    }

    fn density(huge_only: bool, secs: u32) -> Alert {
        let (step, mode, big, huge) = (1, "median".to_string(), dec!(20), dec!(60));
        alert(AlertRule::Density { within_pct: dec!(1), huge_only, secs, step, mode, big, huge }, None)
    }

    /// Shows `walls` once a second in `from..to`; the second it fired at.
    fn show(a: &mut Alert, walls: &[Density], from: i64, to: i64) -> Option<i64> {
        for s in from..to {
            a.on_walls(walls, dec!(100), s * 1000, t(s * 1000));
            if let Some(f) = &a.fired {
                return Some(f.at.timestamp() - t(0).timestamp());
            }
        }
        None
    }

    #[test]
    fn a_density_alert_fires_once_when_a_new_wall_has_stood_long_enough() {
        let mut a = density(false, 5);
        assert_eq!(show(&mut a, &[], 0, 3), None);
        assert_eq!(show(&mut a, &[wall(dec!(99.5), false)], 3, 8), None, "4 s");
        assert_eq!(show(&mut a, &[wall(dec!(99.5), false)], 8, 20), Some(8), "5 s");
        let f = a.fired.clone().unwrap();
        assert!(f.price == dec!(99.5) && f.text.contains("bid") && f.text.contains("5 s"), "{f:?}");
        assert!(!a.on_walls(&[wall(dec!(99.6), true)], dec!(100), 90_000, t(90_000)));
        assert_eq!(a.fired, Some(f));
    }

    #[test]
    fn a_wall_that_goes_away_starts_again() {
        let mut a = density(false, 5);
        show(&mut a, &[], 0, 1);
        assert_eq!(show(&mut a, &[wall(dec!(99.5), false)], 1, 5), None);
        assert_eq!(show(&mut a, &[], 5, 6), None);
        assert_eq!(show(&mut a, &[wall(dec!(99.5), false)], 6, 30), Some(11));
    }

    #[test]
    fn a_density_alert_looks_at_distance_and_size() {
        let mut a = density(true, 0);
        show(&mut a, &[], 0, 1);
        assert_eq!(show(&mut a, &[wall(dec!(99.5), false), wall(dec!(98.9), true)], 1, 9), None, "not huge; too far");
        assert_eq!(show(&mut a, &[wall(dec!(101), true)], 9, 12), Some(9));
    }

    #[test]
    fn a_wall_that_stood_when_armed_does_not_fire_until_it_was_gone() {
        let old = wall(dec!(99.5), true);
        let mut a = density(false, 2);
        assert_eq!(show(&mut a, &[old], 0, 60), None);
        // Nor after a restart, when the process sees it for the first time.
        let mut b = restart(&a);
        assert_eq!(show(&mut b, &[old], 100, 160), None);
        assert_eq!(show(&mut b, &[old, wall(dec!(100.5), false)], 160, 200), Some(162), "a new one does");
        show(&mut a, &[], 60, 61);
        assert_eq!(show(&mut a, &[old], 61, 90), Some(63));
    }

    #[test]
    fn a_wall_does_not_stand_while_there_is_no_book() {
        let mut a = density(false, 30);
        show(&mut a, &[], 0, 1);
        assert_eq!(show(&mut a, &[wall(dec!(99.5), false)], 1, 11), None);
        assert_eq!(show(&mut a, &[wall(dec!(99.5), false)], 100, 129), None, "the book was away for 90 s");
        assert_eq!(show(&mut a, &[wall(dec!(99.5), false)], 129, 140), Some(130));
        // A frozen book is no proof either.
        let mut a = density(false, 5);
        show(&mut a, &[], 0, 1);
        for _ in 0..60 {
            a.on_walls(&[wall(dec!(99.5), false)], dec!(100), 1000, t(1000));
        }
        assert!(a.armed());
    }

    #[test]
    fn the_list_names_symbols_and_book_views_of_armed_alerts_only() {
        let mut l = Alerts::default();
        let named = |id: &str, symbol: &str, a: Alert| Alert { id: id.into(), symbol: symbol.into(), ..a };
        l.put(named("p", "BTCUSDT", price(Some(dec!(99)))));
        l.put(named("d1", "ETHUSDT", density(false, 1)));
        l.put(named("d2", "ETHUSDT", density(true, 9)));
        assert_eq!(l.symbols().into_iter().collect::<Vec<_>>(), ["BTCUSDT", "ETHUSDT"]);
        assert_eq!((l.walls_wanted("ETHUSDT").len(), l.walls_wanted("BTCUSDT").len()), (1, 0), "one view for both");
        assert!(!l.on_price("ETHUSDT", dec!(101), TICK, t(1)), "another symbol");
        assert!(l.on_price("BTCUSDT", dec!(101), TICK, t(1)));
        assert_eq!(l.symbols().into_iter().collect::<Vec<_>>(), ["ETHUSDT"]);
        assert!(l.unsaved().iter().any(|a| a.id == "p"));
        l.saved("p");
        assert!(!l.unsaved().iter().any(|a| a.id == "p"));
        assert!(!l.on_price("BTCUSDT", dec!(99), TICK, t(2)));
    }
}
