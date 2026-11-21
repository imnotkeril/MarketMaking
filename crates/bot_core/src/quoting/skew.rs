//! Inventory skew (§8.2): shifts both quote sides in the same direction to
//! bias fills toward reducing inventory imbalance.
//!
//! ```text
//! skew_bps = (net_eth / max_eth) * max_skew_bps
//!
//! bid = mid - half_spread + skew
//! ask = mid + half_spread + skew
//! ```
//!
//! Worked example (§8.2): `net_eth = -0.847`, `max_eth = 2.0`,
//! `max_skew_bps = 25` ⇒ `skew = (-0.847 / 2.0) * 25 = -10.6 bps`. With
//! `half_spread = 8.5 bps`:
//! `ask = mid + 8.5 + (-10.6) = mid - 2.1 bps` (below mid — an attractive
//! ask that encourages buyers to lift it, reducing the short). Symmetrically
//! `bid = mid - 8.5 + (-10.6) = mid - 19.1 bps` (further below mid — less
//! attractive to sellers, discouraging further shorting).

use rust_decimal::Decimal;
use shared_core::math::bps_to_fraction;

/// Computes the inventory skew in basis points (§8.2):
/// `skew_bps = (net_eth / max_eth) * max_skew_bps`.
///
/// Returns `0` if `max_eth` is zero (avoids division by zero).
#[must_use]
pub fn inventory_skew_bps(net_eth: Decimal, max_eth: Decimal, max_skew_bps: Decimal) -> Decimal {
    if max_eth.is_zero() {
        return Decimal::ZERO;
    }
    (net_eth / max_eth) * max_skew_bps
}

/// Applies the half-spread and inventory skew to a mid price, returning
/// `(bid, ask)`.
///
/// `skew_bps` is added to both sides (§8.2): `bid = mid - half_spread +
/// skew`, `ask = mid + half_spread + skew`.
#[must_use]
pub fn skewed_quotes(mid: Decimal, half_spread: Decimal, skew_bps: Decimal) -> (Decimal, Decimal) {
    let skew = mid * bps_to_fraction(skew_bps);
    let bid = mid - half_spread + skew;
    let ask = mid + half_spread + skew;
    (bid, ask)
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn skew_example_from_spec_8_2() {
        // net = -0.847, max = 2.0, max_skew = 25bps -> skew = -10.6bps
        let skew = inventory_skew_bps(dec!(-0.847), dec!(2.0), dec!(25));
        assert_eq!(skew, dec!(-10.5875));
    }

    #[test]
    fn zero_position_yields_zero_skew() {
        let skew = inventory_skew_bps(dec!(0), dec!(2.0), dec!(25));
        assert_eq!(skew, dec!(0));
    }

    #[test]
    fn long_position_yields_positive_skew() {
        // net = +1.0, max = 2.0, max_skew = 25bps -> skew = +12.5bps
        let skew = inventory_skew_bps(dec!(1.0), dec!(2.0), dec!(25));
        assert_eq!(skew, dec!(12.5));
    }

    #[test]
    fn zero_max_eth_avoids_division_by_zero() {
        let skew = inventory_skew_bps(dec!(1.0), dec!(0), dec!(25));
        assert_eq!(skew, dec!(0));
    }

    #[test]
    fn short_position_shifts_both_quotes_down_attracting_buys() {
        // mid = 2000, half_spread = 8.5bps of mid = 2000 * 0.00085 = 1.7
        // skew = -10.5875bps of mid = 2000 * -0.00105875 = -2.1175
        let mid = dec!(2000);
        let half_spread = mid * bps_to_fraction(dec!(8.5));
        let skew_bps = inventory_skew_bps(dec!(-0.847), dec!(2.0), dec!(25));
        let (bid, ask) = skewed_quotes(mid, half_spread, skew_bps);

        // ask = mid + half_spread + skew = 2000 + 1.7 - 2.1175 = 1999.5825
        // i.e. below mid -> attractive ask, encourages buys (reduces short)
        assert!(ask < mid);
        assert_eq!(ask, dec!(1999.5825));

        // bid = mid - half_spread + skew = 2000 - 1.7 - 2.1175 = 1996.1825
        // i.e. further below mid -> less attractive to sellers
        assert!(bid < mid - half_spread);
        assert_eq!(bid, dec!(1996.1825));
    }

    #[test]
    fn flat_position_produces_symmetric_quotes_around_mid() {
        let mid = dec!(2000);
        let half_spread = mid * bps_to_fraction(dec!(5));
        let (bid, ask) = skewed_quotes(mid, half_spread, dec!(0));
        assert_eq!(mid - bid, ask - mid);
    }
}
