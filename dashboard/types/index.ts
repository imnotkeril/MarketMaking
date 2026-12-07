/**
 * MM Bot dashboard — shared TypeScript types.
 *
 * Source of truth: MM_BOT_V2.md §6.1 (Rust core types) + §10.1 (WS message union).
 * This file is the FROZEN contract (T-30) — both the mock generator
 * (lib/mock/) and the real Rust backend (rmp-serde msgpack) must
 * produce/consume exactly these shapes.
 *
 * Conventions:
 * - All money/size/price fields are numbers on the wire (Rust Decimal ->
 *   serialized as string or f64 via rmp-serde; we treat them as `number`
 *   in TS for simplicity — mock generator emits numbers).
 * - All timestamps are ISO-8601 strings (`DateTime<Utc>` -> RFC3339).
 */

// ---------------------------------------------------------------------------
// Enums (§6.1)
// ---------------------------------------------------------------------------

export type Side = "Buy" | "Sell";

export type Venue = "Binance" | "Coinbase" | "Kraken";

export type Regime = "Ranging" | "Trending" | "Chaotic";

export type OrderStatus =
  | "CREATED"
  | "SENT"
  | "ACK"
  | "PARTIALLY_FILLED"
  | "FILLED"
  | "CANCELLED";

export type RunMode = "Running" | "Paused" | "Killed";

export type ComponentStatus = "OK" | "DEGRADED" | "DOWN";

export type AlertSeverity = "INFO" | "WARNING" | "ERROR" | "CRITICAL";

export type AlertKind =
  | "VenueError"
  | "StaleData"
  | "Reconciliation"
  | "RiskWarning"
  | "System";

// ---------------------------------------------------------------------------
// Core data shapes (§6.1)
// ---------------------------------------------------------------------------

export interface Trade {
  trade_id: string;
  venue: Venue;
  side: Side; // aggressor side
  size: number; // ETH
  price: number; // USDC
  timestamp: string; // ISO-8601
  is_our_fill: boolean;
}

export interface Level {
  price: number;
  size: number;
}

export interface Orderbook {
  venue: Venue;
  bids: Level[]; // sorted desc by price
  asks: Level[]; // sorted asc by price
  timestamp: string;
  sequence: number;
}

/** Aggregated L2 book across all venues, per price level (Panel 1.12). */
export interface AggregatedLevel {
  price: number;
  total: number;
  binance: number;
  coinbase: number;
  kraken: number;
}

export interface AggregatedOrderbook {
  bids: AggregatedLevel[];
  asks: AggregatedLevel[];
  imbalance: number; // [-1, 1]
  our_bid?: number;
  our_ask?: number;
  timestamp: string;
}

export interface Fill {
  fill_id: string;
  venue: Venue;
  side: Side;
  size: number;
  price: number;
  fee: number;
  pnl: number | null;
  order_id: string;
  timestamp: string;
  /** Aggregated mid when the order was decided (F-05); null/absent on old fills. */
  mid_at_quote?: number | null;
  /** Aggregated mid when the fill was seen (F-05); null/absent on old fills. */
  mid_at_fill?: number | null;
}

/**
 * F-05 `GET /api/history/markouts?symbol=&since=`: mean markout of one slice
 * (venue x side; "all" = not split) at one horizon. Positive = good for us.
 */
export interface MarkoutPoint {
  /** Same spelling as `Venue`, or "all". */
  venue: Venue | "all";
  side: "Buy" | "Sell" | "all";
  horizon_s: 1 | 5 | 30 | 60;
  mean_bps: number;
  mean_usd: number;
  /** Fills in the mean. */
  count: number;
}

export interface MarkoutCurve {
  symbol: string;
  /** RFC3339 window start. */
  since: string;
  /** Distinct fills with at least one markout in the window. */
  fills: number;
  /** Every venue x side combination incl. the venue "all" / side "all" total. */
  points: MarkoutPoint[];
}

/**
 * S4 `GET /api/research/{kind}`: latest result a research tool published
 * (`research_results`). `payload` shape depends on `kind` (see the Research page).
 */
export interface ResearchResult<P = unknown> {
  kind: string;
  /** RFC3339 publish time. */
  created_at: string;
  payload: P;
}

/**
 * F-05 `GET /api/history/attribution?symbol=&since=`: edge + adverse +
 * inventory + fees == net (USD); fees_usd is negative. `since` is an RFC3339
 * timestamp or a relative window ("30m", "24h", "7d"; default 24h, max 7d).
 */
