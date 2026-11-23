//! P&L attribution (F-05): edge / adverse selection / inventory / fees.
//!
//! Per fill (sign `s` = +1 buy, -1 sell, `q` = size, `p` = fill price):
//! * edge      = `s * (mid_at_quote - p) * q` (positive when we buy below / sell
//!   above the aggregated mid at quote time; falls back to `mid_at_fill`, then 0)
//! * adverse   = `markout_5s_usd - edge` (negative = the mid ran against us;
//!   0 while the 5 s markout or the reference mid is not known)
//! * inventory = the rest of the mark-to-market: `net + fees - edge - adverse`
//! * fees      = `-sum(fee)`
//!
//! `edge + adverse + inventory + fees == net` exactly (Decimal, no rounding).

use rust_decimal::Decimal;

use crate::types::Side;

/// One fill as seen by the attribution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttributionFill {
    pub side: Side,
    pub size: Decimal,
    pub price: Decimal,
    pub fee: Decimal,
    pub mid_at_quote: Option<Decimal>,
    pub mid_at_fill: Option<Decimal>,
    /// 5 s markout in USD (positive = good), `None` until computed.
    pub markout_5s_usd: Option<Decimal>,
}

/// Attribution over a set of fills; the four components sum to `net`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribution {
    pub edge: Decimal,
    pub adverse: Decimal,
    pub inventory: Decimal,
    /// Negative: fees reduce the result.
    pub fees: Decimal,
    pub net: Decimal,
    /// Sum of `size * price` over all fills (denominator of the bps view).
    pub notional: Decimal,
    pub fills: u64,
    /// Fills that had a reference mid (edge known).
    pub fills_with_edge: u64,
    /// Fills whose 5 s markout is known (adverse known).
    pub fills_with_markout: u64,
}

impl Attribution {
    /// Adverse selection as a share of gross edge (`-adverse / edge`), the KPI
    /// with the 10 % goal. `None` when there is no positive edge to compare to.
    #[must_use]
    pub fn adverse_share(&self) -> Option<Decimal> {
        (self.edge > Decimal::ZERO).then(|| -self.adverse / self.edge)
    }
}

/// Window sums of the per-fill terms. Built from rows by [`attribute`], or
/// pre-aggregated by the database (S1R-02: no row limit on long windows) and
/// passed to [`attribute_totals`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AttributionTotals {
    pub fills: u64,
    /// Sum of fees (positive).
    pub fees: Decimal,
    /// Sum of `size * price`.
    pub notional: Decimal,
    /// Sum of per-fill edge over fills with a reference mid.
    pub edge: Decimal,
    /// Sum of `markout_5s - edge` over fills with both an edge and a 5 s markout.
    pub adverse: Decimal,
    pub fills_with_edge: u64,
    pub fills_with_markout: u64,
}

/// Attributes `net` (window P&L after fees: realized + unrealized - fees)
/// over `fills`.
#[must_use]
pub fn attribute(fills: &[AttributionFill], net: Decimal) -> Attribution {
    let mut t = AttributionTotals { fills: fills.len() as u64, ..AttributionTotals::default() };
    for f in fills {
        t.fees += f.fee;
        t.notional += f.size * f.price;
        let fill_edge = f.mid_at_quote.or(f.mid_at_fill).map(|mid| {
            t.fills_with_edge += 1;
            Decimal::from(f.side.sign()) * (mid - f.price) * f.size
        });
        t.edge += fill_edge.unwrap_or_default();
        // No reference mid -> no edge to net the markout against: leave it in
        // inventory instead of booking all of it as adverse (S1R-07).
        if let (Some(m5), Some(edge)) = (f.markout_5s_usd, fill_edge) {
            t.fills_with_markout += 1;
            t.adverse += m5 - edge;
        }
    }
    attribute_totals(&t, net)
}

