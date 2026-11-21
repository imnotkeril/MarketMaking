//! Venue and side enums (ТЗ §6.1).

use serde::{Deserialize, Serialize};

/// Order / trade side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Side {
    Buy,
    Sell,
}

impl Side {
    /// Returns the opposite side.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Buy => Self::Sell,
            Self::Sell => Self::Buy,
        }
    }

    /// Sign convention: `+1` for `Buy`, `-1` for `Sell`.
    ///
    /// Used by P&L attribution (§5.6) where signed quantities are summed
    /// directly rather than branching on `Side` everywhere.
    #[must_use]
    pub const fn sign(self) -> i64 {
        match self {
            Self::Buy => 1,
            Self::Sell => -1,
        }
    }
}

/// Supported trading venues (MVP: public market data only, §7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Venue {
    Binance,
    Coinbase,
    Kraken,
}

impl Venue {
    /// All venues in MVP scope, in routing-priority order (§5.5:
    /// "Binance → Coinbase → Kraken").
    pub const ALL: [Self; 3] = [Self::Binance, Self::Coinbase, Self::Kraken];

    /// Human-readable lowercase name, used in metric labels / log fields.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Binance => "binance",
            Self::Coinbase => "coinbase",
            Self::Kraken => "kraken",
        }
    }
}

impl std::fmt::Display for Venue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Market regime classification (§5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Regime {
    Ranging,
    Trending,
    Chaotic,
}

impl std::fmt::Display for Regime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::Ranging => "RANGING",
            Self::Trending => "TRENDING",
            Self::Chaotic => "CHAOTIC",
        };
        f.write_str(s)
    }
}

/// Connectivity status for a venue (Page 6.1 component status grid).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum VenueStatus {
    Connected,
    Degraded,
    Down,
}

/// Run mode controlled by PAUSE/UNPAUSE/KILL endpoints (§9.1, §8.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RunMode {
    #[default]
    Running,
    Paused,
    Killed,
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn side_opposite_and_sign() {
        assert_eq!(Side::Buy.opposite(), Side::Sell);
        assert_eq!(Side::Sell.opposite(), Side::Buy);
        assert_eq!(Side::Buy.sign(), 1);
        assert_eq!(Side::Sell.sign(), -1);
    }

    #[test]
    fn venue_display_matches_as_str() {
        for venue in Venue::ALL {
            assert_eq!(venue.to_string(), venue.as_str());
        }
    }

    #[test]
    fn run_mode_default_is_running() {
        assert_eq!(RunMode::default(), RunMode::Running);
    }
}