export interface Attribution {
  symbol: string;
  since: string;
  until: string;
  fills: number;
  /** Fills with a reference mid (edge known). */
  fills_with_edge: number;
  /** Fills with a 5 s markout (adverse known). */
  fills_with_markout: number;
  notional_usd: number;
  edge_usd: number;
  adverse_usd: number;
  inventory_usd: number;
  fees_usd: number;
  net_usd: number;
  /** Same parts in bps of traded notional; null when nothing traded. */
  edge_bps: number | null;
  adverse_bps: number | null;
  inventory_bps: number | null;
  fees_bps: number | null;
  net_bps: number | null;
  /** -adverse / edge; null while edge is not positive. Goal: below adverse_share_goal. */
  adverse_share: number | null;
  /** 0.10 */
  adverse_share_goal: number;
  net_source: string;
}

export interface Quote {
  venue: Venue;
  bid: number;
  ask: number;
  bid_size: number;
  ask_size: number;
  skew_bps: number;
  mid: number;
  spread_bps: number;
  bid_status: OrderStatus;
  ask_status: OrderStatus;
  bid_age_ms: number;
  ask_age_ms: number;
  last_refresh_ms: number;
  stale: boolean;
  timestamp: string;
}

export interface RegimeState {
  regime: Regime;
  confidence: number; // [0, 1]
  spread_mult: number;
  size_mult: number;
  ranging_prob: number; // [0, 1]
  trending_prob: number; // [0, 1]
  chaotic_prob: number; // [0, 1]
  interval_ms: number;
  quote_mode: string;
  timestamp: string;
}

export interface PositionState {
  net_eth: number;
  net_usd: number;
  avg_entry: number;
  max_allowed_eth: number;
  utilization_pct: number; // [0, 100+]
  drawdown_pct: number; // fraction of peak equity (0.05 = 5%)
  inventory_skew_bps: number;
  side: "LONG" | "SHORT" | "FLAT";
  delta_1pct: number;
  gamma_1pct: number;
  vega_1pct: number;
  theta_1d: number;
  hedge_ratio: number;
  realized_vol_1h: number; // %
  /** Kill switch active (risk-triggered or manual): trading is halted. Optional so mock data stays valid. */
  halted?: boolean;
  /** Why trading halted, e.g. "daily_loss_limit_usd: loss 1511.00 > limit 332.00". */
  halt_reason?: string | null;
  /** RFC3339 time the halt was recorded. */
  halted_at?: string | null;
  timestamp: string;
}

export interface PnLState {
  realized: number;
  unrealized_mid: number;
  fees_paid: number;
  net: number;
  spread_capture: number;
  inventory_risk: number;
  adverse_selection: number;
  /** Risk-manager daily window P&L (equity incl. fees vs day start): what the daily-loss limit checks. Absent from older bots. */
  daily_pnl?: number | null;
  equity_curve: EquityPoint[]; // recent window for Panel 1.6 chart
  timestamp: string;
}

export interface EquityPoint {
  time: number; // unix seconds (lightweight-charts expects this)
  value: number;
}

export interface SignalState {
  cum_delta: number;
  ofi: number; // [-1, +1]
  momentum: number; // [-1, +1]
  vol_accel: number;
  spread_bps: number;
  regime_confidence: number; // [0, 1]
  /** Regime at this bucket (REST history only; absent on the WS signal stream / older backends). */
  regime?: Regime | null;
  timestamp: string;
}

// ---------------------------------------------------------------------------
// Tick (composite, 250ms cadence) — drives Print Chart / Cum Delta / Tape
// ---------------------------------------------------------------------------

export interface TickData {
  trades: Trade[]; // new trades since last tick (tape feed)
  mid: number;
  bot_bid: number;
  bot_ask: number;
  cum_delta: number;
  cum_delta_series: { time: number; value: number }[]; // for area series
  vol_band_upper: number;
  vol_band_lower: number;
  timestamp: string;
}

// ---------------------------------------------------------------------------
// Alerts (Panel 1.15, Page 6.5)
// ---------------------------------------------------------------------------

export interface AlertData {
  id: string;
  severity: AlertSeverity;
  kind: AlertKind;
  venue: Venue | null;
  message: string;
  timestamp: string;
}

// ---------------------------------------------------------------------------
// Health (Page 6)
// ---------------------------------------------------------------------------

export interface ComponentHealth {
  name: string;
  status: ComponentStatus;
  detail: string;
  latency_ms?: number;
}

export interface VenueHealth {
  venue: Venue;
  status: ComponentStatus;
  latency_ms: number;
  update_rate_hz: number;
  gap_events_1h: number;
}

