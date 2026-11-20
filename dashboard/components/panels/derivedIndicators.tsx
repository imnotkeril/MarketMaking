/**
 * Derived microstructure indicators — each a thin wrapper over TvSeriesChart so
 * every metric is its own TradingView-style widget. All compute from existing
 * live stores (no extra feeds):
 *   - Print Speed: trade prints / second (tape velocity).
 *   - Order Book Imbalance: (Vbid − Vask)/(Vbid + Vask) over top-N levels — the
 *     strongest 1–5s-ahead predictor for an MM.
 *   - Trade Sign Imbalance: (buyVol − sellVol)/totalVol over a rolling window
 *     (VPIN-like aggression gauge).
 *   - Net Position: current inventory — the skew basis (Avellaneda–Stoikov).
 *   - SignalChart: a single signalStore field, used to split the old combined
 *     "Signal Charts" selector into separate widgets.
 */
"use client";

import { useCallback } from "react";
import { TvSeriesChart } from "@/components/charts/TvSeriesChart";
import { COLORS } from "@/components/charts/chartTheme";
import { useMarketStore } from "@/stores/marketStore";
import { usePositionStore } from "@/stores/positionStore";
import { useSignalStore } from "@/stores/signalStore";
import { fmtNum } from "@/lib/utils";
import type { SignalState } from "@/types";

const OBI_LEVELS = 10;
const TRADE_SIGN_WINDOW_MS = 5000;

// --- stable sample functions (read getState, no closure deps) ---------------

function samplePrintSpeed(): number | null {
  const tape = useMarketStore.getState().tape;
  const now = Date.now();
  let count = 0;
  for (const t of tape) {
    if (now - new Date(t.timestamp).getTime() <= 1000) count++;
  }
  return count;
}

function sampleObi(): number | null {
  const ob = useMarketStore.getState().orderbook;
  if (!ob) return null;
  let bidV = 0;
  let askV = 0;
  for (let i = 0; i < Math.min(OBI_LEVELS, ob.bids.length); i++) bidV += ob.bids[i].total;
  for (let i = 0; i < Math.min(OBI_LEVELS, ob.asks.length); i++) askV += ob.asks[i].total;
  const denom = bidV + askV;
  return denom > 0 ? (bidV - askV) / denom : 0;
}

function sampleTradeSign(): number | null {
  const tape = useMarketStore.getState().tape;
  const now = Date.now();
  let buy = 0;
  let total = 0;
  for (const t of tape) {
    if (now - new Date(t.timestamp).getTime() > TRADE_SIGN_WINDOW_MS) continue;
    const n = t.size * t.price;
    total += n;
    if (t.side === "Buy") buy += n;
  }
  return total > 0 ? (2 * buy) / total - 1 : 0; // [-1,1]
}

function sampleNetPosition(): number | null {
  return usePositionStore.getState().current?.net_eth ?? null;
}

// --- widgets ----------------------------------------------------------------

export function PrintSpeed() {
  return (
    <TvSeriesChart
      title="Print Speed"
      color={COLORS.info}
      sample={samplePrintSpeed}
      format={(v) => `${v.toFixed(0)}/s`}
      footer="Trade prints per second (tape velocity)"
    />
  );
}

export function OrderBookImbalance() {
  return (
    <TvSeriesChart
      title="Order Book Imbalance"
      signed
      sample={sampleObi}
      format={(v) => `${v >= 0 ? "+" : ""}${fmtNum(v, 2)}`}
      footer={`(Vbid − Vask)/(Vbid + Vask), top ${OBI_LEVELS} · >0 bid-heavy`}
    />
  );
}

export function TradeSignImbalance() {
  return (
    <TvSeriesChart
      title="Trade Sign Imbalance"
      signed
      sample={sampleTradeSign}
      format={(v) => `${v >= 0 ? "+" : ""}${fmtNum(v, 2)}`}
      footer="(buy − sell)/total notional, 5s · >0 buyers aggressing"
    />
  );
}

export function NetPosition() {
  return (
    <TvSeriesChart
      title="Net Position"
      signed
      sample={sampleNetPosition}
      format={(v) => `${v >= 0 ? "+" : ""}${fmtNum(v, 3)}`}
      footer="Inventory — skew basis (long > 0 / short < 0)"
    />
  );
}

const SIGNAL_META: Record<string, { title: string; signed: boolean; color: string; format: (v: number) => string }> = {
  ofi: { title: "OFI", signed: true, color: COLORS.buy, format: (v) => fmtNum(v, 2) },
  momentum: { title: "Momentum", signed: true, color: COLORS.buy, format: (v) => fmtNum(v, 2) },
  spread_bps: { title: "Spread (bps)", signed: false, color: COLORS.warn, format: (v) => `${fmtNum(v, 1)}b` },
  vol_accel: { title: "Vol Acceleration", signed: true, color: COLORS.info, format: (v) => fmtNum(v, 3) },
  regime_confidence: { title: "Regime Confidence", signed: false, color: "#ffffff", format: (v) => fmtNum(v, 2) },
};

export function SignalChart({ signalKey }: { signalKey: keyof SignalState }) {
  const meta = SIGNAL_META[signalKey as string];
  const sample = useCallback(() => {
    const v = useSignalStore.getState().current?.[signalKey];
    return typeof v === "number" ? v : null;
  }, [signalKey]);
  return <TvSeriesChart title={meta.title} signed={meta.signed} color={meta.color} sample={sample} format={meta.format} />;
}
