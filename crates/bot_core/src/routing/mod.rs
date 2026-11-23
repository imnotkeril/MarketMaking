//! Order Router and Reconciler (§5.5, §7.4).
//!
//! [`router::Router`] is the sole consumer of the `order_cmd` `mpsc` channel
//! (ADR-003: Quoting -> Risk -> Router chain). It runs the §8.1 pre-trade
//! checks via [`crate::risk::RiskManager`] and dispatches approved commands
//! to the targeted venue's [`shared_core::venues::VenueClient`].
//!
//! [`reconciler::Reconciler`] runs a periodic open-order audit (default 5s)
//! across all venues, publishing [`shared_core::types::Alert`]s with
//! [`shared_core::types::AlertKind::Reconciliation`] on any mismatch.

pub mod fill_pnl;
pub mod reconciler;
pub mod router;
pub mod tracked;

pub use fill_pnl::FillPnlTracker;
pub use reconciler::Reconciler;
pub use router::Router;
pub use tracked::TrackedOrders;