export interface ResourceUsage {
  cpu_pct: number;
  mem_mb: number;
  mem_max_mb: number;
  net_kbps: number;
  db_queue_depth: number;
  redis_lag_ms: number;
}

export interface ErrorRateBucket {
  hour: number; // 0-23
  venue_error: number;
  stale_data: number;
  reconciliation: number;
  risk_warning: number;
}

export interface HealthData {
  components: ComponentHealth[];
  venues: VenueHealth[];
  latency_history: {
    timestamp: string;
    binance_ms: number;
    coinbase_ms: number;
    kraken_ms: number;
  }[];
  resources: ResourceUsage;
  resource_history: { timestamp: string; resources: ResourceUsage }[];
  error_rates: ErrorRateBucket[];
  uptime_s: number;
  /** Active trading pair, e.g. "ETH/USDT". */
  symbol: string;
  timestamp: string;
}

// ---------------------------------------------------------------------------
// Per-exchange stats (Panel 1.13)
// ---------------------------------------------------------------------------

export interface PerExchangeStat {
  venue: Venue;
  latency_ms: number;
  fill_rate_pct: number;
  cancel_rate_pct: number;
  fees_today: number;
  status: ComponentStatus;
}

// ---------------------------------------------------------------------------
// Phase space (Panel 1.9)
// ---------------------------------------------------------------------------

export interface PhaseSpacePoint {
  imbalance: number; // X axis [-1, 1]
  momentum: number; // Y axis [-1, 1]
  spread_bps: number; // Z axis (for 3D)
  regime: Regime;
  timestamp: string;
}

// ---------------------------------------------------------------------------
// Top-level WS message union (§10.1, FROZEN)
// ---------------------------------------------------------------------------

export type WsMessage =
  | { type: "tick"; data: TickData } // 250ms
  | { type: "fill"; data: Fill } // immediate
  | { type: "quote"; data: Quote } // on requote
  | { type: "regime"; data: RegimeState } // on change
  | { type: "alert"; data: AlertData } // immediate
  | { type: "signal"; data: SignalState } // 1s
  | { type: "orderbook"; data: AggregatedOrderbook } // 100ms
  | { type: "pnl"; data: PnLState } // 1s
  | { type: "position"; data: PositionState } // on change
  | { type: "health"; data: HealthData } // 5s
  | { type: "phase_space"; data: PhaseSpacePoint } // 1s (extension for Panel 1.9)
  | { type: "per_exchange"; data: PerExchangeStat[] }; // 1s (extension for Panel 1.13)

export type WsMessageType = WsMessage["type"];

// ---------------------------------------------------------------------------
// Top bar / global status (§9.1)
// ---------------------------------------------------------------------------

export interface BotStatus {
  mode: RunMode;
  paper_mode: boolean;
  regime: Regime;
  regime_confidence: number;
  uptime_s: number;
  fills_today: number;
  net_pnl: number;
  position_pct: number; // utilization_pct, signed by side
  position_side: "LONG" | "SHORT" | "FLAT";
  hedge_ratio: number;
}

// ---------------------------------------------------------------------------
// REST DTOs (auth + control, §3 / ADR-008)
// ---------------------------------------------------------------------------

export interface LoginRequest {
  username: string;
  password: string;
}

export interface LoginResponse {
  token: string;
  expires_at: string;
}

export interface ControlRequest {
  pin: string;
}

export interface ControlResponse {
  ok: boolean;
  mode: RunMode;
  message?: string;
}

// ---------------------------------------------------------------------------
// S5 Polymarket paper rewards maker (`pm_bot`, :8082). Mirrors the `Pm*` DTOs
// in crates/dashboard_api/src/serializers.rs. Prices are YES probabilities,
// sizes are shares, money is USD; inventory > 0 = long YES, < 0 = long NO.
// ---------------------------------------------------------------------------

export interface PmLevel {
  price: number;
  size: number;
}

export interface PmQuote {
  price: number;
  /** Remaining size (shares). */
  size: number;
  /** Displayed size ahead of us in the queue. */
  ahead: number;
  /** false while the placement latency runs. */
  live: boolean;
}

export type PmMarketState = "quoting" | "one_sided" | "pulled";

