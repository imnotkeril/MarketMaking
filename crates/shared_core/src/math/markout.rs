//! Markout of a fill (F-05): how the aggregated mid moved after the fill,
//! signed so that a positive number is good for us.

use rust_decimal::Decimal;

use crate::types::Side;

/// Markout horizons in seconds (F-05).
pub const HORIZONS_S: [i32; 4] = [1, 5, 30, 60];

/// Markout of one fill at one horizon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Markout {
    /// Basis points of the fill price; positive = good for us.
    pub bps: Decimal,
    /// Quote currency (USD); positive = good for us.
    pub usd: Decimal,
}

/// `side.sign() * (mid_h - fill_price)`, scaled by `size` (USD) and by
/// `1 / fill_price` (bps). A buy gains when the mid rises after the fill, a
/// sell gains when it falls. A non-positive `fill_price` yields zero bps.
#[must_use]
pub fn markout(side: Side, fill_price: Decimal, size: Decimal, mid_h: Decimal) -> Markout {
    let signed_move = Decimal::from(side.sign()) * (mid_h - fill_price);
    let bps = if fill_price > Decimal::ZERO {
        signed_move / fill_price * Decimal::from(10_000)
    } else {
        Decimal::ZERO
    };
    Markout { bps, usd: signed_move * size }
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn buy_gains_when_mid_rises_after_the_fill() {
        let m = markout(Side::Buy, dec!(2000), dec!(2), dec!(2001));
        assert_eq!(m.usd, dec!(2));
        assert_eq!(m.bps, dec!(5));
    }

    #[test]
    fn buy_loses_when_mid_falls_after_the_fill() {
        let m = markout(Side::Buy, dec!(2000), dec!(1), dec!(1998));
        assert_eq!(m.usd, dec!(-2));
        assert_eq!(m.bps, dec!(-10));
    }

    #[test]
    fn sell_gains_when_mid_falls_after_the_fill() {
        let m = markout(Side::Sell, dec!(2000), dec!(1.5), dec!(1999));
        assert_eq!(m.usd, dec!(1.5));
        assert_eq!(m.bps, dec!(5));
    }

    #[test]
    fn sell_loses_when_mid_rises_after_the_fill() {
        let m = markout(Side::Sell, dec!(2000), dec!(1), dec!(2002));
        assert_eq!(m.usd, dec!(-2));
        assert_eq!(m.bps, dec!(-10));
    }

    #[test]
    fn zero_price_gives_zero_bps_not_a_panic() {
        let m = markout(Side::Buy, dec!(0), dec!(1), dec!(5));
        assert_eq!(m.bps, Decimal::ZERO);
    }
}
