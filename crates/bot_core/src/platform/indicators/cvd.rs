//! Cumulative volume delta (F2-08): + buy-aggressor volume, - sell-aggressor
//! volume, optionally reset at each UTC day.

use rust_decimal::Decimal;

use super::footprint::FootprintBar;
use super::{Indicator, Print};

const DAY_MS: i64 = 86_400_000;

/// Streaming CVD.
#[derive(Debug, Clone, Default)]
pub struct Cvd {
    reset_daily: bool,
    day: Option<i64>,
    cum: Decimal,
}

impl Cvd {
    #[must_use]
    pub const fn new(reset_daily: bool) -> Self {
        Self { reset_daily, day: None, cum: Decimal::ZERO }
    }
}

impl Indicator for Cvd {
    type Output = Decimal;

    fn on_print(&mut self, p: &Print) {
        let day = p.ts.div_euclid(DAY_MS);
        if self.reset_daily && self.day.is_some_and(|d| d != day) {
            self.cum = Decimal::ZERO;
        }
        self.day = Some(day);
        self.cum += p.signed();
    }

    fn output(&self) -> Decimal {
        self.cum
    }
}

/// CVD per bar: the bar's delta and the running total at its close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CvdPoint {
    pub ts: i64,
    pub delta: Decimal,
    pub cum: Decimal,
}

/// CVD from footprint bars; with `reset_daily` the total restarts on the
/// first bar of each UTC day (by bar open time).
#[must_use]
pub fn from_bars(bars: &[FootprintBar], reset_daily: bool) -> Vec<CvdPoint> {
    let mut cum = Decimal::ZERO;
    let mut day = None;
    bars.iter()
        .map(|b| {
            let d = b.open_ts.div_euclid(DAY_MS);
            if reset_daily && day.is_some_and(|x| x != d) {
                cum = Decimal::ZERO;
            }
            day = Some(d);
            let delta = b.delta();
            cum += delta;
            CvdPoint { ts: b.open_ts, delta, cum }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::indicators::footprint::{BarSpec, Footprint, FootprintCfg};
    use crate::platform::indicators::testutil::p;
    use rust_decimal_macros::dec;

    #[test]
    fn should_sign_volume_by_aggressor_and_reset_per_utc_day() {
        let pr = [p(1, "10", "3", true), p(2, "10", "5", false), p(DAY_MS - 1, "10", "1", true), p(DAY_MS + 5, "10", "2", true)];
        let mut plain = Cvd::new(false);
        let mut daily = Cvd::new(true);
        for x in &pr[..3] {
            plain.on_print(x);
            daily.on_print(x);
        }
        assert_eq!(plain.output(), dec!(-1), "3 bought - 5 sold + 1 bought");
        plain.on_print(&pr[3]);
        daily.on_print(&pr[3]);
        assert_eq!((plain.output(), daily.output()), (dec!(1), dec!(2)));

        let mut f = Footprint::new(FootprintCfg::new(BarSpec::Time { ms: 60_000 }, dec!(1)));
        for x in &pr {
            f.on_print(x);
        }
        let bars = f.into_bars();
        let c = from_bars(&bars, false);
        assert_eq!(c.iter().map(|x| (x.delta, x.cum)).collect::<Vec<_>>(), vec![(dec!(-2), dec!(-2)), (dec!(1), dec!(-1)), (dec!(2), dec!(1))]);
        let c = from_bars(&bars, true);
        assert_eq!(c[2].cum, dec!(2), "new UTC day restarts the total");
    }
}