export interface PmMarket {
  condition_id: string;
  question: string;
  slug: string;
  outcome_yes: string;
  outcome_no: string;
  end_date: string | null;
  pool_per_day: number;
  min_size: number;
  max_spread_c: number;
  tick: number;
  state: PmMarketState;
  pull_reason: string | null;
  mid: number | null;
  /** Size-cutoff-adjusted mid used by the rewards scoring. */
  adj_mid: number | null;
  best_bid: number | null;
  best_ask: number | null;
  /** YES book, best first (top 10). */
  bids: PmLevel[];
  asks: PmLevel[];
  our_bid: PmQuote | null;
  our_ask: PmQuote | null;
  inventory: number;
  yes_shares: number;
  no_shares: number;
  cash: number;
  /** cash + inventory x mid. */
  trade_pnl: number;
  /** Loss if the position resolves against us (marked at the mid). */
  worst_loss: number;
  rewards_usd: number;
  last_share: number;
  mean_share: number;
  /** pool x mean share. */
  reward_rate_day: number;
  samples: number;
  fills: number;
  prints: number;
  last_print: string | null;
}

export interface PmCandidate {
  condition_id: string;
  question: string;
  pool_per_day: number;
  price: number;
  end_date: string | null;
  est_share: number | null;
  est_reward_day: number | null;
  selected: boolean;
  reject: string | null;
}

export interface PmTotals {
  rewards_usd: number;
  trade_pnl: number;
  net: number;
  worst_loss: number;
  reward_rate_day: number;
  /** Cash tied up by our resting quotes (bid p x size + ask (1 - p) x size). */
  capital_usd: number;
  fills: number;
  markets_quoting: number;
}

/** `GET /api/pm/state` and the 1 Hz `pm_state` WS message. */
export interface PmState {
  run_id: string;
  started_at: string;
  timestamp: string;
  ws_connected: boolean;
  last_selection: string | null;
  markets: PmMarket[];
  candidates: PmCandidate[];
  totals: PmTotals;
}

export interface PmFill {
  timestamp: string;
  condition_id: string;
  question: string;
  /** "bid" = bought YES, "ask" = sold YES (bought NO). */
  side: "bid" | "ask";
  price: number;
  size: number;
  through: boolean;
  mid: number | null;
}

export interface PmEvent {
  timestamp: string;
  condition_id: string;
  question: string;
  /** jump | print_burst | pulled | resumed | selected | deselected | ws ... */
  kind: string;
  detail: string;
}

/** `GET /api/pm/pnl`: per-minute totals of the current run. */
export interface PmPnlPoint {
  /** Unix seconds. */
  time: number;
  rewards_usd: number;
  trade_pnl: number;
  net: number;
  worst_loss: number;
}

export type PmWsMessage =
  | { type: "pm_state"; data: PmState } // 1 s
  | { type: "pm_fill"; data: PmFill } // immediate
  | { type: "pm_event"; data: PmEvent }; // immediate

// ---------------------------------------------------------------------------
// S6 screener (`screener`, :8084, REST only). Mirrors the `Scr*` DTOs in
// crates/dashboard_api/src/serializers.rs. bps / USDT; null = no data.
// ---------------------------------------------------------------------------

export type ScrVenue = "gate" | "mexc" | "binance";
export type ScrWindow = "1h" | "6h" | "24h" | "day";

/** One coin of the ranking (rolling window or one UTC day). */
export interface ScrRow {
  venue: ScrVenue;
  symbol: string;
  base: string;
  /** YYYY-MM-DD for daily rows, null for rolling windows. */
  day: string | null;
  listed_at: string | null;
  age_days: number | null;
  vol_24h_usd: number | null;
  change_24h_pct: number | null;
  last_price: number | null;
  windows: number;
  sampled_s: number;
  n_trades: number;
  trades_per_h: number;
  volume_usd: number;
  spread_med_bps: number | null;
  depth10_usd: number | null;
  depth50_usd: number | null;
  vol_1h_bps: number | null;
  /** Simulated passive touch fills. */
  n_fills: number;
  fill_usd: number;
  edge_bps: number | null;
  mk5_bps: number | null;
  mk30_bps: number | null;
  fee_bps: number | null;
  /** edge + markout - maker fee. */
  net5_bps: number | null;
  net30_bps: number | null;
  est_day_usd: number | null;
  lost_windows: number;
  last_ts: string | null;
}

/** `GET /api/scr/ranking?window=&date=`. */
export interface ScrRanking {
  window: ScrWindow;
  date: string | null;
  generated_at: string;
  rows: ScrRow[];
}

/** One sampled window (drill-down series). */
export interface ScrPoint {
  /** Window end, unix seconds. */
  time: number;
  window_s: number;
  n_trades: number;
  volume_usd: number;
  spread_med_bps: number | null;
  depth10_usd: number | null;
  depth50_usd: number | null;
  vol_1h_bps: number | null;
  n_fills: number;
  fill_usd: number;
  edge_bps: number | null;
  mk5_bps: number | null;
  mk30_bps: number | null;
  net5_bps: number | null;
  net30_bps: number | null;
  trades_lost: boolean;
}

