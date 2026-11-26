//! Inventory skew (§5.4): shifts both quote sides in the same direction to
//! bias fills toward reducing inventory imbalance.
//!
//! ```text
//! skew_bps = (net_base / max_base) * max_skew_bps
//!
//! bid = mid - half_spread - skew
//! ask = mid + half_spread - skew
//! ```
//!
//! Long (skew > 0) moves both quotes down: the ask is easier to lift (we sell,
//! reducing the long) and the bid is less likely to be hit. Short (skew < 0)
//! moves both quotes up: the bid is easier to hit (we buy back) and the ask is
//! less likely to be lifted. This is the Avellaneda-Stoikov reservation-price
//! direction (`r = s - q*gamma*sigma^2*(T-t)`).
//!
//! SPEC §8.2 describes the opposite sign ("short: ask moves DOWN"); that is a
//! positive-feedback loop (a lifted ask is a sale, which grows the short) and
//! was observed live as runaway selling with asks 16-19 bps below the market
//! (H-B10). §5.4's formula is the one implemented.

use rust_decimal::Decimal;
use shared_core::math::bps_to_fraction;

/// Computes the inventory skew in basis points (§8.2):
/// `skew_bps = (net_base / max_base) * max_skew_bps`.
///
/// Returns `0` if `max_base` is zero (avoids division by zero). Clamped to
/// `+-max_skew_bps` (R-19): over the position limit the skew used to grow
/// without bound and only the touch clamp stopped it.
#[must_use]
pub fn inventory_skew_bps(net_base: Decimal, max_base: Decimal, max_skew_bps: Decimal) -> Decimal {
    if max_base.is_zero() {
        return Decimal::ZERO;
    }
    let cap = max_skew_bps.abs();
    ((net_base / max_base) * max_skew_bps).clamp(-cap, cap)
}

/// Applies the half-spread and inventory skew to a mid price, returning
/// `(bid, ask)`.
///
/// `skew_bps` is subtracted from both sides (§5.4): `bid = mid - half_spread -
/// skew`, `ask = mid + half_spread - skew`.
#[must_use]
pub fn skewed_quotes(mid: Decimal, half_spread: Decimal, skew_bps: Decimal) -> (Decimal, Decimal) {
    let skew = mid * bps_to_fraction(skew_bps);
    let bid = mid - half_spread - skew;
    let ask = mid + half_spread - skew;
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
    fn skew_is_clamped_to_max_skew_over_the_limit() {
        assert_eq!(inventory_skew_bps(dec!(3.0), dec!(2.0), dec!(25)), dec!(25));
        assert_eq!(inventory_skew_bps(dec!(-5.0), dec!(2.0), dec!(25)), dec!(-25));
    }

    #[test]
    fn zero_max_base_avoids_division_by_zero() {
        let skew = inventory_skew_bps(dec!(1.0), dec!(0), dec!(25));
        assert_eq!(skew, dec!(0));
    }

    #[test]
    fn short_position_shifts_both_quotes_up_to_buy_back() {
        // mid = 2000, half_spread = 8.5bps of mid = 1.7
        // skew = -10.5875bps of mid = -2.1175 -> both sides move UP by 2.1175
        let mid = dec!(2000);
        let half_spread = mid * bps_to_fraction(dec!(8.5));
        let skew_bps = inventory_skew_bps(dec!(-0.847), dec!(2.0), dec!(25));
        let (bid, ask) = skewed_quotes(mid, half_spread, skew_bps);
        // bid = 2000 - 1.7 + 2.1175: more aggressive, sellers hit it, short shrinks
        assert_eq!(bid, dec!(2000.4175));
        // ask = 2000 + 1.7 + 2.1175: further away, fewer sales
        assert_eq!(ask, dec!(2003.8175));
    }

    #[test]
    fn long_position_shifts_both_quotes_down_to_sell() {
        let mid = dec!(2000);
        let half_spread = mid * bps_to_fraction(dec!(5));
        let (bid, ask) = skewed_quotes(mid, half_spread, dec!(10));
        assert!(bid < mid - half_spread);
        assert!(ask < mid + half_spread);
    }

    #[test]
    fn flat_position_produces_symmetric_quotes_around_mid() {
        let mid = dec!(2000);
        let half_spread = mid * bps_to_fraction(dec!(5));
        let (bid, ask) = skewed_quotes(mid, half_spread, dec!(0));
        assert_eq!(mid - bid, ask - mid);
    }
}
