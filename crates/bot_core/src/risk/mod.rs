//! Risk Management (§8): pre-trade checks, position tracking, P&L
//! accounting (FIFO, §5.6), and the kill switch (§8.3).

pub mod kill_switch;
pub mod limits;
pub mod manager;
pub mod pnl;
pub mod position;

pub use kill_switch::{
    breach_reason, cancel_until_flat, AllVenuesDown, CancelPolicy, DailyLossLimit, FlatOutcome, KillSwitch,
};
pub use limits::{OrderCapInput, OrderCaps, DEFAULT_PRICE_COLLAR_BPS, PreTradeCheckInput, RiskLimits, RiskLimitsConfig};
pub use manager::RiskManager;
pub use pnl::PnLAccount;
pub use position::PositionTracker;