/** `GET /api/scr/coin?venue=&symbol=&hours=`. */
export interface ScrCoin {
  venue: ScrVenue;
  symbol: string;
  listed_at: string | null;
  listed_src: string | null;
  first_seen: string | null;
  maker_fee_bps: number | null;
  vol_24h_usd: number | null;
  samples: ScrPoint[];
  daily: ScrRow[];
}

/** `GET /api/scr/listings?days=`. */
export interface ScrListing {
  venue: ScrVenue;
  symbol: string;
  listed_at: string | null;
  listed_src: string | null;
  age_days: number | null;
  vol_24h_usd: number | null;
  change_24h_pct: number | null;
  windows: number;
  n_fills: number;
  spread_med_bps: number | null;
  mk5_bps: number | null;
  net5_bps: number | null;
}

export interface ScrSlot {
  symbol: string;
  started_at: string;
  n_books: number;
  n_trades: number;
}

export interface ScrVenueStatus {
  venue: ScrVenue;
  universe: number;
  candidates: number;
  new_listings: number;
  active: ScrSlot[];
  samples_done: number;
  errors: number;
  last_error: string | null;
  /** Venue clock minus host clock, ms. */
  clock_offset_ms: number | null;
  backoff_until: string | null;
  last_universe: string | null;
  default_fee_bps: number;
}

/** `GET /api/scr/status`. */
export interface ScrStatus {
  run_id: string;
  started_at: string;
  timestamp: string;
  window_s: number;
  quote_usd: number;
  venues: ScrVenueStatus[];
}

// ---------------------------------------------------------------------------
// S6-ARB live arbitrage monitor (`arb_bot`, :8083). Mirrors the `Arb*` DTOs in
// crates/dashboard_api/src/serializers.rs. Edges in bps of the reference mid,
// money USD. Paper / public data only: nothing is traded.
// ---------------------------------------------------------------------------

export interface ArbFee {
  venue: string;
  taker_bps: number;
}

export interface ArbConfig {
  size_usd: number;
  tri_size_usd: number;
  latency_ms: number;
  tick_ms: number;
  haircut_fixed_bps: number;
  haircut_z: number;
  trade_threshold_bps: number;
  zero_fee_threshold_bps: number;
  taker: ArbFee[];
  carry_rt_cost_bps: number;
  carry_hold_days: number;
  carry_leverage: number;
}

export interface ArbBook {
  symbol: string;
  venue: string;
  bid: number | null;
  ask: number | null;
  bid_size: number | null;
  ask_size: number | null;
  spread_bps: number | null;
  age_ms: number | null;
  fresh: boolean;
  updates: number;
  sigma_tick_bps: number;
}

/** `cross` (buy on `buy`, sell on `sell`) or `tri` (cycle on one venue; `symbol` = the cycle). */
export interface ArbRoute {
  kind: "cross" | "tri";
  key: string;
  symbol: string;
  buy: string;
  sell: string;
  raw_top_bps: number | null;
  gross_bps: number | null;
  fees_bps: number;
  haircut_bps: number | null;
  net_bps: number | null;
  zero_fee_bps: number | null;
  exec_usd: number | null;
  ticks: number;
  pos_share_pct: number;
  zero_pos_share_pct: number;
  episodes: number;
  zero_episodes: number;
  usd_per_h: number;
  zero_usd_per_h: number;
  best_net_bps: number | null;
  best_zero_bps: number | null;
  /** ticks per bin of the zero-fee edge; edges in `ArbState.hist_edges` */
  hist: number[];
}

export interface ArbFunding {
  venue: string;
  coin: string;
  predicted_bps: number | null;
  last_bps: number | null;
  interval_h: number;
  predicted_apr_pct: number | null;
  avg7d_apr_pct: number | null;
  avg30d_apr_pct: number | null;
  neg_share_30d_pct: number | null;
  mark: number | null;
  index: number | null;
  basis_bps: number | null;
  next_funding: string | null;
  carry_now_apr_pct: number | null;
  carry_30d_apr_pct: number | null;
  updated: string | null;
  error: string | null;
}

export interface ArbOpp {
  kind: "cross" | "tri";
  key: string;
  fee_case: "retail" | "zero_fee";
  start: string;
  duration_ms: number;
  first_bps: number;
  peak_bps: number;
  notional_usd: number;
}

