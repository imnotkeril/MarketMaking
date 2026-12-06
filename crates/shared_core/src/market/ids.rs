//! Venue and instrument identifiers.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::types::BotError;

/// Config-defined venue id such as `binance_usdm`, `bybit_linear`, `gate`.
///
/// One id per venue *product line* (a venue's spot and perp APIs differ, so
/// `binance` spot and `binance_usdm` are two ids). Lowercase ASCII letters,
/// digits and `_`, 1..=32 chars.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct VenueId(String);

impl VenueId {
    /// Validates and builds a venue id.
    ///
    /// # Errors
    /// [`BotError::ConfigError`] when the id is empty, longer than 32 chars or
    /// has characters outside `[a-z0-9_]`.
    pub fn new(id: impl Into<String>) -> Result<Self, BotError> {
        let id = id.into();
        let valid = !id.is_empty()
            && id.len() <= 32
            && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if valid {
            Ok(Self(id))
        } else {
            Err(BotError::ConfigError(format!("invalid venue id {id:?}")))
        }
    }

    /// The id as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for VenueId {
    type Error = BotError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<VenueId> for String {
    fn from(value: VenueId) -> Self {
        value.0
    }
}

impl fmt::Display for VenueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Instrument kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Spot,
    /// Perpetual swap (funding, no expiry).
    Perp,
    /// Dated future.
    Future,
    Option,
    /// Binary outcome contract priced in `[0, 1]` (Polymarket, Kalshi).
    Binary,
}

impl Kind {
    /// Lowercase name used in ids, metric labels and the DB.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Spot => "spot",
            Self::Perp => "perp",
            Self::Future => "future",
            Self::Option => "option",
            Self::Binary => "binary",
        }
    }
}

impl FromStr for Kind {
    type Err = BotError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "spot" => Ok(Self::Spot),
            "perp" => Ok(Self::Perp),
            "future" => Ok(Self::Future),
            "option" => Ok(Self::Option),
            "binary" => Ok(Self::Binary),
            other => Err(BotError::ConfigError(format!("unknown instrument kind {other:?}"))),
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Globally unique instrument key: venue + venue-native symbol + kind.
///
/// Text form `venue:SYMBOL:kind`, e.g. `binance_usdm:BTCUSDT:perp`. The symbol
/// is kept exactly as the venue spells it (`BTC-USDT-SWAP` on OKX, `BTC_USDT` on
/// Gate); cross-venue matching goes through base/quote on [`super::Instrument`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct InstrumentId {
    pub venue: VenueId,
    pub symbol: String,
    pub kind: Kind,
}

impl InstrumentId {
    /// Builds an id; the symbol must be non-empty and contain no `:`.
    ///
    /// # Errors
    /// [`BotError::ConfigError`] on an empty symbol or one containing `:`.
    pub fn new(venue: VenueId, symbol: impl Into<String>, kind: Kind) -> Result<Self, BotError> {
        let symbol = symbol.into();
        if symbol.is_empty() || symbol.contains(':') {
            return Err(BotError::ConfigError(format!("invalid symbol {symbol:?}")));
        }
        Ok(Self { venue, symbol, kind })
    }
}

impl fmt::Display for InstrumentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.venue, self.symbol, self.kind)
    }
}

impl FromStr for InstrumentId {
    type Err = BotError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut parts = s.split(':');
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(venue), Some(symbol), Some(kind), None) => {
                Self::new(VenueId::new(venue)?, symbol, kind.parse()?)
            }
            _ => Err(BotError::ConfigError(format!("invalid instrument id {s:?}, want venue:SYMBOL:kind"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_accept_lowercase_ids_and_reject_others() {
        assert!(VenueId::new("bybit_linear").is_ok());
        assert!(VenueId::new("gate2").is_ok());
        for bad in ["", "Binance", "okx-swap", "a b", &"x".repeat(33)] {
            assert!(VenueId::new(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn should_round_trip_instrument_id_text_form() {
        let id: InstrumentId = "okx_swap:BTC-USDT-SWAP:perp".parse().unwrap();
        assert_eq!(id.venue.as_str(), "okx_swap");
        assert_eq!(id.symbol, "BTC-USDT-SWAP");
        assert_eq!(id.kind, Kind::Perp);
        assert_eq!(id.to_string(), "okx_swap:BTC-USDT-SWAP:perp");
    }

    #[test]
    fn should_reject_malformed_instrument_ids() {
        for bad in ["binance_usdm:BTCUSDT", "binance_usdm:BTCUSDT:perp:x", "Binance:BTCUSDT:perp", "gate::spot", "gate:BTC_USDT:swap"] {
            assert!(bad.parse::<InstrumentId>().is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn should_reject_invalid_venue_id_in_serde() {
        let ok: VenueId = serde_json::from_str("\"mexc\"").unwrap();
        assert_eq!(ok.as_str(), "mexc");
        assert!(serde_json::from_str::<VenueId>("\"MEXC\"").is_err());
    }
}
