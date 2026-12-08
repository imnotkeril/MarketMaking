//! The connector trait.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use tokio::sync::mpsc;

use super::event::{MdEvent, Stream};
use super::ids::{InstrumentId, VenueId};
use super::instrument::Instrument;
use crate::types::BotError;

/// What to subscribe to: the cross product of instruments and streams.
/// Streams the connector does not support are ignored (see
/// [`MarketData::supported_streams`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscription {
    pub instruments: Vec<InstrumentId>,
    pub streams: Vec<Stream>,
}

/// Public market data of one venue product line. No keys, no order entry.
///
/// Implementations own their sockets and reconnect on their own; after a
/// reconnect or a detected sequence gap they emit a
/// [`super::MdPayload::Gap`] event before resuming.
#[async_trait]
pub trait MarketData: Send + Sync {
    /// The venue id this connector serves.
    fn venue(&self) -> &VenueId;

    /// Streams this connector can deliver.
    fn supported_streams(&self) -> &[Stream];

    /// All instruments currently listed (any status).
    ///
    /// # Errors
    /// Venue/HTTP or parse failures.
    async fn instruments(&self) -> Result<Vec<Instrument>, BotError>;

    /// Venue server time, used to measure the host clock offset.
    ///
    /// # Errors
    /// Venue/HTTP or parse failures.
    async fn server_time(&self) -> Result<DateTime<Utc>, BotError>;

    /// Last measured `exchange - host` clock offset in milliseconds, if any.
    fn clock_offset_ms(&self) -> Option<i64>;

    /// Starts streaming. Events of all requested instruments and streams go to
    /// the returned receiver until it is dropped; the connector then stops its
    /// tasks.
    ///
    /// # Errors
    /// An instrument of another venue, or a failure to start.
    async fn subscribe(&self, sub: Subscription) -> Result<mpsc::Receiver<MdEvent>, BotError>;
}
