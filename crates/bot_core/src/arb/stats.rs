//! S6-ARB route statistics: time-in-positive, episodes, the edge histogram,
//! the $/h upper bound (as `research/s4_arbitrage/cross_exchange.py`: the
//! first tick of each positive episode, net x executable notional), the
//! per-minute aggregate and the EWMA mid-return variance behind the latency
//! haircut.

/// Histogram bin edges (bps) of the zero-fee edge; 16 bins incl. both tails.
pub const HIST_EDGES: [f64; 15] = [-20.0, -10.0, -5.0, -3.0, -2.0, -1.0, -0.5, 0.0, 0.5, 1.0, 2.0, 3.0, 5.0, 10.0, 20.0];
pub const HIST_BINS: usize = HIST_EDGES.len() + 1;

/// Which cost set an episode / would-trade is judged under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FeeCase {
    /// Lowest retail taker fees on every leg.
    Retail,
    /// Zero fees (what a fee-free, co-located taker would see).
    ZeroFee,
}

impl FeeCase {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Retail => "retail",
            Self::ZeroFee => "zero_fee",
        }
    }
}

/// One positive episode (consecutive ticks with edge > 0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Episode {
    pub start_ms: i64,
    pub first_bps: f64,
    pub peak_bps: f64,
    pub notional: f64,
}

/// What one tick changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TickEvents {
    /// Episodes that opened on this tick.
    pub opened: Vec<FeeCase>,
    /// Episodes that closed on this tick, with their end time.
    pub closed: Vec<(FeeCase, Episode, i64)>,
}

/// Since-start statistics of one route.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteStats {
    pub ticks: u64,
    pub pos: u64,
    pub zero_pos: u64,
    pub episodes: u64,
    pub zero_episodes: u64,
    pub usd_upper: f64,
    pub zero_usd_upper: f64,
    pub best_net: f64,
    pub best_zero: f64,
    pub hist: [u64; HIST_BINS],
    open: Option<Episode>,
    zero_open: Option<Episode>,
}

impl Default for RouteStats {
    fn default() -> Self {
        Self {
            ticks: 0,
            pos: 0,
            zero_pos: 0,
            episodes: 0,
            zero_episodes: 0,
            usd_upper: 0.0,
            zero_usd_upper: 0.0,
            best_net: f64::NEG_INFINITY,
            best_zero: f64::NEG_INFINITY,
            hist: [0; HIST_BINS],
            open: None,
            zero_open: None,
        }
    }
}

/// Histogram bin of `v` on [`HIST_EDGES`].
#[must_use]
pub fn hist_bin(v: f64) -> usize {
    HIST_EDGES.iter().take_while(|e| v >= **e).count()
}

fn step(open: &mut Option<Episode>, edge: f64, notional: f64, now_ms: i64, case: FeeCase, ev: &mut TickEvents) -> bool {
    if edge > 0.0 {
        match open {
            Some(e) => e.peak_bps = e.peak_bps.max(edge),
            None => {
                *open = Some(Episode { start_ms: now_ms, first_bps: edge, peak_bps: edge, notional });
                ev.opened.push(case);
                return true;
            }
        }
    } else if let Some(e) = open.take() {
        ev.closed.push((case, e, now_ms));
    }
    false
}

impl RouteStats {
    /// Records one evaluated tick: `net` after retail fees + haircut, `zero`
    /// after the haircut only, `notional` executable at the chosen size.
    pub fn record(&mut self, net: f64, zero: f64, notional: f64, now_ms: i64) -> TickEvents {
        let mut ev = TickEvents::default();
        self.ticks += 1;
        self.hist[hist_bin(zero)] += 1;
        self.best_net = self.best_net.max(net);
        self.best_zero = self.best_zero.max(zero);
        if net > 0.0 {
            self.pos += 1;
        }
        if zero > 0.0 {
            self.zero_pos += 1;
        }
        if step(&mut self.open, net, notional, now_ms, FeeCase::Retail, &mut ev) {
            self.episodes += 1;
            self.usd_upper += net / 1e4 * notional;
        }
        if step(&mut self.zero_open, zero, notional, now_ms, FeeCase::ZeroFee, &mut ev) {
            self.zero_episodes += 1;
            self.zero_usd_upper += zero / 1e4 * notional;
        }
        ev
    }

    /// A tick without a valid edge (stale or missing book): closes open
    /// episodes and is not counted.
    pub fn gap(&mut self, now_ms: i64) -> TickEvents {
        let mut ev = TickEvents::default();
        if let Some(e) = self.open.take() {
            ev.closed.push((FeeCase::Retail, e, now_ms));
        }
        if let Some(e) = self.zero_open.take() {
            ev.closed.push((FeeCase::ZeroFee, e, now_ms));
        }
        ev
    }

    #[must_use]
    pub fn pos_share_pct(&self) -> f64 {
        share(self.pos, self.ticks)
    }

    #[must_use]
    pub fn zero_pos_share_pct(&self) -> f64 {
        share(self.zero_pos, self.ticks)
    }

    /// Observed hours at `tick_ms` per tick.
    #[must_use]
    pub fn hours(&self, tick_ms: f64) -> f64 {
        self.ticks as f64 * tick_ms / 3.6e6
    }

    /// $/h upper bound under retail fees and zero fees.
    #[must_use]
    pub fn usd_per_h(&self, tick_ms: f64) -> (f64, f64) {
        let h = self.hours(tick_ms);
        if h <= 0.0 {
            return (0.0, 0.0);
        }
        (self.usd_upper / h, self.zero_usd_upper / h)
    }
}