export interface ArbTrade {
  id: number;
  timestamp: string;
  kind: "cross" | "tri";
  key: string;
  fee_case: "retail" | "zero_fee";
  notional_usd: number;
  signal_gross_bps: number;
  signal_edge_bps: number;
  outcome_gross_bps: number | null;
  outcome_net_bps: number | null;
  pnl_usd: number | null;
  delay_ms: number;
}

export interface ArbTotals {
  trades_retail: number;
  wins_retail: number;
  pnl_retail_usd: number;
  trades_zero: number;
  wins_zero: number;
  pnl_zero_usd: number;
  /** mean (signal gross - outcome gross) of zero-fee would-trades: what latency costs */
  decay_zero_bps: number | null;
}

export interface ArbState {
  run_id: string;
  started_at: string;
  timestamp: string;
  paper: boolean;
  config: ArbConfig;
  books: ArbBook[];
  routes: ArbRoute[];
  funding: ArbFunding[];
  opps: ArbOpp[];
  totals: ArbTotals;
  hist_edges: number[];
}

/** `GET /api/arb/funding_history` */
export interface ArbFundingPrint {
  venue: string;
  coin: string;
  /** Unix seconds. */
  time: number;
  rate_bps: number;
  apr_pct: number;
}

/** `GET /api/arb/basis_history` */
export interface ArbBasisPoint {
  venue: string;
  coin: string;
  /** Unix seconds. */
  time: number;
  basis_bps: number | null;
  predicted_apr_pct: number | null;
}

export type ArbWsMessage =
  | { type: "arb_state"; data: ArbState } // 1 s
  | { type: "arb_trade"; data: ArbTrade }; // on resolution

// ---------------------------------------------------------------------------
// F1 platform data layer (`platform`, :8085, REST + msgpack WS). Mirrors the
// `Pf*` DTOs in crates/dashboard_api/src/serializers.rs. Public market data only.
// Money USD, spreads / fees / funding in bps, times RFC3339; null = no data.
// ---------------------------------------------------------------------------

export type PfClass = "T1" | "T2" | "T3";
export type PfRecordMode = "full" | "bbo" | "off";

/** One catalog instrument (`platform_instruments` row). */
export interface PfInstrument {
  venue: string;
  symbol: string;
  /** spot | perp */
  kind: string;
  base: string;
  quote: string;
  status: string;
  tick_size: string;
  contract_size: string;
  funding_interval_h: number | null;
  /** Per-pair maker fee (Gate, MEXC). */
  maker_fee_bps: number | null;
  vol_24h_usd: number | null;
  median_spread_bps: number | null;
  depth_10bps_usd: number | null;
  depth_50bps_usd: number | null;
  oi_usd: number | null;
  class: PfClass | null;
  record_mode: PfRecordMode;
}

export interface PfVenueCount {
  venue: string;
  instruments: number;
  t1: number;
  t2: number;
  t3: number;
  full: number;
  bbo: number;
  /** Error of the last refresh (previous rows kept). */
  error: string | null;
}

/** `GET /api/pf/catalog?venue=&kind=&class=&mode=&q=&limit=` */
export interface PfCatalog {
  refreshed_at: string | null;
  refresh_min: number;
  venues: PfVenueCount[];
  rows: PfInstrument[];
  /** Rows matching the filter before the limit. */
  total: number;
}

/** Health of one (venue, stream). */
export interface PfStream {
  venue: string;
  stream: string;
  rows_per_min: number;
  last_age_s: number | null;
  gaps: number;
  last_gap: string | null;
  /** Venue clock minus host clock, ms. */
  clock_offset_ms: number | null;
}

export interface PfFunding {
  venue: string;
  symbol: string;
  rate_bps: number | null;
  apr_pct: number | null;
  next_funding: string | null;
  mark: number | null;
  index: number | null;
  basis_bps: number | null;
  oi_usd: number | null;
}

export interface PfLiquidation {
  time: string;
  venue: string;
  symbol: string;
  /** Side of the liquidation ORDER: sell = a long was liquidated. */
  side: "buy" | "sell";
  price: number;
  qty: number;
  usd: number;
}

export interface PfLiqTotal {
  venue: string;
  count: number;
  long_usd: number;
  short_usd: number;
}

export interface PfRecorder {
  db: boolean;
  full_instruments: number;
  bbo_instruments: number;
  events_total: number;
  events_per_s: number;
}

