//! Append-only order event log (H-B18, G3/G10): every router decision about an
//! order (CREATED before the venue call, then ACK / REJECT with reason /
//! CANCEL) is written through an [`OrderEventSink`]. [`PgOrderEventSink`]
//! stores them in the `order_events` table (migration 010).

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use tokio::sync::mpsc;
use tracing::error;
use rust_decimal::Decimal;
use shared_core::types::{Side, Venue};
use sqlx::PgPool;
use uuid::Uuid;

/// Lifecycle stage of an order event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderEventKind {
    /// Persisted before the order is sent to the venue.
    Created,
    /// The venue accepted the order and returned its id.
    Ack,
    /// Refused (pre-trade check, duplicate id, venue error); `reason` says why.
    Reject,
    /// Cancelled at the venue.
    Cancel,
}

impl OrderEventKind {
    /// Value stored in `order_events.event`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "CREATED",
            Self::Ack => "ACK",
            Self::Reject => "REJECT",
            Self::Cancel => "CANCEL",
        }
    }
}

/// One row of the order event log.
#[derive(Debug, Clone, PartialEq)]
pub struct OrderEvent {
    pub ts: DateTime<Utc>,
    pub venue: Venue,
    pub kind: OrderEventKind,
    pub client_order_id: Option<Uuid>,
    pub order_id: Option<String>,
    pub side: Option<Side>,
    pub size: Option<Decimal>,
    pub price: Option<Decimal>,
    pub reason: Option<String>,
}

impl OrderEvent {
    /// An event with only the mandatory fields set.
    #[must_use]
    pub fn new(venue: Venue, kind: OrderEventKind) -> Self {
        Self {
            ts: Utc::now(),
            venue,
            kind,
            client_order_id: None,
            order_id: None,
            side: None,
            size: None,
            price: None,
            reason: None,
        }
    }
}

/// Why an event could not be recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SinkError {
    /// A CREATED row for this `client_order_id` already exists.
    Duplicate,
    /// Storage failure.
    Failed(String),
}

/// Destination of the order event log.
#[async_trait]
pub trait OrderEventSink: Send + Sync {
    /// Appends `event`.
    ///
    /// # Errors
    /// [`SinkError::Duplicate`] when a CREATED row for the same client id
    /// exists, [`SinkError::Failed`] on a storage error.
    async fn record(&self, event: &OrderEvent) -> Result<(), SinkError>;
}

/// Queue depth of the background event writer.
const EVENT_QUEUE_CAP: usize = 4096;
/// Upper bound on one background event write.
const EVENT_WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Writes after-the-fact events (ACK / REJECT / CANCEL) on a background task
/// so the order path never waits on the database (R-21). Dropping every
/// returned sender ends the task once the queue is drained.
#[must_use]
pub fn spawn_event_writer(sink: Arc<dyn OrderEventSink>) -> mpsc::Sender<OrderEvent> {
    let (tx, mut rx) = mpsc::channel::<OrderEvent>(EVENT_QUEUE_CAP);
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            match tokio::time::timeout(EVENT_WRITE_TIMEOUT, sink.record(&event)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => error!(error = ?err, kind = event.kind.as_str(), "order event not recorded"),
                Err(_) => error!(kind = event.kind.as_str(), "order event write timed out; not recorded"),
            }
        }
    });
    tx
}

/// `order_events` table writer, scoped to one trading symbol.
pub struct PgOrderEventSink {
    pool: PgPool,
    symbol: String,
}

impl PgOrderEventSink {
    #[must_use]
    pub fn new(pool: PgPool, symbol: String) -> Self {
        Self { pool, symbol }
    }
}

#[async_trait]
impl OrderEventSink for PgOrderEventSink {
    async fn record(&self, e: &OrderEvent) -> Result<(), SinkError> {
        let side = e.side.map(|s| match s {
            Side::Buy => "BUY",
            Side::Sell => "SELL",
        });
        let res = sqlx::query(
            "INSERT INTO order_events \
             (ts, symbol, venue, event, client_order_id, order_id, side, size, price, reason) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(e.ts)
        .bind(&self.symbol)
        .bind(e.venue.to_string())
        .bind(e.kind.as_str())
        .bind(e.client_order_id)
        .bind(e.order_id.as_deref())
        .bind(side)
        .bind(e.size)
        .bind(e.price)
        .bind(e.reason.as_deref())
        .execute(&self.pool)
        .await;
        match res {
            Ok(_) => Ok(()),
            Err(sqlx::Error::Database(db)) if db.is_unique_violation() => Err(SinkError::Duplicate),
            Err(err) => Err(SinkError::Failed(err.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_name_kinds_like_the_check_constraint() {
        assert_eq!(OrderEventKind::Created.as_str(), "CREATED");
        assert_eq!(OrderEventKind::Ack.as_str(), "ACK");
        assert_eq!(OrderEventKind::Reject.as_str(), "REJECT");
        assert_eq!(OrderEventKind::Cancel.as_str(), "CANCEL");
    }
}
