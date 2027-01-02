//! Parameters of the `mm_pro` parts, on top of the parameters of `mm`.
//!
//! Every part has its own switch and is off by default: with all of them off
//! `mm_pro` sends what `mm` sends (BIG-04 measures each part against that).

use rust_decimal::Decimal;
use serde_json::json;

use crate::platform::runtime::{FieldError, ParamKind, ParamSpec, Params};

use super::lead::LeadCfg;
use super::q01::{AsSkew, FlipCancel, InvAsym, Q01, VolWiden};

/// Ladder: deeper levels behind the engine's quote on each side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ladder {
    /// Orders per side, the engine's own included; 1 = off.
    pub levels: u32,
    /// Distance between levels, bps of the quote price.
    pub step_bps: Decimal,
    /// Size of each deeper level as a multiple of the engine's size.
    pub size_mult: Decimal,
}

/// Queue-aware keep: a resting order whose price is still wanted keeps its
/// place in the queue instead of being cancelled and sent again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keep {
    pub enabled: bool,
    /// Largest distance between the resting and the wanted price, bps.
    pub band_bps: Decimal,
}

/// Price shift and size tilt from the book of the quoted venue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Imbalance {
    pub enabled: bool,
    /// Levels per side in the imbalance.
    pub levels: usize,
    /// Shift of both quotes per unit of imbalance (-1..1), bps.
    pub shift_bps: Decimal,
    /// Share of the distance from mid to the touch microprice added to the shift.
    pub micro_weight: Decimal,
    /// Size tilt per unit of imbalance: the favoured side grows, the other shrinks.
    pub size_mult: Decimal,
}

/// Side pull on toxic flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Toxic {
    pub enabled: bool,
    /// Window of the signed print flow and of the own fill burst, ms.
    pub window_ms: i64,
    /// Net aggressor flow over all venues that pulls the side it runs into, USD; 0 = not used.
    pub flow_usd: Decimal,
    /// Own fills on one side within the window that pull that side; 0 = not used.
    pub fill_burst: u32,
    /// How long a pulled side stays out, ms.
    pub hold_ms: i64,
}

/// How the hedge order is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HedgeMode {
    /// Market order (taker fee).
    Taker,
    /// Post-only at the own touch, sent again each cycle until done (maker fee).
    Maker,
}

/// Hedge of the residual spot inventory on one perp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hedge {
    pub enabled: bool,
    /// Residual (spot net + perp) above this is hedged back to zero, USD.
    pub band_usd: Decimal,
    pub mode: HedgeMode,
    /// The engine skews on the residual instead of the spot net.
    pub skew_on_residual: bool,
}

/// All parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pro {
    pub ladder: Ladder,
    pub keep: Keep,
    pub imbalance: Imbalance,
    pub toxic: Toxic,
    pub hedge: Hedge,
    /// MM-Q01 quoting changes.
    pub q01: Q01,
    /// LEAD-01: pull / skew on a leading market (the last instrument).
    pub lead: LeadCfg,
}

impl Pro {
    /// Any part that changes what is sent on the spot venues.
    pub const fn any_overlay(&self) -> bool {
        self.ladder.levels > 1 || self.keep.enabled || self.imbalance.enabled || self.toxic.enabled || self.q01.any() || self.lead.enabled
    }
}

enum Kind {
    Int(i64, i64),
    Dec(&'static str, &'static str),
    Bool,
    Text(&'static [&'static str]),
}

