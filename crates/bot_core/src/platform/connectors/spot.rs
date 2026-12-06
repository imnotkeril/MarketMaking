//! REST polling shared by the spot connectors (Gate, MEXC): book every
//! second (also the BBO source) and recent trades every second, deduplicated
//! by id or, where the venue has no id (MEXC), by `(time, price, qty, side)`
//! at the newest millisecond. A trade page that does not reach back to the
//! previous poll, or a failed poll after a good one, emits a [`StreamGap`].

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::market::{Bbo, BookSnapshot, InstrumentId, MdEvent, MdPayload, Stream, StreamGap, TradePrint};
use shared_core::types::BotError;
use tokio::sync::mpsc;
use tracing::warn;

use super::{event, get_json, TimeSource};

/// Poll period of books and trades.
pub(crate) const SPOT_POLL: Duration = Duration::from_secs(1);
/// Trades asked per poll.
pub(crate) const TRADE_PAGE: usize = 200;

/// One polled print with the venue id when it has one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SpotTrade {
    pub id: Option<i64>,
    pub ts_ms: i64,
    pub print: TradePrint,
}

/// A spot venue reachable by public REST.
pub(crate) trait SpotRest: TimeSource {
    fn http(&self) -> &reqwest::Client;
    fn book_url(&self, symbol: &str, depth: usize) -> String;
    fn trades_url(&self, symbol: &str) -> String;
    /// Book plus the venue's response time (ms) when it sends one.
    fn parse_book(&self, v: &serde_json::Value) -> Result<(BookSnapshot, Option<i64>), String>;
    fn parse_trades(&self, v: &serde_json::Value) -> Result<Vec<SpotTrade>, String>;
}

/// Dedupe cursor for polled trades.
#[derive(Debug, Default)]
pub(crate) struct TradeCursor {
    last_id: Option<i64>,
    last_ms: Option<i64>,
    keys_at_last_ms: HashSet<(Decimal, Decimal, bool)>,
}

impl TradeCursor {
    /// New trades sorted by time, and whether some may have been missed.
    pub fn take_new(&mut self, mut raw: Vec<SpotTrade>, page: usize) -> (Vec<SpotTrade>, bool) {
        let full = raw.len() >= page;
        if !raw.is_empty() && raw.iter().all(|t| t.id.is_some()) {
            raw.sort_by_key(|t| t.id);
            let prev = self.last_id;
            let fresh: Vec<SpotTrade> = raw.into_iter().filter(|t| prev.is_none_or(|p| t.id.unwrap_or(0) > p)).collect();
            let lost = matches!((prev, fresh.first().and_then(|t| t.id)), (Some(p), Some(first)) if first > p + 1);
            if let Some(last) = fresh.last().and_then(|t| t.id) {
                self.last_id = Some(last);
            }
            return (fresh, lost);
        }
        raw.sort_by_key(|t| t.ts_ms);
        let key = |t: &SpotTrade| (t.print.price, t.print.qty, t.print.aggressor == shared_core::types::Side::Buy);
        let oldest = raw.first().map(|t| t.ts_ms);
        let fresh: Vec<SpotTrade> = raw
            .into_iter()
            .filter(|t| match self.last_ms {
                None => true,
                Some(l) => t.ts_ms > l || (t.ts_ms == l && !self.keys_at_last_ms.contains(&key(t))),
            })
            .collect();
        let lost = full && self.last_ms.is_some() && matches!((self.last_ms, oldest), (Some(l), Some(o)) if o > l);
        if let Some(max) = fresh.iter().map(|t| t.ts_ms).max() {
            if self.last_ms != Some(max) {
                self.keys_at_last_ms.clear();
            }
            self.last_ms = Some(max);
            self.keys_at_last_ms.extend(fresh.iter().filter(|t| t.ts_ms == max).map(key));
        }
        (fresh, lost)
    }
}

fn gap(id: &InstrumentId, stream: Stream, reason: &str, src: &dyn TimeSource) -> MdEvent {
    let local = Utc::now();
    MdEvent {
        instrument: id.clone(),
        ts_exchange: src.clock().exchange_time(local),
        ts_local: local,
        payload: MdPayload::Gap(StreamGap { stream, reason: reason.to_string() }),
    }
}

