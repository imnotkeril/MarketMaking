//! P&L attribution (F-05): edge / adverse selection / inventory / fees.
//!
//! Per fill (sign `s` = +1 buy, -1 sell, `q` = size, `p` = fill price):
//! * edge      = `s * (mid_at_quote - p) * q` (positive when we buy below / sell
//!   above the aggregated mid at quote time; falls back to `mid_at_fill`, then 0)
//! * adverse   = `markout_5s_usd - edge` (negative = the mid ran against us;
//!   0 while the 5 s markout is not known yet)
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

/// Attributes `net` (window P&L after fees: realized + unrealized - fees)
/// over `fills`.
#[must_use]
pub fn attribute(fills: &[AttributionFill], net: Decimal) -> Attribution {
    let mut edge = Decimal::ZERO;
    let mut adverse = Decimal::ZERO;
    let mut fee_sum = Decimal::ZERO;
    let mut notional = Decimal::ZERO;
    let (mut with_edge, mut with_markout) = (0_u64, 0_u64);
    for f in fills {
        fee_sum += f.fee;
        notional += f.size * f.price;
        let fill_edge = f.mid_at_quote.or(f.mid_at_fill).map(|mid| {
            with_edge += 1;
            Decimal::from(f.side.sign()) * (mid - f.price) * f.size
        });
        edge += fill_edge.unwrap_or_default();
        if let Some(m5) = f.markout_5s_usd {
            with_markout += 1;
            adverse += m5 - fill_edge.unwrap_or_default();
        }
    }
    // Everything not explained by edge / adverse is inventory (mark-to-market
    // after 5 s plus unclosed lots), so the four parts always sum to `net`.
    let inventory = net + fee_sum - edge - adverse;
    Attribution {
        edge,
        adverse,
        inventory,
        fees: -fee_sum,
        net,
        notional,
        fills: fills.len() as u64,
        fills_with_edge: with_edge,
        fills_with_markout: with_markout,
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
}