fn share(n: u64, d: u64) -> f64 {
    if d == 0 {
        0.0
    } else {
        n as f64 / d as f64 * 100.0
    }
}

/// One route's aggregate for one UTC minute (stored as `arb_route_minute`).
#[derive(Debug, Clone, PartialEq)]
pub struct MinuteAgg {
    pub minute: i64,
    pub ticks: u32,
    pub pos: u32,
    pub zero_pos: u32,
    pub max_gross: f64,
    pub max_net: f64,
    pub sum_net: f64,
    pub sum_zero: f64,
}

impl MinuteAgg {
    #[must_use]
    pub fn new(minute: i64) -> Self {
        Self { minute, ticks: 0, pos: 0, zero_pos: 0, max_gross: f64::NEG_INFINITY, max_net: f64::NEG_INFINITY, sum_net: 0.0, sum_zero: 0.0 }
    }

    pub fn add(&mut self, gross: f64, net: f64, zero: f64) {
        self.ticks += 1;
        self.pos += u32::from(net > 0.0);
        self.zero_pos += u32::from(zero > 0.0);
        self.max_gross = self.max_gross.max(gross);
        self.max_net = self.max_net.max(net);
        self.sum_net += net;
        self.sum_zero += zero;
    }
}

/// EWMA variance of a mid's log return (bps^2 per tick).
#[derive(Debug, Clone, PartialEq)]
pub struct VolEwma {
    alpha: f64,
    last: Option<f64>,
    pub var: f64,
    pub samples: u64,
}

impl VolEwma {
    /// `halflife_ticks`: ticks after which an old squared return weighs half.
    #[must_use]
    pub fn new(halflife_ticks: f64) -> Self {
        let alpha = if halflife_ticks > 0.0 { 1.0 - 0.5f64.powf(1.0 / halflife_ticks) } else { 1.0 };
        Self { alpha, last: None, var: 0.0, samples: 0 }
    }

    pub fn update(&mut self, mid: f64) {
        if mid <= 0.0 {
            return;
        }
        if let Some(last) = self.last {
            let r = (mid / last).ln() * 1e4;
            self.var = if self.samples == 0 { r * r } else { (1.0 - self.alpha) * self.var + self.alpha * r * r };
            self.samples += 1;
        }
        self.last = Some(mid);
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;

    #[test]
    fn hist_bins_cover_tails() {
        assert_eq!(hist_bin(-100.0), 0);
        assert_eq!(hist_bin(-20.0), 1);
        assert_eq!(hist_bin(-0.1), 7);
        assert_eq!(hist_bin(0.0), 8);
        assert_eq!(hist_bin(0.7), 9);
        assert_eq!(hist_bin(25.0), HIST_BINS - 1);
    }

    #[test]
    fn episodes_share_and_usd_upper() {
        let mut s = RouteStats::default();
        // zero-fee edge: + + - + ; retail net: - + - -
        let ticks = [(-1.0, 2.0), (3.0, 4.0), (-5.0, -1.0), (-2.0, 1.0)];
        let mut opened = 0;
        let mut closed = Vec::new();
        for (i, (net, zero)) in ticks.iter().enumerate() {
            let ev = s.record(*net, *zero, 10_000.0, i as i64 * 250);
            opened += ev.opened.len();
            closed.extend(ev.closed);
        }
        assert_eq!((s.ticks, s.pos, s.zero_pos), (4, 1, 3));
        assert_eq!((s.episodes, s.zero_episodes), (1, 2));
        assert_eq!(opened, 3);
        assert!((s.pos_share_pct() - 25.0).abs() < 1e-12);
        // retail: first tick of its only episode = 3 bps x 10k = $3; zero-fee: 2 + 1 bps = $3
        assert!((s.usd_upper - 3.0).abs() < 1e-9);
        assert!((s.zero_usd_upper - 3.0).abs() < 1e-9);
        // zero-fee episode 1 peaked at 4 and closed at t = 500
        let z = closed.iter().find(|(c, _, _)| *c == FeeCase::ZeroFee).unwrap();
        assert_eq!((z.1.start_ms, z.1.first_bps, z.1.peak_bps, z.2), (0, 2.0, 4.0, 500));
        // 4 ticks of 250 ms = 1 s -> $3 / (1/3600 h)
        let (r, zf) = s.usd_per_h(250.0);
        assert!((r - 10_800.0).abs() < 1e-6 && (zf - 10_800.0).abs() < 1e-6);
        assert_eq!(s.best_net, 3.0);
        let gap = s.gap(1_000);
        assert_eq!(gap.closed.len(), 1); // the zero-fee episode still open
    }

    #[test]
    fn ewma_variance() {
        let mut v = VolEwma::new(1.0); // alpha = 0.5
        v.update(100.0);
        assert_eq!(v.samples, 0);
        v.update(100.0 * (1e-4f64).exp()); // +1 bp
        assert!((v.var - 1.0).abs() < 1e-9);
        v.update(100.0 * (1e-4f64).exp()); // 0 bp
        assert!((v.var - 0.5).abs() < 1e-9);
    }

    #[test]
    fn minute_agg() {
        let mut m = MinuteAgg::new(5);
        m.add(1.0, -50.0, 0.5);
        m.add(2.0, 1.0, 1.5);
        assert_eq!((m.ticks, m.pos, m.zero_pos), (2, 1, 2));
        assert_eq!((m.max_gross, m.max_net), (2.0, 1.0));
    }
}