/// Polls one instrument until the channel closes.
pub(crate) async fn poll_instrument<T: SpotRest>(
    src: Arc<T>,
    id: InstrumentId,
    streams: HashSet<Stream>,
    depth: usize,
    tx: mpsc::Sender<MdEvent>,
) {
    let want_book = streams.contains(&Stream::Book) || streams.contains(&Stream::Bbo);
    let want_trades = streams.contains(&Stream::Trades);
    let mut tick = tokio::time::interval(SPOT_POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut cursor = TradeCursor::default();
    let (mut book_ok, mut trades_ok) = (true, true);
    loop {
        tokio::select! {
            () = tx.closed() => return,
            _ = tick.tick() => {}
        }
        let mut out: Vec<MdEvent> = Vec::new();
        if want_book {
            match fetch(src.as_ref(), &src.book_url(&id.symbol, depth)).await.and_then(|v| {
                src.parse_book(&v).map_err(|e| super::venue_err(src.venue_id(), e))
            }) {
                Ok((book, ts)) => {
                    book_ok = true;
                    let local = Utc::now();
                    if streams.contains(&Stream::Bbo) {
                        if let (Some(b), Some(a)) = (book.bids.first(), book.asks.first()) {
                            let bbo = Bbo { bid: b.price, bid_size: b.size, ask: a.price, ask_size: a.size };
                            out.push(event(&id, ts, local, src.clock(), MdPayload::Bbo(bbo)));
                        }
                    }
                    if streams.contains(&Stream::Book) {
                        out.push(event(&id, ts, local, src.clock(), MdPayload::Book(book)));
                    }
                }
                Err(e) => {
                    if book_ok {
                        warn!(instrument = %id, error = %e, "spot book poll failed");
                        for s in [Stream::Book, Stream::Bbo].into_iter().filter(|s| streams.contains(s)) {
                            out.push(gap(&id, s, &format!("poll failed: {e}"), src.as_ref()));
                        }
                    }
                    book_ok = false;
                }
            }
        }
        if want_trades {
            match fetch(src.as_ref(), &src.trades_url(&id.symbol)).await.and_then(|v| {
                src.parse_trades(&v).map_err(|e| super::venue_err(src.venue_id(), e))
            }) {
                Ok(raw) => {
                    let recovered = !trades_ok;
                    trades_ok = true;
                    let (fresh, lost) = cursor.take_new(raw, TRADE_PAGE);
                    if lost || recovered {
                        let why = if lost { "trade page overflow" } else { "poll recovered" };
                        out.push(gap(&id, Stream::Trades, why, src.as_ref()));
                    }
                    let local = Utc::now();
                    out.extend(fresh.into_iter().map(|t| event(&id, Some(t.ts_ms), local, src.clock(), MdPayload::Trade(t.print))));
                }
                Err(e) => {
                    if trades_ok {
                        warn!(instrument = %id, error = %e, "spot trades poll failed");
                    }
                    trades_ok = false;
                }
            }
        }
        for ev in out {
            if tx.send(ev).await.is_err() {
                return;
            }
        }
    }
}

async fn fetch<T: SpotRest>(src: &T, url: &str) -> Result<serde_json::Value, BotError> {
    get_json(src.http(), src.venue_id(), url).await
}

/// `10^-n` as a decimal step (`precision` fields).
pub(crate) fn step_from_precision(n: u32) -> Decimal {
    Decimal::new(1, n.min(28))
}

/// Milliseconds from a possibly fractional string (`"1796598249476.296000"`).
pub(crate) fn ms_from_str(s: &str) -> Option<i64> {
    use rust_decimal::prelude::ToPrimitive;
    super::parse_dec(s)?.floor().to_i64()
}

/// Seconds since epoch -> time.
pub(crate) fn from_secs(s: i64) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(s, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::Side;

    fn t(id: Option<i64>, ts: i64, px: Decimal, side: Side) -> SpotTrade {
        SpotTrade { id, ts_ms: ts, print: TradePrint { price: px, qty: dec!(1), aggressor: side, trade_id: String::new() } }
    }

    #[test]
    fn should_dedupe_by_id_and_flag_id_gaps() {
        let mut c = TradeCursor::default();
        let (a, lost) = c.take_new(vec![t(Some(2), 1, dec!(1), Side::Buy), t(Some(1), 1, dec!(1), Side::Buy)], 10);
        assert_eq!((a.len(), lost), (2, false));
        let (b, lost) = c.take_new(vec![t(Some(2), 1, dec!(1), Side::Buy), t(Some(3), 2, dec!(1), Side::Buy)], 10);
        assert_eq!((b.len(), lost), (1, false));
        let (_, lost) = c.take_new(vec![t(Some(9), 3, dec!(1), Side::Buy)], 10);
        assert!(lost);
    }

    #[test]
    fn should_dedupe_idless_trades_at_the_last_millisecond() {
        let mut c = TradeCursor::default();
        assert_eq!(c.take_new(vec![t(None, 5, dec!(1), Side::Buy), t(None, 6, dec!(2), Side::Sell)], 10).0.len(), 2);
        let (b, lost) = c.take_new(vec![t(None, 6, dec!(2), Side::Sell), t(None, 6, dec!(3), Side::Sell), t(None, 7, dec!(1), Side::Buy)], 10);
        assert_eq!((b.len(), lost), (2, false));
        // A full page entirely newer than the last poll may have skipped trades.
        let (_, lost) = c.take_new(vec![t(None, 9, dec!(1), Side::Buy), t(None, 10, dec!(1), Side::Buy)], 2);
        assert!(lost);
    }

    #[test]
    fn should_convert_precisions_and_fractional_ms() {
        assert_eq!(step_from_precision(1), dec!(0.1));
        assert_eq!(step_from_precision(0), dec!(1));
        assert_eq!(ms_from_str("1796598249476.296000"), Some(1_796_598_249_476));
        assert_eq!(ms_from_str("1796598249476"), Some(1_796_598_249_476));
    }
}
