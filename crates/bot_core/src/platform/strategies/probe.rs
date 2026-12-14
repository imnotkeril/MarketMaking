//! Smoke test of the runtime: every `every_secs` one small post-only buy at the
//! best bid, cancelled after `cancel_after_secs`; a fill is closed at market.
//! Exercises orders, cancels, fills and timers. Loses the spread by design.

use chrono::Duration;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_core::market::{ExecKind, InstrumentId, OrderKind, Stream, Subscription, Tif};
use shared_core::types::Side;

use crate::platform::runtime::{
    Category, Ctx, Event, FieldError, InstanceCfg, NewOrder, ParamKind, ParamSpec, Params, Strategy, StrategyMeta, TimerId,
};

const PLACE: TimerId = 1;
const CANCEL: TimerId = 2;

/// Static description.
#[must_use]
pub fn meta() -> StrategyMeta {
    let int = |name, max, default: i64, description| ParamSpec {
        name,
        kind: ParamKind::Int { min: 1, max },
        default: Some(json!(default)),
        description,
    };
    StrategyMeta {
        name: "probe",
        category: Category::Diagnostic,
        version: 1,
        description: "Smoke test: one small post-only order on a timer.",
        params: vec![
            int("every_secs", 3_600, 30, "Seconds between two orders."),
            int("cancel_after_secs", 3_599, 10, "Seconds until an unfilled order is cancelled."),
            ParamSpec {
                name: "order_usd",
                kind: ParamKind::Decimal { min: Decimal::ONE, max: Decimal::from(1_000_000) },
                default: Some(json!("200")),
                description: "Order notional, quote units.",
            },
        ],
    }
}

/// Builds the strategy from validated parameters.
///
/// # Errors
/// More than one instrument, or an order that would outlive its interval.
pub fn build(cfg: &InstanceCfg, params: &Params) -> Result<Box<dyn Strategy>, FieldError> {
    let [instrument] = cfg.instruments.as_slice() else {
        return Err(FieldError::new("instruments", "probe trades exactly one"));
    };
    let every = params.int("every_secs")?;
    let cancel_after = params.int("cancel_after_secs")?;
    if cancel_after >= every {
        return Err(FieldError::new("params.cancel_after_secs", "must be below every_secs"));
    }
    Ok(Box::new(Probe {
        instrument: instrument.clone(),
        every: Duration::seconds(every),
        cancel_after: Duration::seconds(cancel_after),
        order_usd: params.decimal("order_usd")?,
        live: Live::default(),
    }))
}

/// Client ids of the orders that are not finished.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Live {
    entry: Option<String>,
    exit: Option<String>,
}

struct Probe {
    instrument: InstrumentId,
    every: Duration,
    cancel_after: Duration,
    order_usd: Decimal,
    live: Live,
}

impl Probe {
    /// Closes the position unless an exit is already on its way.
    fn close(&mut self, ctx: &mut Ctx<'_>) {
        let qty = ctx.position_qty(&self.instrument);
        if qty.is_zero() || self.live.exit.is_some() {
            return;
        }
        self.live.exit = Some(ctx.submit(NewOrder {
            instrument: self.instrument.clone(),
            side: if qty > Decimal::ZERO { Side::Sell } else { Side::Buy },
            qty: qty.abs(),
            kind: OrderKind::Market,
            tif: Tif::Ioc,
            reduce_only: true,
        }));
    }

    fn place(&mut self, ctx: &mut Ctx<'_>) {
        if self.live.entry.is_some() || ctx.locked() {
            return;
        }
        let Some(bid) = ctx.book(&self.instrument).and_then(|b| b.bids.first()).map(|l| l.price) else { return };
        let Some(meta) = ctx.instrument(&self.instrument) else { return };
        let one = meta.notional(Decimal::ONE, bid);
        if one <= Decimal::ZERO {
            return;
        }
        let qty = meta.floor_qty(self.order_usd / one);
        if qty.is_zero() {
            ctx.log("order_usd is below one lot");
            return;
        }
        self.live.entry = Some(ctx.submit(NewOrder {
            instrument: self.instrument.clone(),
            side: Side::Buy,
            qty,
            kind: OrderKind::Limit { price: bid },
            tif: Tif::PostOnly,
            reduce_only: false,
        }));
        ctx.set_timer(CANCEL, ctx.now() + self.cancel_after);
    }

    fn forget(&mut self, client_id: &str) {
        for slot in [&mut self.live.entry, &mut self.live.exit] {
            if slot.as_deref() == Some(client_id) {
                *slot = None;
            }
        }
    }
}

impl Strategy for Probe {
    fn meta(&self) -> StrategyMeta {
        meta()
    }

    fn subscriptions(&self) -> Vec<Subscription> {
        vec![Subscription { instruments: vec![self.instrument.clone()], streams: vec![Stream::Book, Stream::Trades] }]
    }

    fn on_start(&mut self, ctx: &mut Ctx<'_>) {
        ctx.set_timer(PLACE, ctx.now() + self.every);
    }

