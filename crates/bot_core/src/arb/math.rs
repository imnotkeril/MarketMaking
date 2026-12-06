//! S6-ARB edge math (pure, `f64`): depth walks, cross-exchange edge after both
//! taker fees and a latency haircut, the triangular cycle on one venue, and
//! funding / basis / carry. Analytics only - nothing here sizes a real order.
//!
//! Units: prices in quote currency, sizes in base, edges in basis points of
//! the reference mid. Book sides are best-first `(price, size)` slices.

/// One side of a book, best level first.
pub type Side<'a> = &'a [(f64, f64)];

const BPS: f64 = 1e4;

/// Result of walking one side of a book: base filled and quote exchanged.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Walk {
    pub base: f64,
    pub quote: f64,
}

impl Walk {
    /// Volume-weighted price, `None` when nothing filled.
    #[must_use]
    pub fn vwap(self) -> Option<f64> {
        (self.base > 0.0).then(|| self.quote / self.base)
    }
}

/// Walks `levels` for `base` units (buy from asks or sell into bids). Fills
/// less than asked when the book is thinner than `base`.
#[must_use]
pub fn walk_base(levels: Side<'_>, base: f64) -> Walk {
    let mut left = base.max(0.0);
    let mut w = Walk::default();
    for &(px, sz) in levels {
        if left <= 0.0 {
            break;
        }
        if px <= 0.0 || sz <= 0.0 {
            continue;
        }
        let q = sz.min(left);
        w.base += q;
        w.quote += q * px;
        left -= q;
    }
    w
}

/// Walks asks spending up to `quote` (quote currency) and returns base bought.
#[must_use]
pub fn walk_quote(levels: Side<'_>, quote: f64) -> Walk {
    let mut left = quote.max(0.0);
    let mut w = Walk::default();
    for &(px, sz) in levels {
        if left <= 0.0 {
            break;
        }
        if px <= 0.0 || sz <= 0.0 {
            continue;
        }
        let spend = (sz * px).min(left);
        w.base += spend / px;
        w.quote += spend;
        left -= spend;
    }
    w
}

/// Mid of a book, `None` when a side is empty.
#[must_use]
pub fn mid(bids: Side<'_>, asks: Side<'_>) -> Option<f64> {
    Some(f64::midpoint(bids.first()?.0, asks.first()?.0))
}

/// Latency haircut in bps: `fixed + z * sigma`, where sigma is the combined
/// standard deviation of the involved mids over `latency_ms`, from per-tick
/// return variances (bps^2 per `tick_ms`) scaled by `latency_ms / tick_ms`.
#[must_use]
pub fn latency_haircut_bps(fixed_bps: f64, z: f64, var_per_tick: &[f64], latency_ms: f64, tick_ms: f64) -> f64 {
    let scale = if tick_ms > 0.0 { latency_ms.max(0.0) / tick_ms } else { 0.0 };
    let var: f64 = var_per_tick.iter().map(|v| v.max(0.0)).sum::<f64>() * scale;
    fixed_bps.max(0.0) + z.max(0.0) * var.sqrt()
}

/// Cross-exchange edge: buy on venue A (lift its asks), sell on venue B (hit
/// its bids), both as IOC takers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CrossEdge {
    /// `(bid_B - ask_A) / mid`, top of book, before fees.
    pub raw_top_bps: f64,
    /// VWAP sell minus VWAP buy at the executable size, before fees.
    pub gross_bps: f64,
    /// `gross - taker_A - taker_B - haircut`.
    pub net_bps: f64,
    /// `gross - haircut`: the zero-fee what-if.
    pub zero_fee_bps: f64,
    /// Base size both books can fill (<= the requested size).
    pub base: f64,
    /// Notional bought on A at that size.
    pub notional: f64,
    /// Reference mid (mean of the two venue mids) the bps are measured on.
    pub mid: f64,
}

/// Fees and haircut applied to a gross edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Costs {
    pub fee_bps: f64,
    pub haircut_bps: f64,
}

