//! Core data types shared across `bot_core`, `dashboard_api`, and (future)
//! `AlphaLab` (ТЗ §6.1).

mod error;
mod fill;
mod order;
mod orderbook;
mod venue;

pub use error::BotError;
pub use fill::{
    Alert, AlertKind, AlertSeverity, Fill, HealthSnapshot, PnLState, PositionState, Quote,
    RegimeState, SignalState,
};
pub use order::{CancelOrderCmd, OpenOrder, OrderCmd, OrderState, PlaceOrderCmd};
pub use orderbook::{Level, Orderbook, Trade};
pub use venue::{Regime, RunMode, Side, Venue, VenueStatus};
