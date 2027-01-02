//! REST-01: everything the process asks of one venue pays from one budget.
//! Snapshots, catalog, candles and a history walk against one mock venue; the
//! request weight is what the mock counted, not what the code thinks it paid.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use shared_core::market::VenueId;

use crate::platform::catalog::fetch_tickers;
use crate::platform::connectors::binance_depth::{snapshot, Host};
use crate::platform::terminal::backfill::Backfill;
use crate::platform::terminal::klines;
use crate::platform::terminal::mock_venue::MockVenue;
use crate::platform::terminal::rest_budget::{RestBudget, VenueBudget};

/// Weight a minute the process may use on USD-M: three quarters of the 2400 of the IP.
const CAP: u32 = 1800;

struct Rig {
    v: MockVenue,
    http: reqwest::Client,
    venue: VenueId,
    host: Host,
    budget: Arc<VenueBudget>,
    history: Arc<RestBudget>,
    walk: Backfill,
}

impl Rig {
    async fn new() -> Self {
        let v = MockVenue::start(1_000_000, 10).await;
        let budget = VenueBudget::isolated();
        let history = Arc::new(RestBudget::of(budget.clone(), 600));
        Self {
            http: reqwest::Client::new(),
            venue: VenueId::new("binance_usdm").expect("venue"),
            host: Host { ws: String::new(), rest: v.base.clone(), budget: budget.clone() },
            walk: Backfill::at(&v.base, history.clone()).expect("client"),
            budget,
            history,
            v,
        }
    }

    async fn snapshot(&self) -> bool {
        snapshot(&self.host, &self.http, "BTCUSDT").await.is_ok()
    }

    async fn catalog(&self) -> bool {
        fetch_tickers(&self.http, &self.venue, (&self.v.base, &self.budget)).await.is_ok()
    }

    async fn candles(&self) -> bool {
        klines::fetch(&self.http, &self.v.base, &self.history, "BTCUSDT", "1m", 500).await.is_ok()
    }

    async fn history(&self, symbol: &str) -> bool {
        self.walk.prints(symbol, 0, self.v.now(), false).await.is_ok()
    }

    fn asked(&self, name: &str) -> usize {
        self.v.log().iter().filter(|x| *x == name).count()
    }
}

fn count(ok: &[bool]) -> usize {
    ok.iter().filter(|x| **x).count()
}

#[tokio::test]
async fn should_keep_snapshots_catalog_and_a_walk_inside_one_budget() {
    let r = Rig::new().await;
    // more than the whole cap from each of the live and the periodic side
    let (_, catalog, _) = tokio::join!(
        r.history("AUSDT"),
        join_all((0..45).map(|_| r.catalog())),
        r.candles(),
    );
    assert!(count(&catalog) >= 1);
    assert!(r.v.weight() <= CAP * 2 / 3, "a third stays for live data: {}", r.v.weight());

    let live = join_all((0..120).map(|_| r.snapshot())).await;
    assert!(r.v.weight() <= CAP, "{} of {CAP}", r.v.weight());
    assert!(count(&live) >= 30, "live data has its third: {}", count(&live));
    assert!(r.asked("aggTrades") * 20 <= 600, "history keeps to its own share");

    let n = r.v.requests();
    assert!(!r.snapshot().await && !r.catalog().await && !r.candles().await && !r.history("BUSDT").await);
    assert_eq!(r.v.requests(), n, "a spent budget sends nothing");
}

#[tokio::test]
async fn should_pay_exactly_what_the_venue_counts() {
    let r = Rig::new().await;
    assert!(r.snapshot().await && r.catalog().await && r.candles().await);
    assert!(r.walk.prints("AUSDT", r.v.now() - 15_000, r.v.now(), false).await.expect("history").complete);
    assert_eq!((r.budget.spent(), r.v.weight()), (20 + 45 + 5 + 2 * 20, 110));
}

#[tokio::test]
async fn should_let_a_live_snapshot_pass_before_history() {
    let r = Rig::new().await;
    r.v.slow_depth(300);
    let late = |ms| tokio::time::sleep(Duration::from_millis(ms));
    let (a, b, walk, candles) = tokio::join!(
        r.snapshot(),
        async {
            late(150).await;
            r.snapshot().await
        },
        async {
            late(50).await;
            r.history("AUSDT").await
        },
        async {
            late(50).await;
            r.candles().await
        },
    );
    assert!(a && b && walk && candles, "history waits, it is not refused");
    assert_eq!(r.v.log()[..4], ["depth", "depth", "depth done", "depth done"]);
}

#[tokio::test]
async fn should_stop_every_caller_until_retry_after() {
    for status in [429, 418] {
        for first in ["snapshot", "catalog", "candles", "history"] {
            let r = Rig::new().await;
            r.v.refuse_after(0, status, Some("1"));
            let ok = match first {
                "snapshot" => r.snapshot().await,
                "catalog" => r.catalog().await,
                "candles" => r.candles().await,
                _ => r.history("AUSDT").await,
            };
            assert!(!ok);
            r.v.recover();
            assert!(!r.snapshot().await && !r.catalog().await && !r.candles().await && !r.history("AUSDT").await);
            assert_eq!(r.v.requests(), 1, "{status} met by the {first}: silence");
            tokio::time::sleep(Duration::from_millis(1_050)).await;
            assert!(r.snapshot().await && r.catalog().await && r.candles().await && r.history("AUSDT").await, "{status}, {first}");
        }
    }
}