/// Edge for buying `base` on A (asks `a_asks`, mid from `a_bids`) and selling it
/// on B. `base` is cut to what both books can fill. `None` when a book side is
/// empty or nothing can fill.
#[must_use]
pub fn cross_edge(a_bids: Side<'_>, a_asks: Side<'_>, b_bids: Side<'_>, b_asks: Side<'_>, base: f64, costs: Costs) -> Option<CrossEdge> {
    let m = f64::midpoint(mid(a_bids, a_asks)?, mid(b_bids, b_asks)?);
    if m <= 0.0 {
        return None;
    }
    let raw_top_bps = (b_bids.first()?.0 - a_asks.first()?.0) / m * BPS;
    let q = walk_base(a_asks, base).base.min(walk_base(b_bids, base).base);
    if q <= 0.0 {
        return None;
    }
    let buy = walk_base(a_asks, q);
    let sell = walk_base(b_bids, q);
    let gross_bps = (sell.vwap()? - buy.vwap()?) / m * BPS;
    Some(CrossEdge {
        raw_top_bps,
        gross_bps,
        net_bps: gross_bps - costs.fee_bps - costs.haircut_bps,
        zero_fee_bps: gross_bps - costs.haircut_bps,
        base: q,
        notional: buy.quote,
        mid: m,
    })
}

/// Re-prices a fixed base size on the books (the would-trade outcome): gross
/// bps of selling `base` on B and buying it on A at the current prices, on the
/// signal's reference mid. Fills cut short by a thin book count only the
/// filled part.
#[must_use]
pub fn cross_reprice(a_asks: Side<'_>, b_bids: Side<'_>, base: f64, ref_mid: f64) -> Option<f64> {
    let q = walk_base(a_asks, base).base.min(walk_base(b_bids, base).base);
    if q <= 0.0 || ref_mid <= 0.0 {
        return None;
    }
    Some((walk_base(b_bids, q).vwap()? - walk_base(a_asks, q).vwap()?) / ref_mid * BPS)
}

/// Books for a triangle on one venue: `X/USDT` (e.g. BTC), `Y/USDT` (ETH)
/// and the cross `Y/X` (ETH/BTC, priced in X).
#[derive(Debug, Clone, Copy)]
pub struct Triangle<'a> {
    pub x_bids: Side<'a>,
    pub x_asks: Side<'a>,
    pub y_bids: Side<'a>,
    pub y_asks: Side<'a>,
    pub yx_bids: Side<'a>,
    pub yx_asks: Side<'a>,
}

/// Direction of a triangular cycle starting and ending in USDT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cycle {
    /// USDT -> X (buy X/USDT) -> Y (buy Y/X) -> USDT (sell Y/USDT).
    ViaXFirst,
    /// USDT -> Y (buy Y/USDT) -> X (sell Y/X) -> USDT (sell X/USDT).
    ViaYFirst,
}

/// Outcome of one pass around the triangle with `usd` in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TriEdge {
    /// Before fees: `out / in - 1`.
    pub gross_bps: f64,
    /// After 3 taker fees (applied to each leg's proceeds) and the haircut.
    pub net_bps: f64,
    /// `gross - haircut`.
    pub zero_fee_bps: f64,
    /// USDT actually put in (cut when a leg's book is too thin).
    pub usd_in: f64,
}

/// Runs the cycle with `usd` USDT and per-leg taker fee `fee_bps`. Each leg
/// walks its book; a leg that cannot fill all of its input shrinks the
/// starting amount by the fill ratio and the cycle is recomputed once.
#[must_use]
pub fn triangle_edge(t: &Triangle<'_>, cycle: Cycle, usd: f64, fee_bps: f64, haircut_bps: f64) -> Option<TriEdge> {
    let mut usd_in = usd;
    for _ in 0..2 {
        let (out, ratio) = tri_pass(t, cycle, usd_in)?;
        if ratio >= 0.999_999 {
            let gross_bps = (out / usd_in - 1.0) * BPS;
            let keep = (1.0 - fee_bps / BPS).powi(3);
            let net_bps = (out * keep / usd_in - 1.0) * BPS - haircut_bps;
            return Some(TriEdge { gross_bps, net_bps, zero_fee_bps: gross_bps - haircut_bps, usd_in });
        }
        usd_in *= ratio * 0.999;
    }
    None
}

/// One pass: USDT out (before fees) and the worst leg fill ratio.
fn tri_pass(t: &Triangle<'_>, cycle: Cycle, usd: f64) -> Option<(f64, f64)> {
    if usd <= 0.0 {
        return None;
    }
    let (out, ratio) = match cycle {
        Cycle::ViaXFirst => {
            let l1 = walk_quote(t.x_asks, usd); // USDT -> X
            let l2 = walk_quote(t.yx_asks, l1.base); // X -> Y
            let l3 = walk_base(t.y_bids, l2.base); // Y -> USDT
            let r = (l1.quote / usd).min(ratio_of(l2.quote, l1.base)).min(ratio_of(l3.base, l2.base));
            (l3.quote, r)
        }
        Cycle::ViaYFirst => {
            let l1 = walk_quote(t.y_asks, usd); // USDT -> Y
            let l2 = walk_base(t.yx_bids, l1.base); // Y -> X (Y/X is quoted in X)
            let l3 = walk_base(t.x_bids, l2.quote); // X -> USDT
            let r = (l1.quote / usd).min(ratio_of(l2.base, l1.base)).min(ratio_of(l3.base, l2.quote));
            (l3.quote, r)
        }
    };
    (out > 0.0).then_some((out, ratio))
}

