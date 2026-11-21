//! Spread calculation (§5.4): `base_spread = base_spread_bps *
//! regime.spread_mult`.

use rust_decimal::Decimal;
use shared_core::math::bps_to_fraction;

/// Computes the effective half-spread (in price units) for a given mid
/// price, base spread (bps), and regime spread multiplier.
///
/// Returns `(half_spread, full_spread_bps)` where `full_spread_bps =
/// base_spread_bps * spread_mult` and `half_spread = mid *
/// (full_spread_bps_as_fraction / 2)`.
#[must_use]
pub fn effective_spread(mid: Decimal, base_spread_bps: Decimal, spread_mult: f64) -> (Decimal, Decimal) {
    let spread_mult_dec = Decimal::try_from(spread_mult).unwrap_or(Decimal::ONE);
    let full_spread_bps = base_spread_bps * spread_mult_dec;
    let full_spread_fraction = bps_to_fraction(full_spread_bps);
    let half_spread = mid * full_spread_fraction / Decimal::TWO;
    (half_spread, full_spread_bps)
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn base_spread_with_ranging_multiplier() {
        // base_spread_bps = 10, mult = 1.0 -> full = 10bps, half = 5bps of mid
        let (half, full_bps) = effective_spread(dec!(2000), dec!(10), 1.0);
        assert_eq!(full_bps, dec!(10));
        // 5bps of 2000 = 2000 * 0.0005 = 1.0
        assert_eq!(half, dec!(1.0));
    }

    #[test]
    fn trending_multiplier_widens_spread() {
        // base 10bps * 1.5 = 15bps full, 7.5bps half
        let (half, full_bps) = effective_spread(dec!(2000), dec!(10), 1.5);
        assert_eq!(full_bps, dec!(15));
        // 7.5bps of 2000 = 2000 * 0.00075 = 1.5
        assert_eq!(half, dec!(1.5));
    }

    #[test]
    fn chaotic_multiplier_widens_spread_further() {
        let (_, full_bps) = effective_spread(dec!(2000), dec!(10), 2.5);
        assert_eq!(full_bps, dec!(25));
    }

    #[test]
    fn zero_mid_yields_zero_half_spread() {
        let (half, _) = effective_spread(dec!(0), dec!(10), 1.0);
        assert_eq!(half, dec!(0));
    }
}
