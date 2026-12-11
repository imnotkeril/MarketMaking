//! Quoting Engine (§5.4): spread calculation, inventory skew, sizing, and
//! the cyclic [`engine::QuotingEngine`] task that ties them together.

pub mod avellaneda;
pub mod engine;
pub mod event_requote;
pub mod fair_value;
pub mod inventory_age;
pub mod lead;
pub mod sizer;
pub mod skew;
pub mod spread;
pub mod toxicity;

pub use avellaneda::{AsModel, AsSettings, VenueK};
pub use engine::{QuotingEngine, QuotingEngineConfig, QuotingConfigValues};
pub use event_requote::{EventRequoteSettings, OrderBudget, RequoteTrigger};
pub use fair_value::{microprice, FairValue, FairValueSettings};
pub use lead::{LeadPullSettings, LeadSettings};
pub use sizer::quote_size;
pub use skew::{inventory_skew_bps, skewed_quotes};
pub use spread::effective_spread;
pub use toxicity::{ToxicitySettings, ToxicityState, ToxicityView};
