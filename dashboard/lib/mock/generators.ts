/**
 * Pure data-generation helpers for the mock WS server (ADR-009).
 * Stateful generator class that produces realistic-looking MM bot
 * telemetry: random-walk ETH/USDC price, Poisson trade arrivals,
 * simulated fills, regime switches, signals, orderbook, health, pnl, alerts.
 *
 * No I/O here — lib/mock/server.ts owns the timers and msgpack encoding.
 */

import type {
  AggregatedLevel,
  AggregatedOrderbook,
  AlertData,
  AlertKind,
  AlertSeverity,
  ComponentHealth,
  ErrorRateBucket,
  Fill,
  HealthData,
  PerExchangeStat,
  PhaseSpacePoint,
  PnLState,
  PositionState,
  Quote,
  Regime,
  RegimeState,
  ResourceUsage,
  SignalState,
  Side,
  TickData,
  Trade,
  Venue,
  VenueHealth,
} from "@/types";

const VENUES: Venue[] = ["Binance", "Coinbase", "Kraken"];

function randn(): number {
  // Box-Muller
  let u = 0;
  let v = 0;
  while (u === 0) u = Math.random();
  while (v === 0) v = Math.random();
  return Math.sqrt(-2.0 * Math.log(u)) * Math.cos(2.0 * Math.PI * v);
}

function poisson(lambda: number): number {
  // Knuth's algorithm — fine for small lambda used here
  const L = Math.exp(-lambda);
  let k = 0;
  let p = 1;
  do {
    k++;
    p *= Math.random();
  } while (p > L);
  return k - 1;
}

function uuid(): string {
  return "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".replace(/[xy]/g, (c) => {
    const r = (Math.random() * 16) | 0;
    const v = c === "x" ? r : (r & 0x3) | 0x8;
    return v.toString(16);
  });
}

function clamp(v: number, lo: number, hi: number): number {
  return Math.min(hi, Math.max(lo, v));
}

function round2(v: number): number {
  return Math.round(v * 100) / 100;
}

function round4(v: number): number {
  return Math.round(v * 10000) / 10000;
}

// ---------------------------------------------------------------------------
// MockEngine — owns all evolving state
// ---------------------------------------------------------------------------

export class MockEngine {
  // price state
  mid = 2979.2;
  private volAnnualized = 0.45; // 45% annualized vol baseline

  // signal state (smoothed random walks bounded to ranges)
  ofi = -0.21;
  momentum = 0.34;
  volAccel = 0.12;
  cumDelta = -6810; // ETH cumulative delta over 3m window
  spreadBps = 17.0;

  // regime
  regime: Regime = "Ranging";
  regimeConfidence = 0.64;
  regimeTimer = 0;

  // position / pnl
  netEth = -0.847;
  readonly maxEth = 2.0;
  avgEntry = 2979.2;
  realizedPnl = 152.43;
  feesPaid = 18.74;
  fillsToday = 847;
  winCount = 460;
  startTime = Date.now();

  // equity curve (lightweight-charts wants unix seconds, ascending, unique)
  equityCurve: { time: number; value: number }[] = [];

  // tape ring buffer (for tick batching)
  private tapeBuffer: Trade[] = [];

  // quote state per venue
  quotes: Record<Venue, Quote>;

  // alert id counter
  private alertSeq = 0;

  constructor() {
    const now = Math.floor(Date.now() / 1000);
    let eq = 0;
    for (let i = 60; i >= 0; i--) {
      eq += randn() * 0.8;
      this.equityCurve.push({ time: now - i * 30, value: round2(eq) });
    }

    this.quotes = {
      Binance: this.makeQuote("Binance"),
      Coinbase: this.makeQuote("Coinbase"),
      Kraken: this.makeQuote("Kraken"),
    };
  }

