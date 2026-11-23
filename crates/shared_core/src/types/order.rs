//! Order lifecycle types (SPEC §2.2, ТЗ §7.1).
//!
//! Lifecycle state machine (identical for paper and live, SPEC §2.2):
//!
//! ```text
//! CREATED -> SENT -> ACK -> FILLED | CANCELLED
//!                      `--> PARTIALLY_FILLED -> FILLED | CANCELLED
//! ```

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::venue::{Side, Venue};

/// Order lifecycle state (SPEC §2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OrderState {
    /// `place_limit_order()` called by Order Router; not yet sent to venue.
    Created,
    /// Order accepted internally, simulated/real placement latency timer
    /// started.
    Sent,
    /// Order is resting on the venue's book at (price, `remaining_size`).
    Ack,
    /// One or more (but not all) of `remaining_size` has been filled.
    PartiallyFilled,
    /// `remaining_size == 0`; order fully filled.
    Filled,
    /// Order removed from the resting book before being fully filled.
    Cancelled,
}

impl OrderState {
    /// `true` if the order can still receive fills or be cancelled
    /// (i.e. is resting on a venue book).
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Ack | Self::PartiallyFilled)
    }

    /// `true` if this is a terminal state (no further transitions).
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Filled | Self::Cancelled)
    }
}

/// A command to place or cancel an order, flowing Quoting -> Risk -> Router
/// on the `order_cmd` mpsc channel (ARCHITECTURE §3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum OrderCmd {
    Place(PlaceOrderCmd),
    Cancel(CancelOrderCmd),
    /// Cancel all open orders on a single venue (e.g. on stale-data pause).
    CancelAllVenue(Venue),
}

/// Request to place a post-only limit order (§5.5 — post-only is the only
/// order type in MVP).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaceOrderCmd {
    pub client_order_id: Uuid,
    pub venue: Venue,
    pub side: Side,
    pub price: Decimal,
    pub size: Decimal,
    pub post_only: bool,
    /// Aggregated (cross-venue) mid when the quote was decided (F-05);
    /// carried from the order to its fills.
    #[serde(default)]
    pub mid_at_quote: Option<Decimal>,
}

/// Request to cancel a previously placed order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CancelOrderCmd {
    pub venue: Venue,
    pub order_id: String,
}

/// A currently-open order as reported by `VenueClient::get_open_orders()`
/// (ТЗ §7.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenOrder {
    pub order_id: String,
    pub venue: Venue,
    pub side: Side,
    pub price: Decimal,
    pub size: Decimal,
    pub remaining_size: Decimal,
    pub state: OrderState,
    pub created_at: DateTime<Utc>,
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn order_state_open_terminal_classification() {
        assert!(OrderState::Ack.is_open());
        assert!(OrderState::PartiallyFilled.is_open());
        assert!(!OrderState::Created.is_open());
        assert!(!OrderState::Sent.is_open());
        assert!(!OrderState::Filled.is_open());
        assert!(!OrderState::Cancelled.is_open());

        assert!(OrderState::Filled.is_terminal());
        assert!(OrderState::Cancelled.is_terminal());
        assert!(!OrderState::Ack.is_terminal());
    }
}