#[rustfmt::skip]
const ROWS: &[(&str, Kind, &str, &str)] = &[
    ("ladder_levels", Kind::Int(1, 5), "1", "Orders per side, the engine's quote included; 1 = no ladder."),
    ("ladder_step_bps", Kind::Dec("0.5", "100"), "4", "Distance between ladder levels, bps."),
    ("ladder_size_mult", Kind::Dec("0.1", "5"), "1", "Size of a deeper level as a multiple of the quote size."),
    ("keep_queue", Kind::Bool, "false", "Keep a resting order whose price is still wanted instead of sending it again (keeps its queue place)."),
    ("keep_band_bps", Kind::Dec("0", "20"), "0", "Largest distance between resting and wanted price that is kept, bps; 0 = same price only."),
    ("imb_enabled", Kind::Bool, "false", "Shift and tilt the quotes by the book imbalance and microprice of their venue."),
    ("imb_levels", Kind::Int(1, 20), "5", "Book levels per side of the imbalance."),
    ("imb_shift_bps", Kind::Dec("0", "50"), "2", "Shift of both quotes per unit of imbalance, bps."),
    ("imb_micro_weight", Kind::Dec("0", "1"), "0", "Share of the mid-to-microprice distance added to the shift."),
    ("imb_size_mult", Kind::Dec("0", "1"), "0.5", "Size tilt per unit of imbalance."),
    ("tox_pull", Kind::Bool, "false", "Pull the side that toxic flow runs into."),
    ("tox_window_ms", Kind::Int(100, 60_000), "2000", "Window of print flow and own fill burst, ms."),
    ("tox_flow_usd", Kind::Dec("0", "1000000000"), "100000", "Net aggressor flow over all venues in the window that pulls a side, USD; 0 = off."),
    ("tox_fill_burst", Kind::Int(0, 100), "0", "Own fills on one side in the window that pull that side; 0 = off."),
    ("tox_hold_ms", Kind::Int(0, 60_000), "3000", "How long a pulled side stays out, ms."),
    ("as_skew", Kind::Bool, "false", "Shift both quotes with the signed print flow of all venues and the touch microprice (MM-Q01)."),
    ("as_window_ms", Kind::Int(100, 60_000), "1000", "Window of the print flow of as_skew, ms."),
    ("as_flow_usd", Kind::Dec("0", "1000000000"), "50000", "Net flow in the window at which the flow shift is full, USD."),
    ("as_flow_bps", Kind::Dec("0", "50"), "1", "Largest flow shift of both quotes, bps."),
    ("as_micro_weight", Kind::Dec("0", "5"), "0", "Multiple of the touch-microprice offset added to the shift."),
    ("vol_widen", Kind::Bool, "false", "Move both quotes away from the mid when the mid of the venue moved fast (MM-Q01)."),
    ("vw_window_ms", Kind::Int(100, 60_000), "5000", "Window of the mid range of vol_widen, ms."),
    ("vw_range_bps", Kind::Dec("0", "1000"), "5", "Mid range in the window above which the quotes widen, bps."),
    ("vw_widen_bps", Kind::Dec("0", "100"), "1", "Distance added per side per unit of (range / threshold - 1), bps."),
    ("vw_cap", Kind::Dec("0", "20"), "3", "Largest multiple of vw_widen_bps."),
    ("inv_asym", Kind::Bool, "false", "Quote the inventory-adding side further away (MM-Q01)."),
    ("ia_bps", Kind::Dec("0", "100"), "2", "Distance added to the adding side at a full position, bps."),
    ("flip_cancel", Kind::Bool, "false", "Take a side off when the book of its venue leans against it (MM-Q01)."),
    ("fc_levels", Kind::Int(1, 20), "3", "Book levels per side of the flip imbalance."),
    ("fc_threshold", Kind::Dec("0", "1"), "0.6", "Imbalance beyond which the endangered side is pulled."),
    ("fc_hold_ms", Kind::Int(0, 60_000), "1000", "How long a side pulled by flip_cancel stays out, ms."),
    ("hedge_enabled", Kind::Bool, "false", "Hedge the residual spot inventory on the perp listed in the instruments."),
    ("hedge_band_usd", Kind::Dec("0", "1000000000"), "1000", "Residual above this is hedged back to zero, USD."),
    ("hedge_mode", Kind::Text(&["taker", "maker"]), "taker", "taker = market order; maker = post-only at the touch until done."),
    ("hedge_skew_residual", Kind::Bool, "false", "The engine skews on spot + perp instead of the spot net."),
    ("lead_enabled", Kind::Bool, "false", "Quote off a leading market: the last instrument is the leader, not quoted (LEAD-01)."),
    ("lead_stream", Kind::Text(&["trades", "bbo"]), "trades", "Leader price from its prints or its best bid / ask."),
    ("lead_move_bps", Kind::Dec("0.1", "100"), "2", "Leader move the follower has not made yet that pulls the side it runs into, bps."),
    ("lead_basis_ms", Kind::Int(1_000, 3_600_000), "30000", "Time constant of the leader / follower basis, ms."),
    ("lead_hold_ms", Kind::Int(0, 60_000), "500", "How long a side pulled by the leader stays out, ms."),
    ("lead_skew", Kind::Dec("0", "1"), "0", "Share of the leader gap added to both quotes; 0 = pull only."),
    ("lead_skew_cap_bps", Kind::Dec("0", "50"), "3", "Largest leader skew, bps."),
];

