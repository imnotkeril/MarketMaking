//! Persistence layer (ADR-005): `PgPool` connection/migration helpers, the
//! buffered batch [`db::PersistenceWriter`], and per-table
//! [`repositories`]. [`redis`] is an optional thin pub/sub helper, unused by
//! the MVP single-process wiring (ADR-002).

pub mod db;
pub mod mdx;
pub mod order_events;
pub mod recorder;
pub mod redis;
pub mod repositories;

pub use db::{connect, migrate, PersistenceWriter};