  private makeQuote(venue: Venue): Quote {
    const spread = this.spreadBps;
    const skew = this.inventorySkewBps();
    const half = (this.mid * spread) / 10000 / 2;
    const skewAdj = (this.mid * skew) / 10000;
    const bid = round2(this.mid - half - skewAdj);
    const ask = round2(this.mid + half - skewAdj);
    return {
      venue,
      bid,
      ask,
      bid_size: 0.15,
      ask_size: 0.15,
      skew_bps: round2(skew),
      mid: round2(this.mid),
      spread_bps: round2(spread),
      bid_status: "ACK",
      ask_status: "ACK",
      bid_age_ms: Math.floor(Math.random() * 200) + 20,
      ask_age_ms: Math.floor(Math.random() * 200) + 20,
      last_refresh_ms: Math.floor(Math.random() * 60) + 10,
      stale: false,
      timestamp: new Date().toISOString(),
    };
  }

  private inventorySkewBps(): number {
    return (this.netEth / this.maxEth) * 25;
  }

  /** Advance the mid price one step via random walk. Called at tick cadence (250ms). */
  private stepPrice() {
    // 45% annualized vol -> per-250ms step sigma
    const dt = 0.25 / (365 * 24 * 60 * 60);
    const sigma = this.mid * this.volAnnualized * Math.sqrt(dt);
    this.mid += randn() * sigma;
    this.mid = clamp(this.mid, 2900, 3060);

    // vol accel drifts slowly
    this.volAccel = clamp(this.volAccel + randn() * 0.01, -0.5, 0.5);
    this.volAnnualized = clamp(this.volAnnualized + this.volAccel * 0.002, 0.15, 0.95);
  }

  /** Generate trades for one 250ms tick using Poisson arrivals. */
  private generateTrades(): Trade[] {
    const lambda = 1.8; // avg trades per 250ms tick
    const n = poisson(lambda);
    const trades: Trade[] = [];
    for (let i = 0; i < n; i++) {
      const venue = VENUES[Math.floor(Math.random() * VENUES.length)];
      // momentum biases buy/sell aggressor probability
      const buyProb = 0.5 + this.momentum * 0.25;
      const side: Side = Math.random() < buyProb ? "Buy" : "Sell";

      // size: log-normal, occasional large prints
      let size = Math.exp(randn() * 0.9 - 1.2); // median ~0.3 ETH
      if (Math.random() < 0.01) {
        size = 10 + Math.random() * 90; // large print 10-100 ETH
      }
      size = Math.max(0.0001, round4(size));

      const priceJitter = (Math.random() - 0.5) * 0.4;
      const price = round2(this.mid + (side === "Buy" ? Math.abs(priceJitter) : -Math.abs(priceJitter)));

      // cum delta update
      this.cumDelta += side === "Buy" ? size : -size;

      const trade: Trade = {
        trade_id: uuid(),
        venue,
        side,
        size,
        price,
        timestamp: new Date().toISOString(),
        is_our_fill: false,
      };
      trades.push(trade);
      this.tapeBuffer.push(trade);
    }
    if (this.tapeBuffer.length > 200) {
      this.tapeBuffer = this.tapeBuffer.slice(-200);
    }
    return trades;
  }

  /** §10.1 tick message — 250ms cadence. */
  nextTick(): TickData {
    this.stepPrice();
    const trades = this.generateTrades();

    const half = (this.mid * this.spreadBps) / 10000 / 2;
    const skewAdj = (this.mid * this.inventorySkewBps()) / 10000;

    const now = Math.floor(Date.now() / 1000);
    const series = this.equityCurve.slice(-180).map((p) => ({ time: p.time, value: p.value }));
    // reuse equity series shape for cum delta sparkline window
    const cumDeltaSeries = series.map((p, i) => ({
      time: now - (series.length - i),
      value: round2(this.cumDelta + randn() * 50 * (i / series.length)),
    }));

    const volBand = this.mid * (this.volAnnualized / 100) * 8;

    return {
      trades,
      mid: round2(this.mid),
      bot_bid: round2(this.mid - half - skewAdj),
      bot_ask: round2(this.mid + half - skewAdj),
      cum_delta: round2(this.cumDelta),
      cum_delta_series: cumDeltaSeries,
      vol_band_upper: round2(this.mid + volBand),
      vol_band_lower: round2(this.mid - volBand),
      timestamp: new Date().toISOString(),
    };
  }

