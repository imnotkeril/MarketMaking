/**
 * Indicator registry — the single source of truth for the composite "Indicators"
 * widget (and reusable elsewhere). Each entry knows how to sample its current
 * value from the live stores, plus how to render (signed = green/red baseline,
 * else colored line) and format. Adding an indicator here makes it available in
 * the Indicators widget's toggle menu automatically.
 */
import { COLORS } from "@/components/charts/chartTheme";
import { useMarketStore } from "@/stores/marketStore";
import { useSignalStore } from "@/stores/signalStore";
import { usePositionStore } from "@/stores/positionStore";

export interface IndicatorDef {
  key: string;
  title: string;
  signed: boolean;
  color: string;
  format: (v: number) => string;
  sample: () => number | null;
  /** Optional historical series (unix seconds) for backfill on mount. */
  history?: () => { time: number; value: number }[];
}

/** Build a backfill series from the seeded signal history for a stored field. */
function sigHistory(key: "cum_delta" | "ofi" | "momentum" | "spread_bps" | "vol_accel" | "regime_confidence") {
  return () => {
    const h = useSignalStore.getState().history;
    const bySec = new Map<number, number>();
    for (const s of h) {
      const v = s[key];
      if (typeof v === "number") bySec.set(Math.floor(new Date(s.timestamp).getTime() / 1000), v);
    }
    return Array.from(bySec.keys())
      .sort((a, b) => a - b)
      .map((t) => ({ time: t, value: bySec.get(t)! }));
  };
}

const f2 = (v: number) => v.toFixed(2);
const f3 = (v: number) => v.toFixed(3);

const OBI_LEVELS = 10;
const TRADE_SIGN_WINDOW_MS = 5000;

function sig(key: "ofi" | "momentum" | "spread_bps" | "vol_accel" | "regime_confidence"): number | null {
  const v = useSignalStore.getState().current?.[key];
  return typeof v === "number" ? v : null;
}

function printSpeed(): number | null {
  const tape = useMarketStore.getState().tape;
  const now = Date.now();
  let c = 0;
  for (const t of tape) if (now - new Date(t.timestamp).getTime() <= 1000) c++;
  return c;
}

function obi(): number | null {
  const ob = useMarketStore.getState().orderbook;
  if (!ob) return null;
  let b = 0;
  let a = 0;
  for (let i = 0; i < Math.min(OBI_LEVELS, ob.bids.length); i++) b += ob.bids[i].total;
  for (let i = 0; i < Math.min(OBI_LEVELS, ob.asks.length); i++) a += ob.asks[i].total;
  return b + a > 0 ? (b - a) / (b + a) : 0;
}

function tradeSign(): number | null {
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
  return total > 0 ? (2 * buy) / total - 1 : 0;
}

function netPos(): number | null {
  return usePositionStore.getState().current?.net_eth ?? null;
}

export const INDICATORS: IndicatorDef[] = [
  { key: "obi", title: "Order Book Imbalance", signed: true, color: COLORS.buy, format: f2, sample: obi },
  { key: "tradesign", title: "Trade Sign Imbalance", signed: true, color: COLORS.buy, format: f2, sample: tradeSign },
  { key: "ofi", title: "OFI", signed: true, color: COLORS.buy, format: f2, sample: () => sig("ofi"), history: sigHistory("ofi") },
  { key: "momentum", title: "Momentum", signed: true, color: COLORS.buy, format: f2, sample: () => sig("momentum"), history: sigHistory("momentum") },
  { key: "vol_accel", title: "Vol Acceleration", signed: true, color: COLORS.info, format: f3, sample: () => sig("vol_accel"), history: sigHistory("vol_accel") },
  { key: "netpos", title: "Net Position", signed: true, color: COLORS.buy, format: f3, sample: netPos },
  { key: "printspeed", title: "Print Speed", signed: false, color: COLORS.info, format: (v) => `${v.toFixed(0)}/s`, sample: printSpeed },
  { key: "spread_bps", title: "Spread (bps)", signed: false, color: COLORS.warn, format: (v) => `${v.toFixed(1)}b`, sample: () => sig("spread_bps"), history: sigHistory("spread_bps") },
  { key: "regime_confidence", title: "Regime Confidence", signed: false, color: "#ffffff", format: f2, sample: () => sig("regime_confidence"), history: sigHistory("regime_confidence") },
];

export const INDICATOR_MAP: Record<string, IndicatorDef> = Object.fromEntries(INDICATORS.map((d) => [d.key, d]));