/// Same as [`attribute`] from pre-summed [`AttributionTotals`].
#[must_use]
pub fn attribute_totals(t: &AttributionTotals, net: Decimal) -> Attribution {
    // Everything not explained by edge / adverse is inventory (mark-to-market
    // after 5 s plus unclosed lots), so the four parts always sum to `net`.
    let inventory = net + t.fees - t.edge - t.adverse;
    Attribution {
        edge: t.edge,
        adverse: t.adverse,
        inventory,
        fees: -t.fees,
        net,
        notional: t.notional,
        fills: t.fills,
        fills_with_edge: t.fills_with_edge,
        fills_with_markout: t.fills_with_markout,
    }
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;

    use super::*;

    fn fill(side: Side, size: Decimal, price: Decimal, mid_q: Option<Decimal>, m5: Option<Decimal>) -> AttributionFill {
        AttributionFill {
            side,
            size,
            price,
            fee: dec!(0.01),
            mid_at_quote: mid_q,
            mid_at_fill: None,
            markout_5s_usd: m5,
        }
    }

    #[test]
    fn components_sum_to_net_exactly() {
        let fills = [
            fill(Side::Buy, dec!(1), dec!(1999), Some(dec!(2000)), Some(dec!(-3))),
            fill(Side::Sell, dec!(2), dec!(2001), Some(dec!(2000)), Some(dec!(0.5))),
            fill(Side::Buy, dec!(0.5), dec!(1998.5), Some(dec!(2000)), None),
        ];
        let net = dec!(7.123456789);
        let a = attribute(&fills, net);
        assert_eq!(a.edge + a.adverse + a.inventory + a.fees, net);
        assert_eq!(a.net, net);
        assert_eq!(a.fees, dec!(-0.03));
        assert_eq!(a.fills, 3);
        assert_eq!(a.fills_with_markout, 2);
    }

    #[test]
    fn edge_is_positive_for_buy_below_and_sell_above_mid() {
        let buy = attribute(&[fill(Side::Buy, dec!(2), dec!(1999), Some(dec!(2000)), None)], dec!(0));
        assert_eq!(buy.edge, dec!(2));
        let sell = attribute(&[fill(Side::Sell, dec!(2), dec!(2001), Some(dec!(2000)), None)], dec!(0));
        assert_eq!(sell.edge, dec!(2));
        let bad = attribute(&[fill(Side::Buy, dec!(1), dec!(2001), Some(dec!(2000)), None)], dec!(0));
        assert_eq!(bad.edge, dec!(-1));
    }

    #[test]
    fn adverse_is_markout_minus_edge() {
        // edge = 1 (buy 1 @ 1999 vs mid 2000); markout 5 s = -2 -> adverse = -3
        let a = attribute(&[fill(Side::Buy, dec!(1), dec!(1999), Some(dec!(2000)), Some(dec!(-2)))], dec!(0));
        assert_eq!(a.edge, dec!(1));
        assert_eq!(a.adverse, dec!(-3));
    }

    #[test]
    fn unknown_markout_contributes_no_adverse_and_falls_to_inventory() {
        let a = attribute(&[fill(Side::Buy, dec!(1), dec!(1999), Some(dec!(2000)), None)], dec!(5));
        assert_eq!(a.adverse, Decimal::ZERO);
        assert_eq!(a.fills_with_markout, 0);
        assert_eq!(a.inventory, dec!(5) + dec!(0.01) - dec!(1));
    }

    #[test]
    fn mid_at_fill_is_the_fallback_reference_and_none_means_no_edge() {
        let mut f = fill(Side::Sell, dec!(1), dec!(2001), None, None);
        f.mid_at_fill = Some(dec!(2000.5));
        assert_eq!(attribute(&[f], dec!(0)).edge, dec!(0.5));
        let none = fill(Side::Sell, dec!(1), dec!(2001), None, None);
        let a = attribute(&[none], dec!(0));
        assert_eq!(a.edge, Decimal::ZERO);
        assert_eq!(a.fills_with_edge, 0);
    }

    #[test]
    fn adverse_share_is_loss_over_edge_and_none_without_edge() {
        let a = attribute(
            &[fill(Side::Sell, dec!(1), dec!(2001), Some(dec!(2000)), Some(dec!(0.9)))],
            dec!(0),
        );
        // edge 1, markout 0.9 -> adverse -0.1 -> share 10 %
        assert_eq!(a.adverse_share(), Some(dec!(0.1)));
        assert_eq!(attribute(&[], dec!(0)).adverse_share(), None);
    }

    #[test]
    fn empty_window_puts_everything_in_inventory() {
        let a = attribute(&[], dec!(3));
        assert_eq!(a.inventory, dec!(3));
        assert_eq!(a.edge + a.adverse + a.inventory + a.fees, dec!(3));
    }

    /// S1R-07: a markout without a reference mid has no edge to net against;
    /// booking it all as adverse would bias the adverse share, so it stays in
    /// inventory and the fill does not count as "markout known".
    #[test]
    fn markout_without_a_reference_mid_is_not_booked_as_adverse() {
        let f = fill(Side::Buy, dec!(1), dec!(1999), None, Some(dec!(-2)));
        let a = attribute(&[f], dec!(0));
        assert_eq!(a.adverse, Decimal::ZERO);
        assert_eq!(a.fills_with_markout, 0);
        assert_eq!(a.edge + a.adverse + a.inventory + a.fees, dec!(0));
    }

    /// S1R-02: the SQL path feeds pre-summed totals; the result must equal
    /// the per-fill computation.
    #[test]
    fn totals_give_the_same_attribution_as_per_fill_rows() {
        let fills = [
            fill(Side::Buy, dec!(1), dec!(1999), Some(dec!(2000)), Some(dec!(-3))),
            fill(Side::Sell, dec!(2), dec!(2001), Some(dec!(2000)), Some(dec!(0.5))),
            fill(Side::Buy, dec!(0.5), dec!(1998.5), Some(dec!(2000)), None),
            fill(Side::Sell, dec!(1), dec!(2001), None, Some(dec!(1))),
        ];
        let totals = AttributionTotals {
            fills: 4,
            fees: dec!(0.04),
            notional: fills.iter().map(|f| f.size * f.price).sum(),
            edge: dec!(1) + dec!(2) + dec!(0.75),
            adverse: (dec!(-3) - dec!(1)) + (dec!(0.5) - dec!(2)),
            fills_with_edge: 3,
            fills_with_markout: 2,
        };
        assert_eq!(attribute_totals(&totals, dec!(7.5)), attribute(&fills, dec!(7.5)));
    }
}
