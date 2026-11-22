//! Quote sizing (§5.4, H-B11): the quote is a USD notional (a fraction of
//! capital), converted to base units at the live mid:
//! `size = (quote_notional_usd / mid) * regime.size_mult`.

use rust_decimal::Decimal;

use crate::config::usd_to_base;

/// Computes the per-side quote size in base units from the configured USD
/// notional, the current mid and the regime's size multiplier. Zero while
/// `mid` is unknown, so nothing is ever sized from a missing price.
///
/// `size_mult` is clamped to `>= 0` (a negative multiplier from a
/// misconfigured/erroring classifier would otherwise flip the sign of the
/// order size).
#[must_use]
pub fn quote_size(quote_notional_usd: Decimal, mid: Decimal, size_mult: f64) -> Decimal {
    let mult = Decimal::try_from(size_mult.max(0.0)).unwrap_or(Decimal::ONE);
    usd_to_base(quote_notional_usd, mid) * mult
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn ranging_multiplier_keeps_base_size() {
        // $200 at mid 2000 = 0.1 base
        assert_eq!(quote_size(dec!(200), dec!(2000), 1.0), dec!(0.1));
    }

    #[test]
    fn trending_multiplier_reduces_size() {
        assert_eq!(quote_size(dec!(200), dec!(2000), 0.5), dec!(0.05));
    }

    #[test]
    fn chaotic_multiplier_can_shrink_to_near_zero() {
        assert_eq!(quote_size(dec!(200), dec!(2000), 0.1), dec!(0.01));
    }

    #[test]
    fn negative_multiplier_is_clamped_to_zero() {
        assert_eq!(quote_size(dec!(200), dec!(2000), -1.0), dec!(0));
    }

    #[test]
    fn zero_multiplier_yields_zero_size() {
        assert_eq!(quote_size(dec!(200), dec!(2000), 0.0), dec!(0));
    }

    #[test]
    fn no_mid_means_no_size() {
        assert_eq!(quote_size(dec!(500), Decimal::ZERO, 1.0), Decimal::ZERO);
    }

    #[test]
    fn five_hundred_dollar_quote_is_pair_agnostic() {
        // BTC ~ $60k: ~0.00833 BTC; ETH ~ $3k: ~0.1667 ETH; same $500 either way.
        let btc = quote_size(dec!(500), dec!(60000), 1.0);
        let eth = quote_size(dec!(500), dec!(3000), 1.0);
        assert_eq!(btc.round_dp(5), dec!(0.00833));
        assert_eq!(eth.round_dp(4), dec!(0.1667));
        assert_eq!((btc * dec!(60000)).round_dp(6), dec!(500));
        assert_eq!((eth * dec!(3000)).round_dp(6), dec!(500));
    }
}
