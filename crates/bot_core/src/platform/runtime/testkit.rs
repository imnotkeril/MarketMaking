//! Shared fixtures for runtime and plugin tests (unit and integration): one
//! instrument, one instance config, input builders and a scripted strategy.
//! Panics on misuse, like any test helper.
#![allow(clippy::missing_panics_doc)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde_json::Value;
use shared_core::fees::FeeSchedule;
use shared_core::market::{
    BookSnapshot, Instrument, InstrumentId, InstrumentStatus, MdEvent, MdPayload, OrderKind, Subscription, Tif, TradePrint,
};
use shared_core::types::{Level, Side};

use super::config::InstanceCfg;
use super::core::{build_account, Input, InputKind, InstanceCore, StepOut};
use super::ctx::{Ctx, NewOrder};
use super::event::Event;
use super::strategy::{Category, Strategy, StrategyMeta};

/// `ms` after 2027-01-15T08:00:00Z.
#[must_use]
pub fn t(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_800_000_000_000 + ms).expect("valid time")
}

/// The instrument of every fixture.
#[must_use]
pub fn btc() -> InstrumentId {
    "binance_usdm:BTCUSDT:perp".parse().expect("valid id")
}

/// Tick 0.1, lot 0.001, minimum notional 5.
#[must_use]
pub fn instrument() -> Instrument {
    Instrument {
        id: btc(),
        base: "BTC".into(),
        quote: "USDT".into(),
        settle: "USDT".into(),
        tick_size: Decimal::new(1, 1),
        lot_size: Decimal::new(1, 3),
        min_notional: Some(Decimal::from(5)),
        contract_size: Decimal::ONE,
        funding_interval_h: Some(8),
        status: InstrumentStatus::Trading,
        listed_at: None,
    }
}

/// The repository's fee files.
#[must_use]
pub fn schedules() -> BTreeMap<String, FeeSchedule> {
    crate::platform::fees::load_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees")).expect("fee files")
}

/// Instance `probe` on [`btc`], default limits, same latency for orders and cancels.
#[must_use]
pub fn cfg(latency_ms: u32) -> InstanceCfg {
    InstanceCfg::from_yaml(&format!(
        "id: probe\nstrategy: probe\ninstruments: [\"{}\"]\nfee_tier: {{ binance_usdm: retail }}\n\
         latency: {{ binance_usdm: {{ order_ms: {latency_ms}, cancel_ms: {latency_ms} }} }}\n",
        btc()
    ))
    .expect("valid config")
}

/// Generation 1 of `strategy` at `t(0)`, not started.
#[must_use]
pub fn core(strategy: Box<dyn Strategy>, latency_ms: u32) -> InstanceCore {
    let cfg = cfg(latency_ms);
    let account = build_account(&cfg, &[instrument()], schedules(), t(0)).expect("account");
    InstanceCore::new(&cfg, account, strategy, 1, t(0)).expect("core")
}

/// Input at `t(ms)`.
#[must_use]
pub fn input(ms: i64, kind: InputKind) -> Input {
    Input { at: t(ms), kind }
}

/// Market event of [`btc`] at `t(ms)`.
#[must_use]
pub fn market(ms: i64, payload: MdPayload) -> Input {
    input(ms, InputKind::Market(MdEvent { instrument: btc(), ts_exchange: t(ms), ts_local: t(ms), payload }))
}

/// One-level book, 50 on each side.
#[must_use]
pub fn book(ms: i64, bid: Decimal, ask: Decimal) -> Input {
    let side = |price| vec![Level::new(price, Decimal::from(50))];
    market(ms, MdPayload::Book(BookSnapshot { bids: side(bid), asks: side(ask), sequence: None }))
}

/// Public print.
#[must_use]
pub fn trade(ms: i64, price: Decimal, qty: Decimal, aggressor: Side) -> Input {
    market(ms, MdPayload::Trade(TradePrint { price, qty, aggressor, trade_id: ms.to_string() }))
}

/// GTC limit order on [`btc`].
#[must_use]
pub fn limit(side: Side, qty: Decimal, price: Decimal) -> NewOrder {
    NewOrder { instrument: btc(), side, qty, kind: OrderKind::Limit { price }, tif: Tif::Gtc, reduce_only: false }
}

/// Feeds one input with a storage that always works; merges every pause into
/// one [`StepOut`] (its `intents` are all orders of the step).
pub fn drive(core: &mut InstanceCore, input: Input) -> StepOut {
    let mut all = core.step(input).expect("not awaiting storage");
    let mut more = !all.intents.is_empty();
    while more {
        let out = core.resume(Ok(())).expect("awaiting storage");
        more = !out.intents.is_empty();
        all.intents.extend(out.intents);
        all.executions.extend(out.executions);
        all.refused.extend(out.refused);
        all.metrics.extend(out.metrics);
        all.log.extend(out.log);
    }
    all
}

type Script = Box<dyn FnMut(Option<&Event>, &mut Ctx<'_>) + Send>;

/// Strategy made of one closure, called with `None` at start, then with every
/// event. Also records the events.
pub struct Scripted {
    script: Script,
    seen: Arc<Mutex<Vec<Event>>>,
}

impl Scripted {
    /// Wraps `script`.
    pub fn new(script: impl FnMut(Option<&Event>, &mut Ctx<'_>) + Send + 'static) -> Self {
        Self { script: Box::new(script), seen: Arc::default() }
    }

    /// Events delivered so far; stays valid after the strategy was moved.
    #[must_use]
    pub fn seen(&self) -> Arc<Mutex<Vec<Event>>> {
        Arc::clone(&self.seen)
    }
}

impl Strategy for Scripted {
    fn meta(&self) -> StrategyMeta {
        StrategyMeta { name: "scripted", category: Category::Diagnostic, version: 1, description: "test", params: Vec::new() }
    }

    fn subscriptions(&self) -> Vec<Subscription> {
        Vec::new()
    }

    fn on_start(&mut self, ctx: &mut Ctx<'_>) {
        (self.script)(None, ctx);
    }

    fn on_event(&mut self, ev: &Event, ctx: &mut Ctx<'_>) {
        self.seen.lock().expect("not poisoned").push(ev.clone());
        (self.script)(Some(ev), ctx);
    }

    fn on_stop(&mut self, _ctx: &mut Ctx<'_>) {}

    fn snapshot(&self) -> Value {
        Value::Null
    }

    fn restore(&mut self, _snapshot: &Value) -> Result<(), String> {
        Ok(())
    }
}
