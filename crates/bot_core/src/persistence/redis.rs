//! Thin Redis pub/sub helper (optional; SPEC mentions Redis as an optional
//! cross-process fan-out for the dashboard, but MVP runs `dashboard_api` in
//! the same process via the in-memory [`crate::bus::Bus`] — ADR-002).
//!
//! This module is currently a minimal connection-manager wrapper, unused by
//! the MVP wiring in `main.rs`. It exists so future multi-process
//! deployments can publish bus events to Redis without re-deriving the
//! connection setup.

use redis::aio::ConnectionManager;
use redis::{AsyncCommands, Client, RedisError};

/// Connects to Redis and returns a cloneable [`ConnectionManager`].
///
/// # Errors
/// Returns [`RedisError`] if the client cannot be constructed or the initial
/// connection fails.
pub async fn connect(redis_url: &str) -> Result<ConnectionManager, RedisError> {
    let client = Client::open(redis_url)?;
    client.get_connection_manager().await
}

/// Publishes `payload` to `channel`.
///
/// # Errors
/// Returns [`RedisError`] if the `PUBLISH` command fails.
pub async fn publish(conn: &mut ConnectionManager, channel: &str, payload: &[u8]) -> Result<(), RedisError> {
    let _: i64 = conn.publish(channel, payload).await?;
    Ok(())
}