/** `pf_state` (1 Hz) and `GET /api/pf/state`. */
export interface PfState {
  run_id: string;
  started_at: string;
  timestamp: string;
  public_data_only: boolean;
  recorder: PfRecorder;
  streams: PfStream[];
  funding: PfFunding[];
  /** Newest first. */
  liquidations: PfLiquidation[];
  liq_totals: PfLiqTotal[];
}

/** `GET /api/pf/fees`: one tier x symbol group. */
export interface PfFee {
  venue: string;
  tier: string;
  group: string;
  symbols: string[];
  maker_bps: number;
  taker_bps: number;
  requirement: string | null;
  what_if: boolean;
  checked: string;
  source: string;
}

export type PfWsMessage = { type: "pf_state"; data: PfState }; // 1 s

// ---------------------------------------------------------------- terminal (F2, :8086)
// Manual PAPER trading terminal. Mirrors `Tm*` in crates/dashboard_api/src/serializers.rs.

export type TmSide = "BUY" | "SELL";
export type TmOrderKind = "limit" | "market" | "stop_market";
export type TmTif = "gtc" | "ioc" | "post_only";
export type TmOrderStatus = "pending" | "open" | "partially_filled" | "filled" | "cancelled" | "rejected";

export interface TmInstrument {
  symbol: string;
  venue: string;
  base: string;
  quote: string;
  /** Exact grid as decimal strings. */
  tick: string;
  lot: string;
  min_notional: number | null;
  contract_size: number;
  max_leverage: number;
}

export interface TmBook {
  symbol: string;
  ts: number;
  /** [price, size], bids descending. */
  bids: [number, number][];
  /** [price, size], asks ascending. */
  asks: [number, number][];
}

/** Deep-book ladder frame (F2-06): `[price, size, since_ms]` rows at `bucket`
 * = `step` x tick. `full` replaces the client copy; otherwise rows are changes
 * and `size` 0 removes the row. `synced` false = resyncing (use `tm_book`). */
export interface TmDepth {
  symbol: string;
  ts: number;
  step: number;
  bucket: number;
  full: boolean;
  synced: boolean;
  bids: [number, number, number][];
  asks: [number, number, number][];
}

export interface TmTrade {
  ts: number;
  price: number;
  qty: number;
  /** Aggressor side. */
  side: TmSide;
  liq: boolean;
}

/** One candle of GET /api/tm/klines (venue public klines). */
export interface TmKline {
  /** Open time, ms. */
  t: number;
  o: number;
  h: number;
  l: number;
  c: number;
  v: number;
}

/** One cluster-search hit (F2-11). */
export interface TmCluster {
  t: number;
  o: number;
  c: number;
  v: number;
  d: number;
}

export interface TmClusters {
  symbol: string;
  bar: string;
  days: number;
  metric: string;
  top: number;
  threshold: number;
  scanned: number;
  hits: TmCluster[];
}

/** One density row (F2-07). */
export interface TmDensLvl {
  p: number;
  s: number;
  bid: boolean;
  huge: boolean;
  since: number;
  touches: number;
}

/** Densities on the ladder, 2 Hz (F2-07). */
export interface TmDensity {
  symbol: string;
  ts: number;
  step: number;
  mode: string;
  big: number;
  huge: number;
  median: number;
  vol_min: number;
  levels: TmDensLvl[];
}

/** Iceberg suspect at an exact price (F2-07). */
export interface TmIceberg {
  symbol: string;
  ts: number;
  p: number;
  bid: boolean;
  traded: number;
  shown: number;
  refills: number;
}

/** One price cell of a footprint bar / profile (F2-08). */
export interface TmFpCell {
  /** Bucket price (lower edge). */
  p: number;
  /** Sell-aggressor volume (on the bid). */
  b: number;
  /** Buy-aggressor volume (on the ask). */
  a: number;
  /** Imbalance: 1 buy, -1 sell, 2 / -2 stacked buy / sell, 0 none. */
  imb: number;
}

export interface TmFpBar {
  t: number;
  te: number;
  o: number;
  h: number;
  l: number;
  c: number;
  v: number;
  d: number;
  cvd: number;
  /** Open interest at the bar's close, when known. */
  oi: number | null;
  n: number;
  poc: number;
  va_lo: number;
  va_hi: number;
  cells: TmFpCell[];
}

export interface TmFootprint {
  symbol: string;
  bar: string;
  step: number;
  from: number;
  to: number;
  prints: number;
  source: string;
  bars: TmFpBar[];
}

export interface TmProfile {
  symbol: string;
  step: number;
  from: number;
  to: number;
  prints: number;
  source: string;
  v: number;
  d: number;
  poc: number;
  va_lo: number;
  va_hi: number;
  levels: TmFpCell[];
}

