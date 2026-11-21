//! Decimal helper functions (R-04: all financial values use
//! `rust_decimal::Decimal`, never `f64`).

use rust_decimal::Decimal;

/// Convert a `Decimal` to `f64` for use in signal/statistical computations
/// (R-05: `f64` is acceptable for ratios, never for money).
///
/// Returns `0.0` if the conversion fails (extremely unlikely for the price
/// ranges this bot operates in); callers computing signals should treat a
/// `0.0` mid/price as "no data" upstream.
#[must_use]
pub fn to_f64(value: Decimal) -> f64 {
    value.try_into().unwrap_or(0.0)
}

/// Basis points (1 bps = 0.01%) as a `Decimal` multiplier, i.e.
/// `bps_to_fraction(25) == 0.0025`.
#[must_use]
pub fn bps_to_fraction(bps: Decimal) -> Decimal {
    bps / Decimal::from(10_000)
}

/// Convert a fraction (e.g. `0.0025`) to basis points (`25`).
#[must_use]
pub fn fraction_to_bps(fraction: Decimal) -> Decimal {
    fraction * Decimal::from(10_000)
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn bps_roundtrip() {
        let bps = dec!(25);
        let frac = bps_to_fraction(bps);
        assert_eq!(frac, dec!(0.0025));
        assert_eq!(fraction_to_bps(frac), bps);
    }

    #[test]
    fn to_f64_basic() {
        assert!((to_f64(dec!(2978.40)) - 2978.40).abs() < 1e-9);
    }
}