fn ratio_of(filled: f64, wanted: f64) -> f64 {
    if wanted > 0.0 {
        filled / wanted
    } else {
        0.0
    }
}

/// Funding rate (fraction per interval) to an APR in percent.
#[must_use]
pub fn funding_apr_pct(rate: f64, interval_h: f64) -> f64 {
    if interval_h <= 0.0 {
        return 0.0;
    }
    rate * (24.0 / interval_h) * 365.0 * 100.0
}

/// Perp premium over the index, bps.
#[must_use]
pub fn basis_bps(mark: f64, index: f64) -> Option<f64> {
    (index > 0.0 && mark > 0.0).then(|| (mark / index - 1.0) * BPS)
}

/// Net APR on capital of long spot + short perp: funding APR minus one round
/// trip (`rt_cost_bps`, enter + exit, both legs) amortised over `hold_days`,
/// divided by the capital per unit notional `1 + 1 / leverage` (spot + perp
/// margin).
#[must_use]
pub fn carry_net_apr_pct(funding_apr_pct: f64, rt_cost_bps: f64, hold_days: f64, leverage: f64) -> f64 {
    let cost_apr = if hold_days > 0.0 { rt_cost_bps / 100.0 * 365.0 / hold_days } else { 0.0 };
    let capital = if leverage > 0.0 { 1.0 + 1.0 / leverage } else { 2.0 };
    (funding_apr_pct - cost_apr) / capital
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    const NO_COST: Costs = Costs { fee_bps: 0.0, haircut_bps: 0.0 };

    #[test]
    fn walk_base_partial_and_vwap() {
        let asks = [(100.0, 1.0), (101.0, 2.0)];
        let w = walk_base(&asks, 2.0);
        assert_eq!(w.base, 2.0);
        assert!(close(w.vwap().unwrap(), 100.5));
        let thin = walk_base(&asks, 10.0);
        assert_eq!(thin.base, 3.0);
        assert!(close(thin.quote, 302.0));
        assert_eq!(walk_base(&[], 1.0).vwap(), None);
    }

    #[test]
    fn walk_quote_spends_up_to_budget() {
        let asks = [(100.0, 1.0), (200.0, 1.0)];
        let w = walk_quote(&asks, 200.0);
        assert!(close(w.base, 1.5));
        assert!(close(w.quote, 200.0));
        let all = walk_quote(&asks, 1e9);
        assert!(close(all.quote, 300.0));
    }

    #[test]
    fn cross_edge_hand_computed() {
        // A: 99.9 / 100.0, B: 100.2 / 100.3. Mid = (99.95 + 100.25) / 2 = 100.1.
        let (ab, aa) = ([(99.9, 5.0)], [(100.0, 1.0), (100.1, 1.0)]);
        let (bb, ba) = ([(100.2, 1.0), (100.15, 5.0)], [(100.3, 5.0)]);
        let e = cross_edge(&ab, &aa, &bb, &ba, 2.0, Costs { fee_bps: 57.5, haircut_bps: 1.0 }).unwrap();
        assert!(close(e.mid, 100.1));
        assert!(close(e.raw_top_bps, 0.2 / 100.1 * 1e4));
        // buy 2 @ vwap 100.05, sell 2 @ vwap 100.175 -> 0.125 / 100.1
        let gross = 0.125 / 100.1 * 1e4;
        assert!(close(e.gross_bps, gross));
        assert!(close(e.net_bps, gross - 58.5));
        assert!(close(e.zero_fee_bps, gross - 1.0));
        assert!(close(e.notional, 200.1));
    }

    #[test]
    fn cross_edge_size_cut_to_thinner_book() {
        let e = cross_edge(&[(99.0, 9.0)], &[(100.0, 0.5)], &[(101.0, 9.0)], &[(102.0, 9.0)], 3.0, NO_COST).unwrap();
        assert_eq!(e.base, 0.5);
        assert!(cross_edge(&[], &[(100.0, 1.0)], &[(101.0, 1.0)], &[(102.0, 1.0)], 1.0, NO_COST).is_none());
    }

    #[test]
    fn overlapping_books_give_negative_gross() {
        let e = cross_edge(&[(99.9, 1.0)], &[(100.1, 1.0)], &[(99.95, 1.0)], &[(100.05, 1.0)], 1.0, NO_COST).unwrap();
        assert!(e.gross_bps < 0.0);
        assert!(close(cross_reprice(&[(100.1, 1.0)], &[(99.95, 1.0)], 1.0, 100.0).unwrap(), -15.0));
    }

    #[test]
    fn haircut_scales_with_sqrt_latency() {
        // var 1 bps^2 per 50 ms tick on each venue, 200 ms -> var 8, sigma sqrt(8).
        let h = latency_haircut_bps(0.5, 1.0, &[1.0, 1.0], 200.0, 50.0);
        assert!(close(h, 0.5 + 8f64.sqrt()));
        assert!(close(latency_haircut_bps(0.5, 2.0, &[0.0], 200.0, 50.0), 0.5));
        assert!(close(latency_haircut_bps(0.0, 1.0, &[4.0], 50.0, 0.0), 0.0));
    }

    fn tri_books() -> ([(f64, f64); 1], [(f64, f64); 1], [(f64, f64); 1], [(f64, f64); 1], [(f64, f64); 1], [(f64, f64); 1]) {
        // BTC 50000/50001, ETH 2500/2500.5, ETH/BTC 0.0499/0.05001
        ([(50_000.0, 10.0)], [(50_001.0, 10.0)], [(2_500.0, 100.0)], [(2_500.5, 100.0)], [(0.0499, 100.0)], [(0.050_01, 100.0)])
    }

    #[test]
    fn triangle_hand_computed_both_ways() {
        let (xb, xa, yb, ya, yxb, yxa) = tri_books();
        let t = Triangle { x_bids: &xb, x_asks: &xa, y_bids: &yb, y_asks: &ya, yx_bids: &yxb, yx_asks: &yxa };
        let usd = 1_000.0;
        // ViaXFirst: 1000 / 50001 BTC / 0.05001 ETH * 2500 USDT
        let out1 = usd / 50_001.0 / 0.050_01 * 2_500.0;
        let e1 = triangle_edge(&t, Cycle::ViaXFirst, usd, 7.5, 0.0).unwrap();
        assert!(close(e1.gross_bps, (out1 / usd - 1.0) * 1e4));
        let keep = (1.0 - 7.5e-4_f64).powi(3);
        assert!(close(e1.net_bps, (out1 * keep / usd - 1.0) * 1e4));
        // ViaYFirst: 1000 / 2500.5 ETH * 0.0499 BTC * 50000 USDT
        let out2 = usd / 2_500.5 * 0.0499 * 50_000.0;
        let e2 = triangle_edge(&t, Cycle::ViaYFirst, usd, 0.0, 1.0).unwrap();
        assert!(close(e2.gross_bps, (out2 / usd - 1.0) * 1e4));
        assert!(close(e2.net_bps, e2.gross_bps - 1.0));
        assert!(close(e2.zero_fee_bps, e2.gross_bps - 1.0));
        // three taker fees of 7.5 bps cost ~22.5 bps
        assert!((e1.gross_bps - e1.net_bps - 22.5).abs() < 0.1);
    }

    #[test]
    fn triangle_shrinks_on_a_thin_leg() {
        let (xb, xa, yb, ya, yxb, _) = tri_books();
        let thin = [(0.050_01, 0.1)]; // only 0.1 ETH on the cross
        let t = Triangle { x_bids: &xb, x_asks: &xa, y_bids: &yb, y_asks: &ya, yx_bids: &yxb, yx_asks: &thin };
        let e = triangle_edge(&t, Cycle::ViaXFirst, 1_000.0, 0.0, 0.0).unwrap();
        assert!(e.usd_in < 300.0 && e.usd_in > 200.0, "{}", e.usd_in);
    }

    #[test]
    fn funding_and_carry() {
        // 1 bp per 8 h = 0.0001 * 3 * 365 = 10.95 % APR
        assert!(close(funding_apr_pct(0.0001, 8.0), 10.95));
        assert!(close(funding_apr_pct(0.0001, 4.0), 21.9));
        assert!(close(basis_bps(100.05, 100.0).unwrap(), 5.0));
        assert!(basis_bps(1.0, 0.0).is_none());
        // 10.95 % funding, 25 bps round trip held 30 d (3.0417 % APR), capital 1.333
        let net = carry_net_apr_pct(10.95, 25.0, 30.0, 3.0);
        assert!(close(net, (10.95 - 0.25 * 365.0 / 30.0) / (4.0 / 3.0)));
    }
}