  /** §10.1 orderbook message — 100ms cadence, aggregated across venues. */
  nextOrderbook(): AggregatedOrderbook {
    const levels = 10;
    const tick = 0.1;
    const bids: AggregatedLevel[] = [];
    const asks: AggregatedLevel[] = [];

    for (let i = 0; i < levels; i++) {
      const bidPrice = round2(this.mid - this.spreadBps / 2 / 100 - i * tick);
      const askPrice = round2(this.mid + this.spreadBps / 2 / 100 + i * tick);
      const depthDecay = Math.exp(-i * 0.15);
      const binance = round2((5 + Math.random() * 30) * depthDecay);
      const coinbase = round2((3 + Math.random() * 20) * depthDecay);
      const kraken = round2((2 + Math.random() * 12) * depthDecay);
      bids.push({ price: bidPrice, total: round2(binance + coinbase + kraken), binance, coinbase, kraken });

      const aBinance = round2((5 + Math.random() * 30) * depthDecay);
      const aCoinbase = round2((3 + Math.random() * 20) * depthDecay);
      const aKraken = round2((2 + Math.random() * 12) * depthDecay);
      asks.push({ price: askPrice, total: round2(aBinance + aCoinbase + aKraken), binance: aBinance, coinbase: aCoinbase, kraken: aKraken });
    }

    const bidDepth = bids.reduce((s, l) => s + l.total, 0);
    const askDepth = asks.reduce((s, l) => s + l.total, 0);
    this.ofi = clamp((bidDepth - askDepth) / (bidDepth + askDepth), -1, 1);

    return {
      bids,
      asks,
      imbalance: round4(this.ofi),
      our_bid: this.quotes.Binance.bid,
      our_ask: this.quotes.Binance.ask,
      timestamp: new Date().toISOString(),
    };
  }

  /** §10.1 signal message — 1s cadence. */
  nextSignal(): SignalState {
    this.momentum = clamp(this.momentum + randn() * 0.05, -1, 1);
    return {
      cum_delta: round2(this.cumDelta),
      ofi: round4(this.ofi),
      momentum: round4(this.momentum),
      vol_accel: round4(this.volAccel),
      spread_bps: round2(this.spreadBps),
      regime_confidence: round4(this.regimeConfidence),
      timestamp: new Date().toISOString(),
    };
  }