    fn on_event(&mut self, ev: &Event, ctx: &mut Ctx<'_>) {
        match ev {
            Event::Timer(PLACE) => {
                ctx.set_timer(PLACE, ctx.now() + self.every);
                if ctx.position_qty(&self.instrument).is_zero() {
                    self.place(ctx);
                } else {
                    // An earlier exit was refused or only partly filled.
                    self.close(ctx);
                }
            }
            Event::Timer(CANCEL) => {
                if let Some(id) = self.live.entry.clone() {
                    ctx.cancel(id);
                }
            }
            Event::Exec(e) => match &e.kind {
                ExecKind::Fill(f) => {
                    if f.remaining.is_zero() {
                        self.forget(&e.client_id);
                    }
                    self.close(ctx);
                }
                ExecKind::Cancelled { .. } | ExecKind::Reject { .. } => self.forget(&e.client_id),
                ExecKind::Ack | ExecKind::Triggered { .. } => {}
            },
            Event::Refused { client_id, .. } => self.forget(client_id),
            _ => {}
        }
    }

    fn on_stop(&mut self, _ctx: &mut Ctx<'_>) {}

    fn snapshot(&self) -> Value {
        json!(self.live)
    }

    fn restore(&mut self, snapshot: &Value) -> Result<(), String> {
        self.live = Live::deserialize(snapshot).map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::runtime::core::{InputKind, InstanceCore, State};
    use crate::platform::runtime::testkit::{book, btc, cfg, core, drive, input, trade};
    use crate::platform::strategies::registry;
    use rust_decimal_macros::dec;
    use shared_core::market::{Execution, OrderStatus};

    /// Defaults: every 30 s, cancel after 10 s, 200 USD = 2 at 100.
    fn started(latency_ms: u32) -> InstanceCore {
        let mut c = core(registry::build(&cfg(latency_ms)).unwrap(), latency_ms);
        drive(&mut c, input(0, InputKind::Start { warmup: false }));
        drive(&mut c, book(1, dec!(100), dec!(100.1)));
        c
    }

    #[test]
    fn should_place_one_post_only_buy_at_the_best_bid_and_cancel_it() {
        let mut c = started(0);
        assert!(drive(&mut c, input(29_999, InputKind::Tick)).intents.is_empty());
        let out = drive(&mut c, input(30_000, InputKind::Tick));
        let [order] = out.intents.as_slice() else { panic!("{:?}", out.intents) };
        assert_eq!((order.side, order.qty, order.tif), (Side::Buy, dec!(2), Tif::PostOnly));
        assert_eq!(order.kind, OrderKind::Limit { price: dec!(100) });
        drive(&mut c, input(40_000, InputKind::Tick));
        assert_eq!(c.account().exec().order(&order.client_id).unwrap().status, OrderStatus::Cancelled);
        assert_eq!(drive(&mut c, input(60_000, InputKind::Tick)).intents.len(), 1, "next round");
    }

    #[test]
    fn should_close_a_partial_fill_at_market_and_end_flat() {
        for latency_ms in [0, 50] {
            let mut c = started(latency_ms);
            drive(&mut c, input(30_000, InputKind::Tick));
            drive(&mut c, input(30_100, InputKind::Tick));
            // Through our price: 0.5, then the rest while the exit may be in flight.
            let out = drive(&mut c, trade(30_200, dec!(99.9), dec!(0.5), Side::Sell));
            assert!(out.intents[0].reduce_only, "{latency_ms}");
            drive(&mut c, trade(30_210, dec!(99.9), dec!(5), Side::Sell));
            for ms in [30_300, 60_000, 60_100] {
                drive(&mut c, input(ms, InputKind::Tick));
            }
            let p = c.account().exec().position(&btc());
            assert!(p.qty.is_zero() && p.fees > Decimal::ZERO, "{latency_ms}: {p:?}");
            assert_eq!(*c.state(), State::Running);
        }
    }

    #[test]
    fn should_not_trade_without_a_book_or_while_killed() {
        let mut c = core(registry::build(&cfg(0)).unwrap(), 0);
        drive(&mut c, input(0, InputKind::Start { warmup: false }));
        assert!(drive(&mut c, input(30_000, InputKind::Tick)).intents.is_empty());
        let mut c = started(0);
        drive(&mut c, input(2, InputKind::Kill { on: true, reason: "test".into() }));
        assert!(drive(&mut c, input(30_000, InputKind::Tick)).intents.is_empty());
    }

    #[test]
    fn should_restore_its_own_snapshot() {
        let mut c = started(0);
        drive(&mut c, input(30_000, InputKind::Tick));
        let snapshot = c.snapshot().unwrap();
        assert_eq!(snapshot["entry"], "probe-1-1");
        let mut fresh = core(registry::build(&cfg(0)).unwrap(), 0);
        fresh.restore_strategy(&snapshot).unwrap();
        assert_eq!(fresh.snapshot().unwrap(), snapshot);
        assert!(fresh.restore_strategy(&json!({"entry": 5})).is_err());
    }

    #[test]
    fn should_refuse_an_order_that_outlives_its_interval() {
        let mut c = cfg(0);
        c.params.insert("every_secs".into(), json!(10));
        let err = registry::build(&c).err().expect("refused");
        assert_eq!(err.field, "params.cancel_after_secs");
    }
}
