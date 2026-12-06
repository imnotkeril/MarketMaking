//! Venue-neutral market model (platform BLUEPRINT ADR-P1).
//!
//! [`InstrumentId`] / [`Instrument`] describe what trades where; [`MdEvent`]
//! is the normalized public market-data event every connector emits;
//! [`MarketData`] (feature `venues`) is the connector trait. Order entry is a
//! separate trait (F2), so data-only consumers never see an order surface.
//!
//! The old closed [`crate::types::Venue`] enum stays for the MM bot until it
//! migrates (F3); new code uses the string-backed [`VenueId`].

mod event;
mod ids;
mod instrument;
#[cfg(feature = "venues")]
mod source;

pub use event::{
    Bbo, BookSnapshot, Funding, Liquidation, Mark, MdEvent, MdPayload, OpenInterest, Stream,
    StreamGap, TradePrint,
};
pub use ids::{InstrumentId, Kind, VenueId};
pub use instrument::{Instrument, InstrumentStatus};
#[cfg(feature = "venues")]
pub use source::{MarketData, Subscription};
