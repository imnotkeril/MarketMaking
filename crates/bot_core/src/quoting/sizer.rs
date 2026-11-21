//! Quote sizing (§5.4): `size = quote_size_eth * regime.size_mult`.

use rust_decimal::Decimal;

/// Computes the per-side quote size given the configured base size (ETH)
/// and the current regime's size multiplier.
///
/// `size_mult` is clamped to `>= 0` (a negative multiplier from a
/// misconfigured/erroring classifier would otherwise flip the sign of the
/// order size).
#[must_use]
pub fn quote_size(quote_size_eth: Decimal, size_mult: f64) -> Decimal {
    let mult = Decimal::try_from(size_mult.max(0.0)).unwrap_or(Decimal::ONE);
    quote_size_eth * mult
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn ranging_multiplier_keeps_base_size() {
        assert_eq!(quote_size(dec!(0.1), 1.0), dec!(0.1));
    }

    #[test]
    fn trending_multiplier_reduces_size() {
        // 0.1 * 0.5 = 0.05
        assert_eq!(quote_size(dec!(0.1), 0.5), dec!(0.05));
    }

    #[test]
    fn chaotic_multiplier_can_shrink_to_near_zero() {
        // 0.1 * 0.1 = 0.01
        assert_eq!(quote_size(dec!(0.1), 0.1), dec!(0.01));
    }

    #[test]
    fn negative_multiplier_is_clamped_to_zero() {
        assert_eq!(quote_size(dec!(0.1), -1.0), dec!(0));
    }

    #[test]
    fn zero_multiplier_yields_zero_size() {
        assert_eq!(quote_size(dec!(0.1), 0.0), dec!(0));
    }
}
