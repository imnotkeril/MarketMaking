# MM Bot — Market Making System
## Technical Specification v2.0 | Stack: Rust + Next.js

---

## Table of Contents

1. [Project Overview](#1-project-overview)
2. [Architecture](#2-architecture)
3. [Tech Stack](#3-tech-stack)
4. [Rust Crates Structure](#4-rust-crates-structure)
5. [Core Modules](#5-core-modules)
6. [Data Models](#6-data-models)
7. [Exchange Integration](#7-exchange-integration)
8. [Risk Management](#8-risk-management)
9. [Dashboard — All Pages & Panels](#9-dashboard--all-pages--panels)
10. [WebSocket Protocol](#10-websocket-protocol)
11. [Frontend Architecture](#11-frontend-architecture)
12. [Design System](#12-design-system)
13. [Code Standards — Rust](#13-code-standards--rust)
14. [Testing Strategy](#14-testing-strategy)
15. [Security](#15-security)
16. [Deployment](#16-deployment)
17. [Non-Functional Requirements](#17-non-functional-requirements)

---

## 1. Project Overview

### 1.1 Summary

Production-grade automated market-making system for ETH/USDC across Binance,
Coinbase Advanced, and Kraken. Written in Rust for deterministic low-latency
execution. ML regime classification via Python (PyO3 bridge). Dashboard in Next.js.

### 1.2 Business Goals

| Goal | Target |
|------|--------|
| Spread capture | Primary P&L source |
| Position neutrality | ≤ ±2.0 ETH at all times |
| Adverse selection loss | < 10% of gross spread capture |
| Quote refresh latency p99 | ≤ 500ms |
| Order placement latency p99 | ≤ 50ms |
| GC pauses | Zero (Rust, no GC) |
| Uptime | ≥ 99.5% |

### 1.3 Why Rust

- **No GC pauses** — Python GC can spike 10-50ms at worst time (during quote cycle)
- **Deterministic latency** — p99 stays flat under load
- **True parallelism** — Tokio async + Rayon for CPU-bound tasks
- **Memory safety** — no data races in concurrent order management
- **Shared core with AlphaLab** — same types, same venue clients, one codebase

### 1.4 Where Python Is Used (PyO3 bridge only)

| Component | Why Python |
|-----------|-----------|
| Regime classifier (GMM) | scikit-learn, no reason to rewrite |
| Phase space clustering | numpy/scipy ecosystem |

Everything else: pure Rust.

---

## 2. Architecture

### 2.1 System Diagram

```
┌─────────────────────────────────────────────────────────────┐
│                    NEXT.JS DASHBOARD                         │
│  Live Trading | Analytics | Microstructure | Replay |        │
│  Health | Audit | Config                                     │
└───────────────────────┬─────────────────────────────────────┘
                        │ WebSocket (msgpack) + REST (JSON)
┌───────────────────────▼─────────────────────────────────────┐
│                 RUST API SERVER (Axum)                       │
│  WebSocket handler | REST endpoints | JWT auth               │
│  Pub/Sub fan-out to dashboard clients                        │
└───────────────────────┬─────────────────────────────────────┘
                        │ Internal channels (tokio::mpsc)
┌───────────────────────▼─────────────────────────────────────┐
│                   RUST BOT CORE (Tokio)                      │
│                                                              │
│  ┌─────────────┐  ┌──────────────┐  ┌───────────────────┐  │
│  │ Market Data │  │Signal Engine │  │ Regime Classifier │  │
│  │ Manager     │  │              │  │ (PyO3 → Python)   │  │
│  │ Binance WS  │  │ CumDelta     │  │ GMM clustering    │  │
│  │ Coinbase WS │→ │ OFI          │→ │ RANGING/TRENDING/ │  │
│  │ Kraken WS   │  │ Momentum     │  │ CHAOTIC + conf    │  │
│  │ L2 Agg      │  │ VolAccel     │  └─────────┬─────────┘  │
│  └─────────────┘  │ LargePrint   │            │            │
│                   └──────────────┘            │            │
│                                               ▼            │
│  ┌────────────────────────────────────────────────────┐    │
│  │              QUOTING ENGINE                         │    │
│  │  SpreadCalc → InventorySkew → Sizer → Publisher    │    │
│  └───────────────────────┬────────────────────────────┘    │
│                          │                                  │
│  ┌───────────────────────▼────────────────────────────┐    │
│  │              RISK MANAGER (pre-trade gate)          │    │
│  │  PositionTracker | LimitChecker | KillSwitch        │    │
│  └───────────────────────┬────────────────────────────┘    │
│                          │                                  │
│  ┌───────────────────────▼────────────────────────────┐    │
│  │              ORDER ROUTER                           │    │
│  │  Binance | Coinbase | Kraken                        │    │
│  │  Latency-aware routing | Cancel/Replace             │    │
│  └───────────────────────┬────────────────────────────┘    │
│                          │                                  │
│  ┌───────────────────────▼────────────────────────────┐    │
│  │              PERSISTENCE                            │    │
│  │  TimescaleDB (asyncpg) | Redis pub/sub              │    │
│  └────────────────────────────────────────────────────┘    │
└─────────────────────────────────────────────────────────────┘
```

### 2.2 Concurrency Model

```
Tokio runtime (multi-thread)
├── Task: MarketDataManager
│   ├── BinanceFeed (WebSocket)
│   ├── CoinbaseFeed (WebSocket)
│   └── KrakenFeed (WebSocket)
├── Task: SignalEngine (per tick)
├── Task: RegimeClassifier (1s interval, PyO3 call)
├── Task: QuotingEngine (500ms interval)
├── Task: RiskManager (every cycle, pre-trade)
├── Task: OrderReconciler (5s interval)
├── Task: PersistenceWriter (buffered 100ms)
└── Task: ApiServer (Axum, separate thread pool)

Communication: tokio::broadcast + tokio::mpsc channels
No shared mutable state. No Mutex in hot path.
```

---

## 3. Tech Stack

### 3.1 Backend (Rust)

| Crate | Purpose |
|-------|---------|
| `tokio` | Async runtime |
| `axum` | HTTP + WebSocket server |
| `tokio-tungstenite` | WebSocket client (exchange feeds) |
| `reqwest` | REST calls to exchanges |
| `serde` + `serde_json` | Serialization |
| `rmp-serde` | MessagePack (dashboard WS) |
| `sqlx` | Async PostgreSQL (TimescaleDB) |
| `redis` (async) | Redis pub/sub |
| `pyo3` | Python bridge (regime classifier) |
| `ndarray` | Numerical arrays |
| `polars` | DataFrame operations |
| `rust_decimal` | Precise financial arithmetic |
| `tracing` + `tracing-subscriber` | Structured logging |
| `prometheus-client` | Metrics exposition |
| `config` | Configuration management |
| `jsonwebtoken` | JWT for dashboard auth |
| `rayon` | Data parallelism (batch ops) |
| `thiserror` | Error types |
| `anyhow` | Error propagation |

### 3.2 Python (PyO3 bridge only)

| Package | Purpose |
|---------|---------|
| `scikit-learn` | GMM regime classifier |
| `numpy` | Feature vectors |
| `scipy` | Statistical functions |

### 3.3 Frontend

| Package | Purpose |
|---------|---------|
| Next.js 14 (App Router) | Framework |
| TypeScript 5 | Type safety |
| Tailwind CSS | Styling |
| Zustand | State management |
| TradingView Lightweight Charts | Price/delta charts |
| D3.js | Heatmaps, custom viz |
| Recharts | Histograms, bar charts |
| React Three Fiber | 3D Phase Space |
| `msgpack-lite` | WS deserialization |
| `react-grid-layout` | Draggable panels |
| SWR | REST data fetching |

### 3.4 Infrastructure

| Component | Technology |
|-----------|-----------|
| Time-series DB | TimescaleDB (PostgreSQL 16) |
| Cache / Pub-Sub | Redis 7 |
| Migrations | sqlx migrate |
| Containerization | Docker + docker-compose |
| Monitoring | Prometheus + Grafana |
| Alerting | Alertmanager → Telegram |
| CI/CD | GitHub Actions |
| Secrets | HashiCorp Vault / .env (dev) |

---

## 4. Rust Crates Structure

```
mm_bot/
├── Cargo.toml                    # workspace
├── crates/
│   ├── shared_core/              # shared with AlphaLab
│   │   ├── src/
│   │   │   ├── types/
│   │   │   │   ├── order.rs
│   │   │   │   ├── fill.rs
│   │   │   │   ├── trade.rs
│   │   │   │   ├── orderbook.rs
│   │   │   │   └── venue.rs
│   │   │   ├── math/
│   │   │   │   ├── rolling.rs    # rolling stats
│   │   │   │   ├── decimal.rs    # Decimal helpers
│   │   │   │   └── stats.rs
│   │   │   └── venues/
│   │   │       ├── binance.rs
│   │   │       ├── coinbase.rs
│   │   │       └── kraken.rs
│   │
│   ├── bot_core/
│   │   ├── src/
│   │   │   ├── main.rs
│   │   │   ├── config.rs
│   │   │   ├── market_data/
│   │   │   │   ├── mod.rs
│   │   │   │   ├── aggregator.rs
│   │   │   │   ├── orderbook_store.rs
│   │   │   │   └── tape_store.rs
│   │   │   ├── signals/
│   │   │   │   ├── mod.rs
│   │   │   │   ├── cumulative_delta.rs
│   │   │   │   ├── order_flow_imbalance.rs
│   │   │   │   ├── trade_momentum.rs
│   │   │   │   ├── vol_acceleration.rs
│   │   │   │   └── large_print.rs
│   │   │   ├── regime/
│   │   │   │   ├── mod.rs
│   │   │   │   ├── classifier.rs  # PyO3 bridge
│   │   │   │   ├── features.rs
│   │   │   │   └── rules.rs       # fallback
│   │   │   ├── quoting/
│   │   │   │   ├── mod.rs
│   │   │   │   ├── engine.rs
│   │   │   │   ├── spread.rs
│   │   │   │   ├── skew.rs
│   │   │   │   └── sizer.rs
│   │   │   ├── risk/
│   │   │   │   ├── mod.rs
│   │   │   │   ├── manager.rs
│   │   │   │   ├── position.rs
│   │   │   │   ├── pnl.rs
│   │   │   │   ├── limits.rs
│   │   │   │   └── kill_switch.rs
│   │   │   ├── routing/
│   │   │   │   ├── mod.rs
│   │   │   │   ├── router.rs
│   │   │   │   └── reconciler.rs
│   │   │   └── persistence/
│   │   │       ├── mod.rs
│   │   │       ├── db.rs
│   │   │       ├── redis.rs
│   │   │       └── repositories/
│   │   │           ├── fills.rs
│   │   │           ├── quotes.rs
│   │   │           └── signals.rs
│   │
│   └── dashboard_api/
│       ├── src/
│       │   ├── main.rs
│       │   ├── ws_handler.rs
│       │   ├── rest_handlers.rs
│       │   ├── auth.rs
│       │   └── serializers.rs
│
├── python/                        # PyO3 Python side
│   ├── regime_classifier.py
│   └── requirements.txt
│
├── dashboard/                     # Next.js
│   ├── app/
│   │   ├── layout.tsx
│   │   ├── page.tsx               # Live Trading
│   │   ├── analytics/page.tsx
│   │   ├── microstructure/page.tsx
│   │   ├── pnl/page.tsx
│   │   ├── replay/page.tsx
│   │   ├── health/page.tsx
│   │   ├── audit/page.tsx
│   │   └── config/page.tsx
│   ├── components/
│   │   ├── panels/
│   │   ├── charts/
│   │   └── ui/
│   ├── stores/
│   ├── hooks/
│   └── types/
│
├── migrations/                    # sqlx migrations
├── docker-compose.yml
└── .env.example
```

---

## 5. Core Modules

### 5.1 Market Data Manager

- Maintains WebSocket connections to all 3 venues simultaneously
- Aggregates L2 orderbook across venues (price-level merge)
- Maintains rolling trade tape (configurable window)
- Detects stale data (>500ms without update → alert + pause quotes)
- Reconnection: exponential backoff 1s→2s→4s→max 60s
- On reconnect: re-sync orderbook from REST snapshot

### 5.2 Signal Engine

Runs every tick (on each orderbook update):

**Cumulative Delta**
```
cum_delta(t) = Σ(buy_volume - sell_volume) over window W
```

**Order Flow Imbalance**
```
OFI = (bid_volume_top_N - ask_volume_top_N) / total_volume_top_N
∈ [-1.0, +1.0]
```

**Trade Momentum**
```
momentum = (aggressive_buys - aggressive_sells) / total_trades
∈ [-1.0, +1.0], rolling window
```

**Vol Acceleration**
```
vol_accel = d(realized_vol) / dt
realized_vol = annualized std of log returns (rolling 1h)
```

**Large Print Detector**
```
large_print = trade.size > LARGE_PRINT_THRESHOLD (default 10 ETH)
tail_detected = count(large_prints in last 60s) > TAIL_THRESHOLD
```

### 5.3 Regime Classifier (PyO3)

```rust
// Rust side
pub struct RegimeClassifier {
    py_module: PyObject,  // Python GMM model
}

impl RegimeClassifier {
    pub fn classify(&self, features: &SignalFeatures) -> RegimeState {
        Python::with_gil(|py| {
            // Call Python GMM.predict_proba()
            // Returns (Regime, confidence f64)
        })
    }
}
```

Features vector: [spread_bps, ofi, momentum, vol_accel, cum_delta_normalized]

Regimes: RANGING / TRENDING / CHAOTIC
Each regime has multipliers: spread_mult, size_mult, quote_mode

Rule-based fallback (if Python unavailable):
- vol > 80% annualized → CHAOTIC
- |momentum| > 0.7 → TRENDING
- else → RANGING

### 5.4 Quoting Engine

Runs every 500ms:

```
base_spread = config.base_spread_bps × regime.spread_mult

inventory_skew = position.net_eth / config.max_position_eth
                 × config.max_skew_bps
(positive skew = shift ask down to attract buyers = reduce long)

bid = mid - (base_spread/2) - inventory_skew
ask = mid + (base_spread/2) - inventory_skew

size = config.quote_size_eth × regime.size_mult
```

On stale data (>500ms): cancel all, pause until data resumes.

### 5.5 Order Router

- Places limit post-only orders (maker rebates)
- Routing priority by latency: Binance → Coinbase → Kraken
- Tracks all open orders per venue
- Detects orphaned orders (reconciler every 5s)
- On venue latency spike (>200ms p50 rolling): pause that venue

### 5.6 P&L Accounting

```
Realized PnL = Σ closed trades (FIFO matching)
Unrealized PnL = net_position × (mid_price - avg_entry_price)
Fees = Σ all fill fees

Spread Capture = Σ (fill_price - mid_at_fill_time) × side_sign
Inventory Risk = Unrealized PnL component from position drift
Adverse Selection = Realized PnL - Spread Capture - Fees
```

---

## 6. Data Models

### 6.1 Core Types (Rust)

```rust
use rust_decimal::Decimal;
use chrono::{DateTime, Utc};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Side { Buy, Sell }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Venue { Binance, Coinbase, Kraken }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Regime { Ranging, Trending, Chaotic }

#[derive(Debug, Clone)]
pub struct Trade {
    pub trade_id:    String,
    pub venue:       Venue,
    pub side:        Side,          // aggressor side
    pub size:        Decimal,
    pub price:       Decimal,
    pub timestamp:   DateTime<Utc>,
    pub is_our_fill: bool,
}

#[derive(Debug, Clone)]
pub struct Level {
    pub price: Decimal,
    pub size:  Decimal,
}

#[derive(Debug, Clone)]
pub struct Orderbook {
    pub venue:     Venue,
    pub bids:      Vec<Level>,
    pub asks:      Vec<Level>,
    pub timestamp: DateTime<Utc>,
    pub sequence:  u64,
}

#[derive(Debug, Clone)]
pub struct Fill {
    pub fill_id:   String,
    pub venue:     Venue,
    pub side:      Side,
    pub size:      Decimal,
    pub price:     Decimal,
    pub fee:       Decimal,
    pub pnl:       Option<Decimal>,
    pub order_id:  String,
    pub timestamp: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct Quote {
    pub bid:       Decimal,
    pub ask:       Decimal,
    pub bid_size:  Decimal,
    pub ask_size:  Decimal,
    pub skew_bps:  f64,
    pub timestamp: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct RegimeState {
    pub regime:      Regime,
    pub confidence:  f64,         // [0.0, 1.0]
    pub spread_mult: f64,
    pub size_mult:   f64,
    pub timestamp:   DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct PositionState {
    pub net_eth:          Decimal,
    pub net_usd:          Decimal,
    pub avg_entry:        Decimal,
    pub max_allowed_eth:  Decimal,
    pub utilization_pct:  f64,
}

#[derive(Debug, Clone)]
pub struct PnLState {
    pub realized:          Decimal,
    pub unrealized_mid:    Decimal,
    pub fees_paid:         Decimal,
    pub net:               Decimal,
    pub spread_capture:    Decimal,
    pub inventory_risk:    Decimal,
    pub adverse_selection: Decimal,
    pub timestamp:         DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct SignalState {
    pub cum_delta:  f64,
    pub ofi:        f64,   // [-1, +1]
    pub momentum:   f64,   // [-1, +1]
    pub vol_accel:  f64,
    pub spread_bps: f64,
    pub timestamp:  DateTime<Utc>,
}
```

### 6.2 Error Types

```rust
#[derive(Debug, thiserror::Error)]
pub enum BotError {
    #[error("Venue error [{venue:?}]: {message}")]
    VenueError { venue: Venue, message: String },

    #[error("Risk limit breached: {limit} = {value} (max {max})")]
    RiskLimitBreached { limit: String, value: f64, max: f64 },

    #[error("Stale market data: last update {age_ms}ms ago")]
    StaleData { age_ms: u64 },

    #[error("Kill switch activated")]
    KillSwitchActivated,

    #[error("Reconciliation mismatch: {details}")]
    ReconciliationError { details: String },

    #[error("Database error: {0}")]
    DatabaseError(#[from] sqlx::Error),

    #[error("Config error: {0}")]
    ConfigError(String),
}
```

### 6.3 Database Schema (TimescaleDB)

```sql
-- fills (hypertable)
CREATE TABLE fills (
    fill_id    TEXT        NOT NULL,
    venue      TEXT        NOT NULL,
    side       TEXT        NOT NULL,
    size       NUMERIC     NOT NULL,
    price      NUMERIC     NOT NULL,
    fee        NUMERIC     NOT NULL,
    pnl        NUMERIC,
    order_id   TEXT        NOT NULL,
    ts         TIMESTAMPTZ NOT NULL
);
SELECT create_hypertable('fills', 'ts');
CREATE INDEX ON fills (ts DESC, venue);

-- quotes_sent (hypertable)
CREATE TABLE quotes_sent (
    bid        NUMERIC     NOT NULL,
    ask        NUMERIC     NOT NULL,
    bid_size   NUMERIC     NOT NULL,
    ask_size   NUMERIC     NOT NULL,
    skew_bps   NUMERIC     NOT NULL,
    regime     TEXT        NOT NULL,
    ts         TIMESTAMPTZ NOT NULL
);
SELECT create_hypertable('quotes_sent', 'ts');

-- signals (hypertable)
CREATE TABLE signals (
    cum_delta  NUMERIC,
    ofi        NUMERIC,
    momentum   NUMERIC,
    vol_accel  NUMERIC,
    spread_bps NUMERIC,
    regime     TEXT,
    confidence NUMERIC,
    ts         TIMESTAMPTZ NOT NULL
);
SELECT create_hypertable('signals', 'ts');

-- daily_pnl
CREATE TABLE daily_pnl (
    date       DATE    PRIMARY KEY,
    realized   NUMERIC,
    fees       NUMERIC,
    net        NUMERIC,
    fills      INT,
    win_rate   NUMERIC,
    sharpe     NUMERIC
);
```

---

## 7. Exchange Integration

### 7.1 Venue Client Trait

```rust
#[async_trait]
pub trait VenueClient: Send + Sync {
    async fn place_limit_order(
        &self,
        side: Side,
        size: Decimal,
        price: Decimal,
        post_only: bool,
    ) -> Result<String, BotError>;  // returns order_id

    async fn cancel_order(&self, order_id: &str) -> Result<(), BotError>;
    async fn cancel_all(&self) -> Result<usize, BotError>;
    async fn get_open_orders(&self) -> Result<Vec<OpenOrder>, BotError>;

    fn subscribe_orderbook(&self) -> broadcast::Receiver<Orderbook>;
    fn subscribe_trades(&self) -> broadcast::Receiver<Trade>;
    fn subscribe_fills(&self) -> broadcast::Receiver<Fill>;

    fn name(&self) -> Venue;
    fn latency_p50_ms(&self) -> f64;
}
```

### 7.2 Rate Limits

| Venue | Orders/s | Cancels/s | WS streams |
|-------|---------|-----------|-----------|
| Binance | 10 | 10 | 1024 |
| Coinbase | 30 | 30 | unlimited |
| Kraken | 1/s (60/min) | 1/s | unlimited |

Rate limit counters tracked per venue with token bucket algorithm.
Proactive backoff before hitting limits.

### 7.3 Reconnection Policy

```
attempt 1: wait 1s
attempt 2: wait 2s
attempt 3: wait 4s
attempt 4: wait 8s
attempt 5: wait 16s
attempt N: wait min(2^N, 60)s
After 5 attempts: alert + mark venue degraded
After 10 attempts: mark venue down + route around it
On reconnect: REST snapshot sync before resuming WS
```

---

## 8. Risk Management

### 8.1 Pre-Trade Checks (every order, blocking)

```
1. Position check:    |net_eth + order_size| ≤ max_position_eth
2. Daily loss check:  daily_loss_pct ≤ daily_loss_limit
3. Drawdown check:    current_drawdown ≤ max_drawdown
4. Kill switch:       kill_switch == false
5. Stale data:        last_data_update < stale_threshold
6. Venue health:      venue.status == healthy
```

All checks run in < 1μs (no I/O, pure memory reads).

### 8.2 Inventory Skew Logic

```
skew_bps = (net_eth / max_eth) × max_skew_bps

bid = mid - half_spread - skew      (same formula as §5.4)
ask = mid + half_spread - skew

If net_eth < 0 (short): skew < 0 → BOTH quotes move UP
  bid moves UP   → more competitive bid → sellers hit us more → we buy → reduces short
  ask moves UP   → less attractive ask → we sell less
If net_eth > 0 (long): skew > 0 → both quotes move DOWN (mirror image)

Example: net = -0.847 ETH, max = 2.0 ETH, max_skew = 25 bps, half_spread = 8.5 bps
skew = (-0.847 / 2.0) × 25 = -10.6 bps
bid = mid - 8.5 + 10.6 = mid + 2.1 bps  (clamped to never cross the best ask)
ask = mid + 8.5 + 10.6 = mid + 19.1 bps

(Corrected 2026-11-22, user-approved in H-U1: the original text moved the ask DOWN
when short, which contradicts §5.4 and made the bot sell further into its short.)
```

### 8.3 Kill Switch

Triggers:
- Manual (dashboard button, requires PIN)
- Daily loss limit breach
- Max drawdown breach
- Unrecoverable venue error on all venues
- `SIGTERM` / `SIGINT`

Action (atomic, runs before anything else):
1. Set `kill_switch = true` (atomic bool, all tasks see immediately)
2. Cancel all open orders on all venues (parallel)
3. Log final position + P&L
4. Flush DB write buffer
5. Alert (Telegram)
6. Graceful shutdown

---

## 9. Dashboard — All Pages & Panels

### 9.1 Global Top Bar (all pages)

```
● RUNNING | ETH-USDC | Regime: RANGING (64%) | Uptime: 4h 23m |
Fills: 847 | Net PnL: +$110.52 | Position: -0.847 ETH (42%) |
Hedge Δ: -0.21                          [PAUSE]  [KILL]
```

- Status dot: green=RUNNING, yellow=PAUSED, red=KILLED
- PAUSE/KILL require PIN confirmation modal
- PnL: green if >0, red if <0
- Position bar: green<50%, yellow 50-80%, red >80% utilization

### 9.2 Navigation

```
[📊 Live]  [📈 Analytics]  [🔬 Microstructure]  [🧮 P&L]
[🔁 Replay]  [🏥 Health]  [📋 Audit]  [⚙️ Config]
```

---

### PAGE 1: Live Trading

**Layout:** 3-column grid, 3 rows. Panels draggable/resizable.

#### Panel 1.1 — Print Chart (top-left, spans 2 cols)

Bubble chart overlaid on price chart.

Data:
- X: time (sliding window: 1m/3m/5m/10m switcher)
- Y: trade price
- Bubble size: trade size ETH (log scale)
- Green bubble: buy aggressor (hit ask)
- Red bubble: sell aggressor (hit bid)
- Blue triangle up: our buy fill
- Pink triangle down: our sell fill
- Red dashed line: our ask quote history (30s)
- Green dashed line: our bid quote history (30s)
- Grey band: vol band ±1σ
- Right axis: current BOT BID / BOT ASK prices

Interactivity:
- Hover bubble: tooltip (time, side, size, price, venue, flags)
- Click our fill: highlight in Tape panel
- Scroll zoom on time axis
- Large Print threshold switcher: 10/25/50/100 ETH

Alerts:
- Red badge `!! LARGE PRINT TAIL` (blinks) when tail cluster detected
- Yellow badge `STALE DATA` if no update >500ms

#### Panel 1.2 — Cumulative Delta (bottom-left)

- Green area: delta > 0 (buyers dominant)
- Red area: delta < 0 (sellers dominant)
- Current value: large text, top-right, colored
- Vertical lines: our fills (blue=buy, pink=sell)
- Synced window with Print Chart
- Zero baseline

#### Panel 1.3 — Trade Size Histogram (top-right)

- X: trade size ETH (log: 0.01→1000)
- Y: trade count
- Purple bars
- Dashed vertical line: our typical order size (0.65 ETH)
- Right block: >10ETH X%, >50ETH X%, >100ETH X%
- `LARGE PRINT TAIL DETECTED` badge
- Switcher: ALL / BUY / SELL

#### Panel 1.4 — Orderbook Heatmap (bottom-left)

- X: time (90s sliding window)
- Y: price levels (aggregated all venues)
- Cell color: volume intensity (dark purple → bright yellow)
- Gradient legend: MIN/LOW/MED/HIGH/MAX
- Blue rectangles: our orders overlay
- Labels: `[ ASK (BOT) ]` `[ BID (BOT) ]`
- Dashed lines: our current bid/ask

#### Panel 1.5 — Tape (right column, full height)

Columns: TIME | SIDE | SIZE | PRICE | EXCH | AGGRESSOR | OURS? | P&L | FLAGS

- Filter buttons: ALL / LARGE ONLY / OURS ONLY
- Our fills: subtle background highlight
- LARGE: yellow border. !! LARGE: red border + bold
- Auto-scroll, pause on hover
- Click row: highlight bubble in Print Chart

#### Panel 1.6 — P&L (left, mid row)

Left column metrics:
```
Realized PnL:      +$152.43
Unrealized (Mid):   -$23.17
Fees Paid:          -$18.74
─────────────────────────────
Net PnL:           +$110.52

Spread Capture:    +$164.87
Inventory Risk:     -$12.44
Adverse Selection:   -$5.91
```

Right: equity curve (line chart, green up / red down, zero baseline)
Switcher: TODAY / WEEK / ALL TIME

#### Panel 1.7 — Inventory & Risk

Position block:
```
Net Position: -0.847 ETH ($2,513)    SHORT 42%
Max Allowed: ±2.0 ETH
[████████████████░░░░░░░░░░░░] 42%
Inventory Skew: +18 bps on ask
```

Greeks block:
```
Delta (1% move):  -$2.1     Hedge Ratio (Δ): -0.21
Gamma (1% move): +$0.0008   Theta (1d):      +$0.18
Vega (1% vol):   -$0.32     Realized Vol 1h: 62.3%
```

Limits block:
```
MAX POSITION  MAX DRAWDOWN  DAILY LOSS  KILL SWITCH
   42%            18%          12%          OFF
```
Each limit: colored indicator (green OK / yellow >70% / red >90%)

#### Panel 1.8 — Live Quotes

```
BID QUOTE        MID          ASK QUOTE
$2,978.40  0.15  $2,979.20  0.15  $2,980.10

SPREAD         SKEW (INV)    QUOTE AGE
17.0 bps       +2.1 bps     BID:183ms  ASK:195ms

BID STATUS     LAST REFRESH  ASK STATUS
POSTED ✓          43ms ⚡      POSTED ✓
```

`● STALE WARNING >500ms` — red blink if stale

#### Panel 1.9 — Phase Space

2D scatter: IMBALANCE (X) × MOMENTUM (Y)
- Purple dots: RANGING states
- Green dots: TRENDING states
- Pink dots: CHAOTIC states
- White circle: CURRENT
- Trail line: last 60s
- Switcher: 2D / 3D (Three.js, mouse rotate)

#### Panel 1.10 — Market Regime

```
Current: RANGING   64%

Trending  ██░░░░░░░░   8%
Ranging   ████████░░  64%
Chaotic   ████░░░░░░  28%

Active Params:
Spread Mult: 1.0x  Size Mult: 1.0x
Interval: 500ms    Mode: NORMAL
```

Description text bottom:
> RANGING: normal market conditions. Balanced inventory, standard spread.

#### Panel 1.11 — Microstructure Signals (60s window)

Each signal: label + sparkline + current value

| Signal | Range | Color |
|--------|-------|-------|
| ORDER FLOW IMBALANCE | -1 → +1 | red/green |
| TRADE MOMENTUM | -1 → +1 | green/red |
| SPREAD (bps) | 0 → 40 | yellow |
| VOL ACCELERATION | -0.5 → +0.5 | blue |
| REGIME CONFIDENCE | 0 → 1 | white |

Window switcher: 30s / 60s / 5m

#### Panel 1.12 — Orderbook Aggregated

L2 book aggregated across 3 venues, 10 levels (switcher: 5/10/20)
Columns: TOTAL | BINANCE | COINBASE | KRAKEN | PRICE | BINANCE | COINBASE | KRAKEN | TOTAL
Our orders highlighted in blue.
Bottom: cumulative depth bars + imbalance value + venue legend

#### Panel 1.13 — Per-Exchange Stats

| EXCHANGE | LATENCY | FILL RATE | CANCEL RATE | FEES TODAY | STATUS |
|---------|---------|-----------|-------------|-----------|--------|
| Binance  |   4ms   |    34%    |    91.2%    |   $1.20   |   ✓    |
| Coinbase |  11ms   |    51%    |    92.8%    |   $2.10   |   ✓    |
| Kraken   |  18ms   |    15%    |    93.1%    |   $0.44   |   ✓    |

Bottom: WEIGHTED AVG LATENCY: 8ms | TOTAL FEES TODAY: $3.74

#### Panel 1.14 — Fills Feed (Live)

Our fills only: TIME | SIDE | SIZE | PRICE | EXCHANGE | P&L
Bottom: TODAY: 847 FILLS | WIN RATE: 54.3% | AVG P&L: +$0.13

#### Panel 1.15 — Alert Log

Icons: ⚠️ WARNING | ✅ INFO | 🔴 ERROR | 🚨 CRITICAL
Columns: TIME | ICON | MESSAGE
Max 50 entries, scrollable. Filter: ALL / WARNING+ / ERROR+

---

### PAGE 2: Strategy Analytics

#### Panel 2.1 — KPI Cards (top row, 8 cards)

```
Total Fills  Win Rate  Avg P&L  Profit Factor
   847        54.3%    +$0.13      1.84

Sharpe (1d)  Sortino  Max Fill  Avg Hold Time
   2.34       3.12    +$4.21       8.3s
```

#### Panel 2.2 — Fill Activity Heatmap

X: hour of day (0-23)
Y: day of week (Mon-Sun)
Cell color: fill count (dark → bright)
Hover: fill count + avg P&L for slot
Shows: which hours/days are most profitable

#### Panel 2.3 — P&L by Hour of Day

Bar chart: avg P&L per fill by hour
Green bars (>0) / red bars (<0)
Overlay line: fill count (secondary Y axis)

#### Panel 2.4 — Fill Clustering Scatter

X: time of day, Y: fill size ETH
Color: green = profitable, red = loss
Point size: |P&L|
Hover: full fill details

#### Panel 2.5 — Venue Performance Comparison

Bar chart, 3 bars per metric: Binance / Coinbase / Kraken
Metric switcher: Fill Rate / Avg P&L / Fees / Net P&L / Latency p99

#### Panel 2.6 — Win Rate by Fill Size

Grouped bars: [0-0.1] [0.1-0.5] [0.5-1.0] [1.0-5.0] [>5.0] ETH
Y: win rate (%) + fill count per bucket

#### Panel 2.7 — Rolling Sharpe/Sortino

Line chart: Sharpe (white) + Sortino (green) + Calmar (blue)
X: time. Reference lines: Sharpe=1.0, Sharpe=2.0
Switcher: TODAY / WEEK / MONTH

#### Panel 2.8 — Spread Efficiency Scatter

X: quoted spread bps. Y: realized spread bps
Diagonal: 100% efficiency line
Points below diagonal: adverse selection ate the spread
Color gradient: time of day

#### Panel 2.9 — Inventory Half-Life

Histogram: time to return position to zero (seconds)
Median + mean + p90 displayed
Shows: how fast inventory skew mechanism works

#### Panel 2.10 — P&L Waterfall (Interactive)

```
Gross Spread  +$164.87  ████████████████
Fees           -$18.74  ████
Inventory      -$12.44  ███
Adverse Sel.    -$5.91  ██
Other           +$2.74  █
─────────────────────────
NET P&L        +$110.52
```

Green = positive contribution, Red = negative, Blue = net
Hover: detailed explanation
Switcher: TODAY / WEEK / ALL TIME / USD / bps

---

### PAGE 3: Microstructure Analysis

#### Panel 3.1 — Adverse Selection Deep Dive

4 visualizations (tabs):

**Tab 1: Post-Fill Price Movement**
Histogram of price moves 5s/30s/60s/300s after fill
Separate for BUY fills and SELL fills
Zero line: breakeven. Left skew = adverse selection

**Tab 2: Adverse Selection by Venue**
Bar chart: % adverse fills (price moved >3bps against us in 30s)
Binance / Coinbase / Kraken

**Tab 3: Adverse Selection by Hour**
Line chart: % adverse fills by hour of day

**Tab 4: Large Print Price Impact**
After each large print (>10 ETH):
Median price move at 10s/30s/60s with confidence interval

#### Panel 3.2 — OFI Analysis

3 views:
1. OFI vs next-period returns scatter (R² displayed)
2. OFI rolling 5min + price overlay
3. OFI by book depth levels (heatmap)

#### Panel 3.3 — Cumulative Delta Extended

3 views:
1. Delta by trade size (micro/small/medium/large separate lines)
2. Delta acceleration (d/dt)
3. Delta by venue (separate lines)

#### Panel 3.4 — Regime Transition Analysis

4 views:
1. Regime timeline (colored horizontal bar full day + equity curve overlay)
2. P&L stats per regime (fills/win%/avg P&L/net P&L)
3. Regime duration histogram
4. Transition probability matrix 3×3

#### Panel 3.5 — Trade Autocorrelation

ACF chart: lag 1-20
95% confidence interval bounds
Shows: momentum vs mean reversion in flow

#### Panel 3.6 — Cross-Venue Price Divergence

Line chart: Binance mid - Coinbase mid (bps) and Binance - Kraken
Alert zone >5bps (potential latency/data issue)
Scatter: Binance × Coinbase price (should be on diagonal)

---

### PAGE 4: P&L Attribution

#### Panel 4.1 — P&L Waterfall Interactive
Full decomposition by day (bar chart: each day = waterfall)
Drill-down on hover. Switcher: USD / bps / % of capital

#### Panel 4.2 — Fee Analysis

KPIs:
```
Total Fees Today: $3.74  |  Fees as % of Gross: 2.3%
Avg Fee per Fill: $0.004 |  Maker Rate: 98.2%
```

Viz 1: Fees by venue (pie + bar)
Viz 2: Cumulative fees vs realized PnL (line)
Viz 3: Maker vs Taker breakdown (target: >95% maker)

#### Panel 4.3 — Spread Capture Analysis

Viz 1: Realized vs Quoted spread time series
Viz 2: Spread capture distribution histogram
Red area between lines = adverse selection loss

#### Panel 4.4 — Daily Performance Table

| Date | Fills | Win% | Spread Cap | Inv Risk | Adv Sel | Fees | Net P&L | Sharpe |
Sortable. Color-coded net P&L. Last 30 days.

---

### PAGE 5: Session Replay

Controls:
```
[⏮ Start] [⏪ -10x] [⏴ -1x] [▶ Play] [⏵ +1x] [⏩ +10x] [⏭ End]
Speed: 0.5x / 1x / 5x / 10x / 50x / 100x
Timeline: ──────●──────────────────────
          00:00                    23:59
```

Date picker + session selector
All Live Trading panels replay from DB at selected speed

Incident markers on timeline:
- 🔴 Large adverse fills
- ⚠️ Regime changes
- 💥 Kill switch / pause events
- 📊 Large print clusters

Click marker → jump to that moment

---

### PAGE 6: System Health

#### Panel 6.1 — Component Status Grid

| Component | Status | Detail |
|-----------|--------|--------|
| Bot Process | 🟢 RUNNING | Uptime: 4h 23m |
| Binance WS | 🟢 CONNECTED | Latency: 4ms |
| Coinbase WS | 🟢 CONNECTED | Latency: 11ms |
| Kraken WS | 🟢 CONNECTED | Latency: 18ms |
| TimescaleDB | 🟢 OK | Query: 2ms, Disk: 45% |
| Redis | 🟢 OK | Memory: 128/512MB |
| Dashboard API | 🟢 OK | Clients: 2 |

🟢 OK / 🟡 DEGRADED / 🔴 DOWN

#### Panel 6.2 — Venue Latency History (24h)
Line chart: Binance/Coinbase/Kraken p50 latency
Yellow vertical lines: pause events
Alert zone: shaded above 200ms threshold

#### Panel 6.3 — Data Quality
Update rates per venue, gap events, reconciliation status

#### Panel 6.4 — Resource Usage (1h)
CPU / Memory / Network I/O / DB queue depth / Redis lag

#### Panel 6.5 — Error Rate (24h)
Bar chart by error type: VenueError / StaleData / Reconciliation / RiskWarning

---

### PAGE 7: Audit Log

Filters: Type (ALL/ORDERS/FILLS/RISK/REGIME/SYSTEM) | Time range | Venue | Severity
Columns: TIME | TYPE | VENUE | EVENT | DETAILS | DELTA
Export: CSV / JSON

Order Lifecycle Tracker:
Full lifecycle per order: CREATED → SENT → ACK → FILLED/CANCELLED
Search by order_id, timestamp range.

---

### PAGE 8: Configuration View (read-only)

Structured display of all config.yaml values
Risk limits with usage bars
Config change history table: TIME | PARAMETER | OLD | NEW | SOURCE

---

## 10. WebSocket Protocol

### 10.1 Message Types (Rust → Next.js)

```typescript
type WsMessage =
  | { type: "tick";      data: TickData }       // 250ms
  | { type: "fill";      data: FillData }        // immediate
  | { type: "quote";     data: QuoteData }       // on requote
  | { type: "regime";    data: RegimeData }      // on change
  | { type: "alert";     data: AlertData }       // immediate
  | { type: "signal";    data: SignalData }      // 1s
  | { type: "orderbook"; data: OrderbookData }  // 100ms
  | { type: "pnl";       data: PnLData }         // 1s
  | { type: "position";  data: PositionData }   // on change
  | { type: "health";    data: HealthData }      // 5s
```

Serialization: **msgpack** (binary, ~3x smaller than JSON for numeric data)
Auth: Bearer JWT in WS handshake header (1h expiry)

---

## 11. Frontend Architecture

### 11.1 Next.js App Router Structure

```
dashboard/
├── app/
│   ├── layout.tsx            # global layout, top bar, nav
│   ├── page.tsx              # /  → Live Trading
│   ├── analytics/page.tsx
│   ├── microstructure/page.tsx
│   ├── pnl/page.tsx
│   ├── replay/page.tsx
│   ├── health/page.tsx
│   ├── audit/page.tsx
│   └── config/page.tsx
├── components/
│   ├── panels/               # each panel = component
│   │   ├── PrintChart.tsx
│   │   ├── CumulativeDelta.tsx
│   │   ├── TradeHistogram.tsx
│   │   ├── OrderbookHeatmap.tsx
│   │   ├── Tape.tsx
│   │   ├── PnLPanel.tsx
│   │   ├── InventoryRisk.tsx
│   │   ├── LiveQuotes.tsx
│   │   ├── PhaseSpace.tsx
│   │   ├── MarketRegime.tsx
│   │   ├── Signals.tsx
│   │   ├── OrderbookAggregated.tsx
│   │   ├── PerExchangeStats.tsx
│   │   ├── FillsFeed.tsx
│   │   └── AlertLog.tsx
│   ├── charts/               # reusable chart components
│   │   ├── Sparkline.tsx
│   │   ├── WaterfallChart.tsx
│   │   ├── HeatmapCalendar.tsx
│   │   ├── AcfChart.tsx
│   │   └── PhaseSpace3D.tsx  # Three.js
│   └── ui/
│       ├── KpiCard.tsx
│       ├── StatusDot.tsx
│       ├── ProgressBar.tsx
│       ├── Badge.tsx
│       └── ConfirmModal.tsx  # for PAUSE/KILL
├── stores/
│   ├── marketStore.ts
│   ├── signalStore.ts
│   ├── regimeStore.ts
│   ├── positionStore.ts
│   ├── pnlStore.ts
│   ├── fillStore.ts
│   ├── alertStore.ts
│   └── healthStore.ts
├── hooks/
│   ├── useWebSocket.ts       # WS connection + reconnect
│   ├── useThrottle.ts
│   └── useMsgpack.ts         # binary deserialization
└── types/
    └── index.ts              # all TypeScript interfaces
```

### 11.2 Chart Library Mapping

| Panel | Library | Reason |
|-------|---------|--------|
| Print Chart | TradingView Lightweight Charts | Financial chart, fast canvas |
| Cumulative Delta | TradingView Lightweight Charts | Same lib, area series |
| Orderbook Heatmap | D3.js custom | No ready component |
| Trade Histogram | Recharts BarChart | Declarative |
| Phase Space 2D | Recharts ScatterChart | Simple |
| Phase Space 3D | React Three Fiber | WebGL rotation |
| P&L Waterfall | Recharts custom | Stacked bar trick |
| Regime Timeline | D3.js | Colored horizontal band |
| Sparklines | Lightweight Charts mini | Inline |
| ACF Chart | D3.js | Custom bar + CI bounds |
| Fill Heatmap | D3.js | Calendar heatmap |

---

## 12. Design System

### 12.1 Color Palette

```css
--bg-primary:    #0d0d0d;
--bg-secondary:  #111111;
--bg-tertiary:   #1a1a1a;
--bg-border:     #2a2a2a;

--color-buy:     #00ff88;
--color-sell:    #ff4444;
--color-warning: #ffcc00;
--color-info:    #4488ff;
--color-neutral: #888888;

--regime-ranging:  #9966ff;
--regime-trending: #00cc66;
--regime-chaotic:  #ff6644;

--text-primary:   #ffffff;
--text-secondary: #aaaaaa;
--text-muted:     #555555;
```

### 12.2 Typography

```css
--font-data: 'JetBrains Mono', monospace;  /* prices, numbers */
--font-ui:   'Inter', system-ui;           /* labels, text */

--text-xs:   10px;
--text-sm:   12px;
--text-base: 14px;
--text-lg:   16px;
--text-xl:   20px;
--text-2xl:  28px;
--text-3xl:  36px;
```

### 12.3 Panel Anatomy

```
┌──────────────────────────────────────────┐
│ PANEL TITLE              [controls/tabs] │  ← header: uppercase, accent color
├──────────────────────────────────────────┤
│                                          │
│              content area                │  ← body: flexible height
│                                          │
├──────────────────────────────────────────┤
│ footnote / legend  (xs, muted)           │  ← footer: optional
└──────────────────────────────────────────┘
```

---

## 13. Code Standards — Rust

### 13.1 General Rules

```
R-01  No unwrap() or expect() in production paths. Use ? operator.
R-02  No panic! in library code. Only in main() for unrecoverable init failures.
R-03  No Mutex in hot path (quoting cycle). Use message passing (mpsc/broadcast).
R-04  All financial values: rust_decimal::Decimal. Never f64 for prices/sizes.
R-05  f64 only for: signal ratios, percentages, ML features. Document why.
R-06  Every public function has doc comment with example.
R-07  No magic numbers. Named constants with unit in name.
R-08  Clippy: deny(clippy::all, clippy::pedantic). Zero warnings policy.
R-09  Format: rustfmt with default settings. Enforced in CI.
R-10  Dead code: deleted, not commented. Use git history.
```

### 13.2 Error Handling

```rust
// ✅ CORRECT — propagate with context
async fn place_order(&self, ...) -> Result<String, BotError> {
    self.client
        .post(url)
        .send()
        .await
        .map_err(|e| BotError::VenueError {
            venue: self.venue,
            message: e.to_string(),
        })?
        .json()
        .await
        .map_err(|e| BotError::VenueError {
            venue: self.venue,
            message: format!("parse error: {e}"),
        })
}

// ❌ WRONG
fn place_order(&self, ...) -> String {
    self.client.post(url).send().unwrap().text().unwrap()
}
```

### 13.3 Naming Conventions

| Entity | Convention | Example |
|--------|-----------|---------|
| Types / Traits | PascalCase | `OrderRouter` |
| Functions / methods | snake_case | `compute_ofi` |
| Constants | SCREAMING_SNAKE | `MAX_POSITION_ETH` |
| Modules | snake_case | `order_flow_imbalance` |
| Financial quantities | include unit | `spread_bps`, `price_usd`, `size_eth` |

### 13.4 Async Patterns

```rust
// ✅ Use channels for inter-task communication
let (tx, rx) = tokio::sync::broadcast::channel::<Trade>(1024);

// ✅ Timeout on external calls
tokio::time::timeout(
    Duration::from_secs(5),
    self.venue.place_order(...)
)
.await
.map_err(|_| BotError::VenueError {
    venue: self.venue,
    message: "order placement timed out".into(),
})?

// ❌ Never block async thread
std::thread::sleep(Duration::from_millis(100)); // WRONG
tokio::time::sleep(Duration::from_millis(100)).await; // CORRECT
```

### 13.5 Decimal Arithmetic

```rust
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

// ✅ CORRECT
let price = dec!(2978.40);
let size  = dec!(0.65);
let value = price * size;

// ❌ WRONG
let price: f64 = 2978.40;  // floating point rounding errors compound
```

---

## 14. Testing Strategy

### 14.1 Test Pyramid

```
Unit tests (75%):    cargo test  — pure logic, no I/O
Integration (22%):   cargo test --features integration — DB, Redis
E2E (3%):            paper trading on testnet
```

### 14.2 Unit Test Example

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn ofi_balanced_book_returns_zero() {
        let ob = make_orderbook(
            bid_size: dec!(10),
            ask_size: dec!(10),
            levels: 5,
        );
        let signal = OrderFlowImbalance::new(5);
        let result = signal.compute(&ob).unwrap();
        assert!((result.value).abs() < 1e-9);
    }

    #[test]
    fn inventory_skew_short_moves_quotes_up() {
        let position = PositionState {
            net_eth: dec!(-0.847),
            max_allowed_eth: dec!(2.0),
            ..Default::default()
        };
        let skew = InventorySkewAdjuster::new(dec!(25.0));
        let adjustment = skew.compute(&position);
        assert!(adjustment < dec!(0)); // negative skew: bid/ask = mid ± half - skew move UP
    }
}
```

### 14.3 Coverage Requirements

| Module | Minimum |
|--------|---------|
| `risk/` | **100%** |
| `signals/` | **95%** |
| `quoting/` | **90%** |
| `regime/` | **90%** |
| `routing/` | **80%** |
| Overall | **85%** |

---

## 15. Security

```
S-01  API keys: env vars only. Never in code or config files.
S-02  Exchange keys: TRADE permission only. No withdrawal.
S-03  IP whitelist all API keys to bot server IP.
S-04  Dashboard JWT: 1h expiry, refresh token rotation.
S-05  Dashboard: read-only. No mutations via API.
S-06  No eval/exec anywhere.
S-07  All exchange data validated before use (serde strict parsing).
S-08  SQL: sqlx parameterized queries only.
S-09  cargo audit in CI: zero known vulnerabilities.
S-10  Outbound firewall: allow only exchange IPs + DB + Redis.
```

---

## 16. Deployment

### 16.1 docker-compose.yml

```yaml
version: "3.9"
services:
  bot:
    build: { dockerfile: Dockerfile.bot }
    env_file: .env
    network_mode: host    # minimize network overhead
    depends_on: [timescaledb, redis]
    restart: unless-stopped

  dashboard:
    build: { dockerfile: Dockerfile.dashboard }
    ports: ["8080:8080"]
    env_file: .env
    depends_on: [timescaledb, redis]
    restart: unless-stopped

  timescaledb:
    image: timescale/timescaledb:latest-pg16
    environment: { POSTGRES_PASSWORD: "${DB_PASSWORD}" }
    volumes: [tsdb_data:/var/lib/postgresql/data]

  redis:
    image: redis:7-alpine
    command: redis-server --appendonly yes

  prometheus:
    image: prom/prometheus
    volumes: [./prometheus.yml:/etc/prometheus/prometheus.yml]

  grafana:
    image: grafana/grafana
    ports: ["3000:3000"]

volumes: { tsdb_data: }
```

### 16.2 Startup Sequence

```
1. TimescaleDB ready → sqlx migrate run
2. Redis ready
3. Bot starts:
   a. Load + validate config
   b. Init PyO3 + load regime model
   c. Connect WebSocket feeds (all venues)
   d. Sync orderbook from REST
   e. Run kill switch self-test
   f. Enter main loop
4. Dashboard starts independently
```

### 16.3 Graceful Shutdown (SIGTERM)

```
1. Set kill_switch = true (atomic)
2. Cancel all open orders (parallel, all venues)
3. Log final position + P&L
4. Flush DB write buffer
5. Close DB/Redis connections
6. Telegram alert: "Bot stopped gracefully"
7. exit(0)
```

---

## 17. Non-Functional Requirements

| Requirement | Target |
|-------------|--------|
| Quote refresh latency p99 | ≤ 500ms |
| Order placement latency p99 | ≤ 50ms |
| Signal computation p99 | ≤ 1ms (Rust vs 10ms Python) |
| GC pauses | Zero |
| Memory footprint | ≤ 256MB (vs 512MB Python) |
| Fill reconciliation | 100% accuracy |
| Dashboard refresh lag | ≤ 250ms |
| Test suite (unit) | ≤ 30s |
| Cold start | ≤ 5s |
| Uptime | ≥ 99.5% |

---

## 18. Reference Materials

Перед реализацией изучить следующие ресурсы. Они содержат готовые архитектурные решения, математику MM стратегий и паттерны Rust+Python stack — всё прямо применимо к этому проекту.

### 18.1 Market Making — теория и практика

| Ресурс | URL | Что даёт |
|--------|-----|---------|
| Hummingbot Guides Hub | https://hummingbot.org/guides/ | Полный hub: теория MM, inventory risk, spread, step-by-step гайды, YouTube |
| What is Market Making (deep dive) | https://hummingbot.org/blog/what-is-market-making/ | Базовая теория: bid-ask spread, inventory risk, adverse selection, как MM зарабатывает |
| Avellaneda & Stoikov strategy | https://hummingbot.org/strategies/v1-strategies/avellaneda-market-making/ | Математика optimal spread и reservation price — основа inventory skew логики в боте |
| Guide to Avellaneda & Stoikov | https://hummingbot.org/blog/guide-to-the-avellaneda--stoikov-strategy/ | Упрощённое объяснение формул: gamma, kappa, alpha параметры |
| Pure Market Making | https://hummingbot.org/strategies/v1-strategies/pure-market-making/ | Clock-based event loop, order refresh логика, cancel/replace паттерны |
| Perpetual Market Making | https://hummingbot.org/strategies/v1-strategies/perpetual-market-making/ | MM на perp контрактах: position management, funding rate учёт |
| Hummingbot Botcamp | https://hummingbot.org/botcamp/ | Официальный курс по MM и Strategy V2 framework |

**Ключевая статья для математики бота:** Avellaneda & Stoikov (2008) — "High-frequency Trading in a Limit Order Book".
Оригинал: https://math.nyu.edu/~avellane/HighFrequencyTrading.pdf

Формулы напрямую используются в `quoting/skew.rs` и `quoting/spread.rs`:
```
reservation_price = mid - q × γ × σ² × (T - t)
optimal_spread    = γ × σ² × (T - t) + (2/γ) × ln(1 + γ/κ)

где:
  q   = текущий inventory (signed)
  γ   = risk aversion parameter (конфиг: risk_factor)
  σ²  = realized variance
  κ   = order book liquidity parameter (auto-estimated)
  T-t = time remaining in session
```

---

### 18.2 NautilusTrader — архитектурные паттерны (Rust + Python)

NautilusTrader использует **идентичный стек**: Rust core + PyO3 + Python control plane.
Их решения — прямой референс для архитектуры этого проекта.

| Ресурс | URL | Что даёт |
|--------|-----|---------|
| Docs Overview | https://nautilustrader.io/docs/latest/concepts/overview/ | Общая концепция: Rust-native core, Python как control plane, event-driven архитектура |
| Architecture | https://nautilustrader.io/docs/latest/concepts/architecture/ | Детальная архитектура: MessageBus, DataEngine, ExecutionEngine, RiskEngine — паттерны для `bot_core` |
| Developer Guide | https://nautilustrader.io/docs/latest/developer_guide/ | Rust core структура, PyO3 bindings, code style, testing — прямо применимо |
| GitHub | https://github.com/nautechsystems/nautilus_trader | Исходный код: как организован Rust crate, как сделан PyO3 bridge для Python стратегий |
| Order Book | https://nautilustrader.io/docs/latest/concepts/data/#order-book | Как реализован L2 orderbook в Rust — референс для `market_data/orderbook_store.rs` |
| Execution | https://nautilustrader.io/docs/latest/concepts/execution/ | Order lifecycle, fill reconciliation, venue adapter pattern — референс для `routing/` |
| Risk | https://nautilustrader.io/docs/latest/concepts/risk/ | Pre-trade risk checks архитектура — референс для `risk/limits.rs` |

**Ключевые паттерны из NautilusTrader для переиспользования:**

```
MessageBus pattern → tokio::broadcast channel архитектура
Actor model        → изолированные async tasks с typed messages  
Cache layer        → in-memory state, Redis-backed persistence
Venue adapter trait→ VenueClient trait в shared_core/venues/
TimeIterator       → QuotingEngine 500ms cycle
```

---

### 18.3 Дополнительно — академические источники

| Источник | Что даёт |
|----------|---------|
| Avellaneda & Stoikov (2008) | Оригинальная модель optimal MM quoting |
| Cartea, Jaimungal & Penalva — "Algorithmic and HFT" (книга) | Полный учебник по HFT математике |
| Marco Avellaneda — "Optimal Execution of Portfolio Transactions" | Position liquidation и market impact |
| Гитхаб Hummingbot (стратегии) | https://github.com/hummingbot/hummingbot/tree/master/hummingbot/strategy | Рабочий Python код MM стратегий — референс для логики |

---

*MM Bot Spec v2.0 | Stack: Rust + Next.js | Shared core with AlphaLab*
