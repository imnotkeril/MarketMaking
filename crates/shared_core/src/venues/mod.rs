//! Venue abstractions: the [`VenueClient`] trait (ТЗ §7.1) and its
//! implementations.
//!
//! MVP ships [`paper::PaperVenueClient`] (SPEC §2, ADR-001). The live clients
//! in [`live`] (`BinanceLiveClient`, `CoinbaseLiveClient`, `KrakenLiveClient`)
//! are drop-in implementations of the same trait, behind the `live` feature.

mod client;
pub mod paper;

#[cfg(feature = "live")]
pub mod live;

pub use client::VenueClient;
pub use paper::{FeeConfig, FillModel, LatencyConfig, PaperVenueClient, QueueStats};

#[cfg(feature = "live")]
pub use live::{
    BinanceLiveClient, CoinbaseLiveClient, KrakenLiveClient, LiveCredentials,
};