  /** Regime classifier — occasionally switches per rule thresholds (§5.3). */
  nextRegime(): RegimeState | null {
    this.regimeTimer++;
    // re-evaluate every ~8s
    if (this.regimeTimer % 8 !== 0) return null;

    let regime: Regime = "Ranging";
    if (this.volAnnualized > 0.8) regime = "Chaotic";
    else if (Math.abs(this.momentum) > 0.7) regime = "Trending";

    const changed = regime !== this.regime;
    this.regime = regime;

    // confidence: heuristic distance from threshold normalized to [0.5, 1.0]
    let confidence: number;
    if (regime === "Chaotic") {
      confidence = clamp(0.5 + (this.volAnnualized - 0.8) * 2.5, 0.5, 1.0);
    } else if (regime === "Trending") {
      confidence = clamp(0.5 + (Math.abs(this.momentum) - 0.7) * 1.67, 0.5, 1.0);
    } else {
      confidence = clamp(0.5 + (1 - Math.abs(this.momentum) / 0.7) * 0.5, 0.5, 1.0);
    }
    this.regimeConfidence = confidence;

    const spreadMult = regime === "Chaotic" ? 1.8 : regime === "Trending" ? 1.3 : 1.0;
    const sizeMult = regime === "Chaotic" ? 0.5 : regime === "Trending" ? 0.8 : 1.0;
    this.spreadBps = round2(17.0 * spreadMult);

    let rangingP = 0.64;
    let trendingP = 0.08;
    let chaoticP = 0.28;
    if (regime === "Trending") {
      trendingP = confidence;
      rangingP = (1 - confidence) * 0.7;
      chaoticP = 1 - trendingP - rangingP;
    } else if (regime === "Chaotic") {
      chaoticP = confidence;
      rangingP = (1 - confidence) * 0.6;
      trendingP = 1 - chaoticP - rangingP;
    } else {
      rangingP = confidence;
      trendingP = (1 - confidence) * 0.4;
      chaoticP = 1 - rangingP - trendingP;
    }

    if (changed) {
      this.alertSeq++;
    }

    return {
      regime,
      confidence: round4(confidence),
      spread_mult: spreadMult,
      size_mult: sizeMult,
      ranging_prob: round4(rangingP),
      trending_prob: round4(trendingP),
      chaotic_prob: round4(chaoticP),
      interval_ms: 500,
      quote_mode: regime === "Chaotic" ? "DEFENSIVE" : "NORMAL",
      timestamp: new Date().toISOString(),
    };
  }

  /** §10.1 quote message — emitted on requote (500ms cycle). */
  nextQuotes(): Quote[] {
    const out: Quote[] = [];
    for (const venue of VENUES) {
      const q = this.makeQuote(venue);
      // small chance of stale flag for visual testing
      q.stale = Math.random() < 0.01;
      this.quotes[venue] = q;
      out.push(q);
    }
    return out;
  }

  /** Occasionally produce a paper fill from the resting quotes (drives Fills Feed / PnL). */
  maybeFill(): Fill | null {
    if (Math.random() > 0.18) return null; // ~tunable fill frequency

    const venue = VENUES[Math.floor(Math.random() * VENUES.length)];
    const side: Side = Math.random() < 0.5 ? "Buy" : "Sell";
    const quote = this.quotes[venue];
    const price = side === "Buy" ? quote.bid : quote.ask;
    const size = round4(Math.max(0.0001, Math.exp(randn() * 0.4 - 0.6)));

    const makerFeeBps: Record<Venue, number> = { Binance: 0, Coinbase: 0.4, Kraken: 1.6 };
    const fee = round4((size * price * makerFeeBps[venue]) / 10000);

    // position update
    const signedSize = side === "Buy" ? size : -size;
    this.netEth = round4(this.netEth + signedSize);
    this.netEth = clamp(this.netEth, -this.maxEth * 1.1, this.maxEth * 1.1);

    // simple pnl: spread capture approximation
    const spreadCapture = (Math.abs(price - quote.mid) * size) - fee;
    this.realizedPnl = round2(this.realizedPnl + spreadCapture);
    this.feesPaid = round2(this.feesPaid + fee);
    this.fillsToday += 1;
    if (spreadCapture > 0) this.winCount += 1;

    return {
      fill_id: uuid(),
      venue,
      side,
      size,
      price,
      fee,
      pnl: round2(spreadCapture),
      order_id: uuid(),
      timestamp: new Date().toISOString(),
    };
  }

  /** §10.1 pnl message — 1s cadence. */
  nextPnl(): PnLState {
    const unrealizedMid = round2(this.netEth * (this.mid - this.avgEntry));
    const net = round2(this.realizedPnl + unrealizedMid - this.feesPaid);
    const spreadCapture = round2(this.realizedPnl * 1.08);
    const inventoryRisk = round2(unrealizedMid * 0.5 - 6);
    const adverseSelection = round2(net - spreadCapture + this.feesPaid - inventoryRisk - 2.74);

    const now = Math.floor(Date.now() / 1000);
    const last = this.equityCurve[this.equityCurve.length - 1];
    if (!last || now - last.time >= 30) {
      this.equityCurve.push({ time: now, value: net });
      if (this.equityCurve.length > 400) this.equityCurve.shift();
    } else {
      last.value = net;
    }

    return {
      realized: this.realizedPnl,
      unrealized_mid: unrealizedMid,
      fees_paid: -this.feesPaid,
      net,
      spread_capture: spreadCapture,
      inventory_risk: inventoryRisk,
      adverse_selection: adverseSelection,
      equity_curve: this.equityCurve.slice(-180),
      timestamp: new Date().toISOString(),
    };
  }