export interface TmTrades {
  symbol: string;
  trades: TmTrade[];
}

export interface TmMarket {
  symbol: string;
  ts: number;
  mark: number | null;
  index: number | null;
  funding_rate: number | null;
  next_funding: number | null;
  oi: number | null;
  last: number | null;
}

export interface TmOrder {
  client_id: string;
  symbol: string;
  side: TmSide;
  kind: TmOrderKind;
  price: number | null;
  trigger: number | null;
  qty: number;
  filled: number;
  avg_price: number | null;
  status: TmOrderStatus;
  tif: TmTif;
  reduce_only: boolean;
  queue_ahead: number | null;
  reason: string | null;
  created: number;
  updated: number;
}

export interface TmPosition {
  symbol: string;
  /** Signed: > 0 long. */
  qty: number;
  avg_entry: number;
  mark: number | null;
  unrealized: number;
  realized: number;
  fees: number;
  funding: number;
  notional: number;
}

export interface TmLock {
  at: number;
  reason: string;
  until: number;
}

export interface TmAccount {
  account: string;
  deposit: number;
  fee_tier: string;
  balance: number;
  unrealized: number;
  equity: number;
  day: string;
  day_start_equity: number;
  daily_pnl: number;
  daily_loss_limit: number;
  /** Configured daily profit lock (quote), else null. */
  daily_profit_lock: number | null;
  lock: TmLock | null;
  killed: boolean;
  positions: TmPosition[];
  open_orders: TmOrder[];
  watched: string[];
}

export interface TmExec {
  ts: number;
  client_id: string;
  symbol: string;
  side: TmSide;
  kind: "ack" | "reject" | "fill" | "cancelled" | "triggered";
  price: number | null;
  qty: number | null;
  role: "maker" | "taker" | null;
  fee: number | null;
  remaining: number | null;
  reason: string | null;
}

export interface TmFill {
  ts: number;
  client_id: string;
  symbol: string;
  side: TmSide;
  price: number;
  qty: number;
  role: "maker" | "taker";
  fee: number;
}

export interface TmOrderResult {
  ok: boolean;
  reason: string | null;
  replayed: boolean;
  order: TmOrder | null;
  events: TmExec[];
}

/** Round trip built from paper fills (F2-14 / F2-15). */
export interface TmRoundTrip {
  id: string;
  symbol: string;
  long: boolean;
  open_ts: number;
  close_ts: number | null;
  max_qty: number;
  entry_qty: number;
  exit_qty: number;
  entry_avg: number;
  exit_avg: number;
  gross: number;
  fees: number;
  net: number;
  fills: number;
  contract_size: number;
}

export type TmSetupTag = "density_bounce" | "breakout" | "false_breakout" | "cvd_divergence" | "other" | "";

/** Journal note on a round trip (F2-15). */
export interface TmJournalNote {
  trip_id: string;
  tag: TmSetupTag;
  notes: string;
  if_then: string;
  better: string;
  emotion: string;
  risk: number | null;
  snapshot_url: string;
  updated_at: number;
}

/** Journal row: trip, excursions from recorded trades, R multiple, note (F2-15). */
export interface TmJournalRow {
  trip: TmRoundTrip;
  mae: number | null;
  mfe: number | null;
  r: number | null;
  note: TmJournalNote | null;
}

/** Closed-trip stats of the UTC day (F2-14). */
export interface TmDayStats {
  day: string;
  trades: number;
  wins: number;
  losses: number;
  win_rate: number | null;
  gross: number;
  fees: number;
  net: number;
  max_dd: number;
  best: number;
  worst: number;
}

export interface TmUnlock {
  trade_token: string;
  expires_at: number;
}

/** Saved terminal setting (F2-12): named layout or per-symbol settings; `body` is UI-owned JSON. */
export interface TmSetting<B = unknown> {
  name: string;
  body: B;
  updated_at: number;
}

export type TmWsMessage =
  | { type: "tm_book"; data: TmBook } // per book update (~10 Hz)
  | { type: "tm_depth"; data: TmDepth } // deep book, delta frames <= 20 Hz
  | { type: "tm_density"; data: TmDensity } // densities, 2 Hz (F2-07)
  | { type: "tm_iceberg"; data: TmIceberg } // iceberg suspect (F2-07)
  | { type: "tm_trades"; data: TmTrades } // 50 ms batches
  | { type: "tm_market"; data: TmMarket } // 1 s
  | { type: "tm_account"; data: TmAccount } // on change + 1 s
  | { type: "tm_exec"; data: TmExec }; // per execution event
