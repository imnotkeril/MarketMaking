//! Quoting Engine (§5.4): spread calculation, inventory skew, sizing, the
//! synchronous [`core::QuotingCore`] that ties them together, and its async
//! host, the cyclic [`engine::QuotingEngine`] task.

pub mod avellaneda;
pub mod core;
pub mod engine;
mod episode_log;
pub mod event_requote;
pub mod fair_value;
pub mod inventory_age;
pub mod lead;
pub mod sizer;
pub mod skew;
pub mod spread;
pub mod toxicity;

pub use avellaneda::{AsModel, AsSettings, VenueK};
pub use self::core::{QuoteAction, QuotingConfigValues, QuotingCore, QuotingEngineConfig};
pub use engine::QuotingEngine;
pub use event_requote::{EventRequoteSettings, OrderBudget, RequoteTrigger};
pub use fair_value::{microprice, FairValue, FairValueSettings};
pub use lead::{LeadPullSettings, LeadSettings};
pub use sizer::quote_size;
pub use skew::{inventory_skew_bps, skewed_quotes};
pub use spread::effective_spread;
pub use toxicity::{ToxicitySettings, ToxicityState, ToxicityView};