/// Parameter descriptions of the parts.
pub fn specs() -> Vec<ParamSpec> {
    let dec = |text: &str| text.parse::<Decimal>().expect("range of the table is a decimal");
    ROWS.iter()
        .map(|(name, kind, default, description)| {
            let (kind, default) = match kind {
                Kind::Int(min, max) => (ParamKind::Int { min: *min, max: *max }, json!(default.parse::<i64>().expect("integer default"))),
                Kind::Dec(min, max) => (ParamKind::Decimal { min: dec(min), max: dec(max) }, json!(default)),
                Kind::Bool => (ParamKind::Bool, json!(*default == "true")),
                Kind::Text(choices) => (ParamKind::Text { choices }, json!(default)),
            };
            ParamSpec { name, kind, default: Some(default), description }
        })
        .collect()
}

impl Pro {
    /// Reads the validated parameters.
    ///
    /// # Errors
    /// A missing parameter (the specs give every one a default).
    pub fn new(p: &Params) -> Result<Self, FieldError> {
        let uint = |name: &str| p.int(name).map(|v| u32::try_from(v).unwrap_or(0));
        Ok(Self {
            ladder: Ladder { levels: uint("ladder_levels")?, step_bps: p.decimal("ladder_step_bps")?, size_mult: p.decimal("ladder_size_mult")? },
            keep: Keep { enabled: p.bool("keep_queue")?, band_bps: p.decimal("keep_band_bps")? },
            imbalance: Imbalance {
                enabled: p.bool("imb_enabled")?,
                levels: usize::try_from(p.int("imb_levels")?).unwrap_or(1),
                shift_bps: p.decimal("imb_shift_bps")?,
                micro_weight: p.decimal("imb_micro_weight")?,
                size_mult: p.decimal("imb_size_mult")?,
            },
            toxic: Toxic {
                enabled: p.bool("tox_pull")?,
                window_ms: p.int("tox_window_ms")?,
                flow_usd: p.decimal("tox_flow_usd")?,
                fill_burst: uint("tox_fill_burst")?,
                hold_ms: p.int("tox_hold_ms")?,
            },
            hedge: Hedge {
                enabled: p.bool("hedge_enabled")?,
                band_usd: p.decimal("hedge_band_usd")?,
                mode: if p.text("hedge_mode")? == "maker" { HedgeMode::Maker } else { HedgeMode::Taker },
                skew_on_residual: p.bool("hedge_skew_residual")?,
            },
            q01: Q01 {
                as_skew: AsSkew {
                    enabled: p.bool("as_skew")?,
                    window_ms: p.int("as_window_ms")?,
                    flow_usd: p.decimal("as_flow_usd")?,
                    flow_bps: p.decimal("as_flow_bps")?,
                    micro_weight: p.decimal("as_micro_weight")?,
                },
                vol_widen: VolWiden {
                    enabled: p.bool("vol_widen")?,
                    window_ms: p.int("vw_window_ms")?,
                    range_bps: p.decimal("vw_range_bps")?,
                    widen_bps: p.decimal("vw_widen_bps")?,
                    cap: p.decimal("vw_cap")?,
                },
                inv_asym: InvAsym { enabled: p.bool("inv_asym")?, bps: p.decimal("ia_bps")? },
                flip: FlipCancel {
                    enabled: p.bool("flip_cancel")?,
                    levels: usize::try_from(p.int("fc_levels")?).unwrap_or(1),
                    threshold: p.decimal("fc_threshold")?,
                    hold_ms: p.int("fc_hold_ms")?,
                },
            },
            lead: LeadCfg {
                enabled: p.bool("lead_enabled")?,
                trades: p.text("lead_stream")? == "trades",
                move_bps: p.decimal("lead_move_bps")?,
                basis_ms: p.int("lead_basis_ms")?,
                hold_ms: p.int("lead_hold_ms")?,
                skew: p.decimal("lead_skew")?,
                skew_cap_bps: p.decimal("lead_skew_cap_bps")?,
            },
        })
    }
}
