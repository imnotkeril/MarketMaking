//! What a strategy instance can be told.

use serde::{Deserialize, Serialize};
use shared_core::market::{ExecEvent, InstrumentId, MdEvent};
use shared_core::types::Regime;

/// Strategy-chosen timer id; setting the same id again replaces the timer.
pub type TimerId = u32;

/// One event delivered to [`super::Strategy::on_event`], strictly in order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Event {
    /// Public market data of a subscribed instrument.
    Market(MdEvent),
    /// Something happened to one of the instance's orders.
    Exec(ExecEvent),
    /// An order was refused before it reached the paper engine (risk gate,
    /// storage, warmup). `code` is stable, `reason` is for people.
    Refused { client_id: String, code: String, reason: String },
    Timer(TimerId),
    /// Market data of the instrument cannot be trusted; resting orders are
    /// cancelled by the runtime.
    Stale(InstrumentId),
    /// Data is usable again (a new book arrived).
    Fresh(InstrumentId),
    /// Only orders that reduce a position pass from now on.
    Locked { reason: String },
    Unlocked,
    /// The regime the `bot` published at this time, from its recording. Only a
    /// replay over `md_*` sends it.
    Regime { regime: Regime, confidence: f64 },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_round_trip_every_shape_through_json_and_msgpack() {
        let id: InstrumentId = "binance_usdm:BTCUSDT:perp".parse().unwrap();
        for ev in [
            Event::Timer(7),
            Event::Stale(id.clone()),
            Event::Fresh(id),
            Event::Refused { client_id: "a-1-1".into(), code: "collar".into(), reason: "too far".into() },
            Event::Locked { reason: "daily loss".into() },
            Event::Unlocked,
            Event::Regime { regime: Regime::Chaotic, confidence: 0.75 },
        ] {
            let json: Event = serde_json::from_str(&serde_json::to_string(&ev).unwrap()).unwrap();
            assert_eq!(json, ev);
            let mp: Event = rmp_serde::from_slice(&rmp_serde::to_vec_named(&ev).unwrap()).unwrap();
            assert_eq!(mp, ev);
        }
    }
}