  /** §10.1 position message — emitted on change. */
  nextPosition(): PositionState {
    const utilization = Math.abs(this.netEth / this.maxEth) * 100;
    const side = this.netEth > 0.01 ? "LONG" : this.netEth < -0.01 ? "SHORT" : "FLAT";
    return {
      net_eth: round4(this.netEth),
      net_usd: round2(this.netEth * this.mid),
      avg_entry: round2(this.avgEntry),
      max_allowed_eth: this.maxEth,
      utilization_pct: round2(utilization),
      drawdown_pct: 0.012,
      inventory_skew_bps: round2(this.inventorySkewBps()),
      side,
      delta_1pct: round2(this.netEth * this.mid * 0.01),
      gamma_1pct: 0.0008,
      vega_1pct: round2(-0.32),
      theta_1d: round2(0.18),
      hedge_ratio: round2(this.netEth / this.maxEth * 0.5),
      realized_vol_1h: round2(this.volAnnualized * 100),
      timestamp: new Date().toISOString(),
    };
  }

  /** Phase space point (Panel 1.9), 1s cadence. */
  nextPhaseSpace(): PhaseSpacePoint {
    return {
      imbalance: round4(this.ofi),
      momentum: round4(this.momentum),
      spread_bps: round2(this.spreadBps),
      regime: this.regime,
      timestamp: new Date().toISOString(),
    };
  }

  /** Per-exchange stats (Panel 1.13), 1s cadence. */
  nextPerExchange(): PerExchangeStat[] {
    const baseLatency: Record<Venue, number> = { Binance: 4, Coinbase: 11, Kraken: 18 };
    const fees: Record<Venue, number> = { Binance: 1.2, Coinbase: 2.1, Kraken: 0.44 };
    return VENUES.map((venue) => ({
      venue,
      latency_ms: round2(baseLatency[venue] + randn() * 1.5),
      fill_rate_pct: round2(30 + Math.random() * 25),
      cancel_rate_pct: round2(88 + Math.random() * 6),
      fees_today: fees[venue],
      status: "OK" as const,
    }));
  }

  /** §10.1 alert message — emitted on notable events. */
  maybeAlert(): AlertData | null {
    if (Math.random() > 0.04) return null;

    const pool: { severity: AlertSeverity; kind: AlertKind; venue: Venue | null; message: string }[] = [
      { severity: "INFO", kind: "System", venue: null, message: `Regime -> ${this.regime}, spread mult ${(this.spreadBps / 17).toFixed(1)}x` },
      { severity: "WARNING", kind: "RiskWarning", venue: null, message: `Inventory ${this.netEth < 0 ? "SHORT" : "LONG"} >25%, ask skew ${round2(this.inventorySkewBps())}bps` },
      { severity: "INFO", kind: "System", venue: "Coinbase", message: "Quote refresh cycle completed in 43ms" },
      { severity: "WARNING", kind: "VenueError", venue: "Binance", message: "Binance latency spike 180ms, routing paused" },
      { severity: "INFO", kind: "Reconciliation", venue: null, message: "Reconciler: 0 orphan orders detected" },
      { severity: "ERROR", kind: "StaleData", venue: "Kraken", message: "Kraken orderbook stale >500ms, quoting paused" },
    ];
    const pick = pool[Math.floor(Math.random() * pool.length)];
    this.alertSeq++;
    return {
      id: `alert-${this.alertSeq}-${Date.now()}`,
      ...pick,
      timestamp: new Date().toISOString(),
    };
  }

  /** §10.1 health message — 5s cadence (Page 6). */
  nextHealth(): HealthData {
    const uptimeS = Math.floor((Date.now() - this.startTime) / 1000) + 4 * 3600 + 23 * 60;

    const components: ComponentHealth[] = [
      { name: "Bot Process", status: "OK", detail: `Uptime: ${formatUptime(uptimeS)}` },
      { name: "Binance WS", status: "OK", detail: "Latency: 4ms", latency_ms: 4 },
      { name: "Coinbase WS", status: "OK", detail: "Latency: 11ms", latency_ms: 11 },
      { name: "Kraken WS", status: "OK", detail: "Latency: 18ms", latency_ms: 18 },
      { name: "TimescaleDB", status: "OK", detail: "Query: 2ms, Disk: 45%" },
      { name: "Redis", status: "OK", detail: "Memory: 128/512MB" },
      { name: "Dashboard API", status: "OK", detail: "Clients: 1" },
    ];

    const venues: VenueHealth[] = [
      { venue: "Binance", status: "OK", latency_ms: round2(4 + randn()), update_rate_hz: round2(9 + Math.random()), gap_events_1h: 0 },
      { venue: "Coinbase", status: "OK", latency_ms: round2(11 + randn()), update_rate_hz: round2(8 + Math.random()), gap_events_1h: 0 },
      { venue: "Kraken", status: "OK", latency_ms: round2(18 + randn()), update_rate_hz: round2(7 + Math.random()), gap_events_1h: 1 },
    ];

    const now = new Date();
    const latencyHistory: HealthData["latency_history"] = [];
    for (let i = 23; i >= 0; i--) {
      const t = new Date(now.getTime() - i * 3600 * 1000);
      latencyHistory.push({
        timestamp: t.toISOString(),
        binance_ms: round2(4 + Math.random() * 6),
        coinbase_ms: round2(11 + Math.random() * 8),
        kraken_ms: round2(18 + Math.random() * 10),
      });
    }

    const resources: ResourceUsage = {
      cpu_pct: round2(8 + Math.random() * 12),
      mem_mb: round2(140 + Math.random() * 30),
      mem_max_mb: 256,
      net_kbps: round2(40 + Math.random() * 60),
      db_queue_depth: Math.floor(Math.random() * 4),
      redis_lag_ms: round2(Math.random() * 5),
    };

    const resourceHistory: HealthData["resource_history"] = [];
    for (let i = 59; i >= 0; i--) {
      const t = new Date(now.getTime() - i * 60 * 1000);
      resourceHistory.push({
        timestamp: t.toISOString(),
        resources: {
          cpu_pct: round2(8 + Math.random() * 12),
          mem_mb: round2(140 + Math.random() * 30),
          mem_max_mb: 256,
          net_kbps: round2(40 + Math.random() * 60),
          db_queue_depth: Math.floor(Math.random() * 4),
          redis_lag_ms: round2(Math.random() * 5),
        },
      });
    }

    const errorRates: ErrorRateBucket[] = [];
    for (let h = 0; h < 24; h++) {
      errorRates.push({
        hour: h,
        venue_error: Math.floor(Math.random() * 3),
        stale_data: Math.floor(Math.random() * 2),
        reconciliation: 0,
        risk_warning: Math.floor(Math.random() * 4),
      });
    }

    return {
      components,
      venues,
      latency_history: latencyHistory,
      resources,
      resource_history: resourceHistory,
      error_rates: errorRates,
      uptime_s: uptimeS,
      symbol: "ETH/USDT",
      timestamp: new Date().toISOString(),
    };
  }

  winRate(): number {
    return this.fillsToday > 0 ? round2((this.winCount / this.fillsToday) * 100) : 0;
  }
}

function formatUptime(seconds: number): string {
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  return `${h}h ${m}m`;
}
