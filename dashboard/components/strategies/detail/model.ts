/**
 * Pure logic of the instance page (F3-24): drawdown, P&L split, markouts, fill
 * markers, parameters, and the snapshots of the strategies. Type imports only, so
 * that `node dashboard/components/strategies/detail/model.test.mjs` runs it as it is.
 *
 * A snapshot is the strategy's own memory (`Strategy::snapshot` in
 * crates/bot_core/src/platform/strategies), not a contract: every reader here
 * takes what it knows, ignores the rest, and answers null for another shape.
 */
import type { StEquityPoint, StFill, StOrder, StReport } from "@/types";

type Json = Record<string, unknown>;

export function isObject(v: unknown): v is Json {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

/** Decimals come as strings. null for anything that is not a number. */
export function num(v: unknown): number | null {
  if (typeof v !== "number" && (typeof v !== "string" || v.trim() === "")) return null;
  const n = Number(v);
  return Number.isFinite(n) ? n : null;
}

const text = (v: unknown): string | null => (typeof v === "string" && v !== "" ? v : null);
const list = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);

// ---------------------------------------------------------------- equity

export interface DrawdownPoint {
  ts: string;
  /** 0 or negative, quote units. */
  usd: number;
}

/** Fall from the highest equity seen so far. `points` oldest first. */
export function drawdown(points: Pick<StEquityPoint, "ts" | "equity">[]): DrawdownPoint[] {
  let peak = -Infinity;
  return points.map((p) => {
    peak = Math.max(peak, p.equity);
    return { ts: p.ts, usd: p.equity - peak };
  });
}

/** Deepest point of `drawdown`, 0 without points. */
export function deepest(points: DrawdownPoint[]): number {
  return points.reduce((m, p) => Math.min(m, p.usd), 0);
}

// ---------------------------------------------------------------- report

export interface SplitRow {
  label: string;
  hint: string;
  usd: number | null;
}

/** Signed parts that add up to `pnl`: fees are a cost, so their sign is turned. */
export function pnlSplit(r: StReport): SplitRow[] {
  const fees = num(r.fees);
  return [
    { label: "Spread", hint: "Fill price against the mid at the fill", usd: num(r.spread) },
    { label: "Inventory", hint: "The position revalued as the price moved", usd: num(r.inventory) },
    { label: "Fees", hint: "At the fee tier of this instance", usd: fees === null ? null : 0 - fees },
    { label: "Funding", hint: "Received minus paid", usd: num(r.funding) },
    { label: "Unattributed", hint: "Fills of a run whose statistics were not stored. Anything but zero otherwise is an error in the statistics", usd: num(r.unattributed) },
  ];
}

export interface MarkoutRow {
  seconds: number;
  fills: number;
  bps: number | null;
  usd: number | null;
}

/** By horizon, shortest first. */
export function markoutRows(m: StReport["markouts"] | null | undefined): MarkoutRow[] {
  return Object.entries(m ?? {})
    .map(([h, v]) => ({ seconds: Number(h), fills: v.fills, bps: num(v.bps), usd: num(v.usd) }))
    .filter((r) => Number.isFinite(r.seconds))
    .sort((a, b) => a.seconds - b.seconds);
}

// ---------------------------------------------------------------- price chart

/** Where the candles of an instrument come from; fills of several venues can share one. */
export interface CandleSource {
  key: string;
  label: string;
  url: string;
  instruments: string[];
}

/**
 * Candles are public klines of Binance. An instrument of another venue is drawn
 * on the Binance spot candles of the same pair, and the label says so.
 */
export function candleSources(instruments: string[]): CandleSource[] {
  const out: CandleSource[] = [];
  for (const id of instruments) {
    const [venue, raw, kind] = id.split(":");
    if (!raw) continue;
    const symbol = raw.toUpperCase().replace(/-SWAP$/, "").replace(/[-/_]/g, "");
    const perp = kind === "perp";
    const key = `${perp ? "usdm" : "spot"}:${symbol}`;
    const known = out.find((s) => s.key === key);
    if (known) {
      known.instruments.push(id);
      continue;
    }
    const own = venue === (perp ? "binance_usdm" : "binance_spot");
    out.push({
      key,
      label: `${symbol} ${perp ? "perp" : "spot"}${own ? "" : ", Binance candles"}`,
      url: `${perp ? "https://fapi.binance.com/fapi/v1" : "https://api.binance.com/api/v3"}/klines?symbol=${encodeURIComponent(symbol)}`,
      instruments: [id],
    });
  }
  return out;
}

export interface FillMark {
  /** Start of the bar, ms. */
  t: number;
  side: StFill["side"];
  fills: number;
  qty: number;
}

/** One mark per bar and side: a market maker fills many times in one bar. Oldest first. */
export function fillMarks(fills: Pick<StFill, "ts" | "side" | "qty">[], stepMs: number): FillMark[] {
  const marks = new Map<string, FillMark>();
  for (const f of fills) {
    const at = Date.parse(f.ts);
    if (!Number.isFinite(at)) continue;
    const t = Math.floor(at / stepMs) * stepMs;
    const mark = marks.get(`${t}${f.side}`);
    if (mark) {
      mark.fills += 1;
      mark.qty += f.qty;
    } else {
      marks.set(`${t}${f.side}`, { t, side: f.side, fills: 1, qty: f.qty });
    }
  }
  return Array.from(marks.values()).sort((a, b) => a.t - b.t || (a.side < b.side ? -1 : 1));
}

const FINISHED = ["filled", "cancelled", "rejected"];

/** An unknown status counts as open: better one line too many than a hidden order. */
export function isOpen(o: Pick<StOrder, "status">): boolean {
  return !FINISHED.includes(o.status);
}

// ---------------------------------------------------------------- parameters

export interface ParamRow {
  name: string;
  value: unknown;
  /** Not in the config file: the default of the strategy. */
  isDefault: boolean;
  description: string;
}

/** Every parameter the strategy declares, then those only the config has. */
export function paramRows(params: Json, schema: Json | null | undefined): ParamRow[] {
  const declared = isObject(schema?.properties) ? schema.properties : {};
  const names = [...Object.keys(declared), ...Object.keys(params).filter((k) => !(k in declared))];
  return names.map((name) => {
    const spec = isObject(declared[name]) ? (declared[name] as Json) : {};
    const set = name in params;
    return { name, value: set ? params[name] : spec.default, isDefault: !set, description: text(spec.description) ?? "" };
  });
}

/** One line for a value nobody has a view for. */
export function plain(v: unknown): string {
  if (v === null || v === undefined) return "–";
  if (typeof v === "string") return v === "" ? "–" : v;
  if (typeof v !== "object") return String(v);
  if (Array.isArray(v)) return v.length === 0 ? "none" : v.map(plain).join(", ");
  const parts = Object.entries(v).map(([k, x]) => `${k}: ${isObject(x) || Array.isArray(x) ? JSON.stringify(x) : plain(x)}`);
  return parts.length === 0 ? "–" : parts.join(", ");
}

// ---------------------------------------------------------------- grid

export interface GridOrder {
  side: string;
  left: number;
  reduceOnly: boolean;
}

export interface GridView {
  phase: string;
  /** When a waiting grid is built again. */
  until: string | null;
  flatten: boolean;
  /** Highest first. */
  levels: { price: number; orders: GridOrder[] }[];
  /** Last one-minute sample of the strategy. */
  mid: number | null;
  position: number | null;
  unit: number | null;
  cap: number | null;
  lastFillAt: string | null;
  /** Deviation of one-minute returns, now and when the grid was built, bps. */
  vol: number | null;
  baseVol: number | null;
  note: string | null;
}

const sigmaBps = (variance: unknown): number | null => {
  const v = num(variance);
  return v === null || v < 0 ? null : Math.sqrt(v) * 10_000;
};

export function gridView(s: unknown): GridView | null {
  if (!isObject(s) || !isObject(s.phase) || !("ladder" in s)) return null;
  const ladder = isObject(s.ladder) ? s.ladder : null;
  const levels = list(ladder?.levels)
    .map(num)
    .filter((p): p is number => p !== null)
    .sort((a, b) => b - a)
    .map((price) => ({ price, orders: [] as GridOrder[] }));
  for (const o of Object.values(isObject(s.orders) ? s.orders : {})) {
    const price = isObject(o) ? num(o.price) : null;
    if (!isObject(o) || price === null || levels.length === 0) continue;
    // Order prices are rounded to the tick, levels need not be.
    const nearest = levels.reduce((a, b) => (Math.abs(b.price - price) < Math.abs(a.price - price) ? b : a));
    nearest.orders.push({ side: String(o.side ?? "").toUpperCase(), left: num(o.left) ?? 0, reduceOnly: o.reduce_only === true });
  }
  return {
    phase: text(s.phase.type) ?? "unknown",
    until: text(s.phase.until),
    flatten: s.phase.flatten === true,
    levels,
    mid: num(list(s.mids).at(-1)),
    position: num(s.position),
    unit: num(ladder?.unit),
    cap: num(ladder?.cap),
    lastFillAt: text(ladder?.active_at),
    vol: sigmaBps(s.var),
    baseVol: sigmaBps(ladder?.base_var),
    note: text(s.note),
  };
}

// ---------------------------------------------------------------- pairs

interface PairModel {
  alpha: number;
  beta: number;
  sigma: number;
  halfLife: number | null;
}

export interface PairsView {
  phase: string;
  /** false: waits until z was back inside `exit_z` before the next entry. */
  armed: boolean;
  bars: number;
  /** Closes needed before the first fit. */
  need: number;
  model: PairModel | null;
  /** The model is the one an open trade was entered with. */
  frozen: boolean;
  /** Oldest first, `t` in ms. */
  z: { t: number; z: number }[];
  levels: { entry: number; exit: number; stop: number } | null;
  timeStop: string | null;
}

function ols(points: [number, number][]): { intercept: number; slope: number; sse: number } | null {
  const n = points.length;
  if (n < 3) return null;
  let mx = 0;
  let my = 0;
  for (const [x, y] of points) {
    mx += x / n;
    my += y / n;
  }
  let sxx = 0;
  let sxy = 0;
  for (const [x, y] of points) {
    sxx += (x - mx) ** 2;
    sxy += (x - mx) * (y - my);
  }
  const slope = sxy / sxx;
  if (!Number.isFinite(slope)) return null;
  const intercept = my - slope * mx;
  return { intercept, slope, sse: points.reduce((s, [x, y]) => s + (y - intercept - slope * x) ** 2, 0) };
}

interface Bar {
  minute: number;
  a: number;
  b: number;
}

/** Same formulas as `Model::fit` in strategies/pairs.rs: ln a = alpha + beta * ln b + sigma * z. */
function fitPair(bars: Bar[]): PairModel | null {
  const line = ols(bars.map((p) => [Math.log(p.b), Math.log(p.a)]));
  if (!line) return null;
  const sigma = Math.sqrt(line.sse / (bars.length - 2));
  if (!(sigma > 0)) return null;
  const spread = bars.map((p) => Math.log(p.a) - line.intercept - line.slope * Math.log(p.b));
  const steps: [number, number][] = [];
  for (let i = 1; i < bars.length; i++) if (bars[i].minute === bars[i - 1].minute + 1) steps.push([spread[i - 1], spread[i]]);
  const phi = ols(steps)?.slope ?? NaN;
  return { alpha: line.intercept, beta: line.slope, sigma, halfLife: phi > 0 && phi < 1 ? -Math.LN2 / Math.log(phi) : null };
}

/** Share of the window that must have closes (`MIN_COVERAGE_PCT`). */
const MIN_COVERAGE = 0.9;

/**
 * The strategy keeps its closes and the model of an open trade, but not `z`:
 * it is computed here. `params` are the effective ones, defaults included.
 */
export function pairsView(s: unknown, params: Json): PairsView | null {
  if (!isObject(s) || !Array.isArray(s.bars) || !isObject(s.phase)) return null;
  const bars: Bar[] = [];
  for (const b of s.bars) {
    const [minute, first, second] = isObject(b) ? [num(b.minute), ...list(b.close).map(num)] : [];
    if (minute != null && first != null && second != null && first > 0 && second > 0) bars.push({ minute, a: first, b: second });
  }
  const need = Math.ceil((num(params.window_mins) ?? 0) * MIN_COVERAGE);
  const held = isObject(s.phase.model) ? s.phase.model : null;
  let model: PairModel | null = null;
  if (held) {
    const [alpha, beta, sigma] = [num(held.alpha), num(held.beta), num(held.sigma)];
    if (alpha !== null && beta !== null && sigma !== null && sigma > 0) model = { alpha, beta, sigma, halfLife: num(held.half_life_mins) };
  } else if (bars.length - 1 >= need) {
    // A close is judged by the closes before it.
    model = fitPair(bars.slice(0, -1));
  }
  const m = model;
  const [entry, exit, stop] = [num(params.entry_z), num(params.exit_z), num(params.stop_z)];
  return {
    phase: text(s.phase.type) ?? "unknown",
    armed: s.armed !== false,
    bars: bars.length,
    need,
    model,
    frozen: held !== null && m !== null,
    z: m ? bars.map((p) => ({ t: (p.minute + 1) * 60_000, z: (Math.log(p.a) - m.alpha - m.beta * Math.log(p.b)) / m.sigma })) : [],
    levels: entry !== null && exit !== null && stop !== null ? { entry, exit, stop } : null,
    timeStop: text(s.phase.time_stop),
  };
}

// ---------------------------------------------------------------- CVD divergence

export interface PriceLevel {
  label: string;
  price: number;
  tone: "buy" | "sell" | "warn" | "info" | "neutral";
}

export interface CvdView {
  cvd: number | null;
  high: number | null;
  low: number | null;
  trade: { side: string; filled: number | null; ordered: number | null; closing: boolean } | null;
  /** Extremes, stop and targets that are known, highest first. */
  levels: PriceLevel[];
}

export function cvdView(s: unknown): CvdView | null {
  if (!isObject(s) || !("level_low" in s) || !("level_high" in s)) return null;
  const trade = isObject(s.trade) ? s.trade : null;
  const [high, low] = [num(s.level_high), num(s.level_low)];
  const levels: PriceLevel[] = [];
  // Prices of a trade are 0 until its entry is filled.
  const add = (label: string, price: number | null, tone: PriceLevel["tone"]) => {
    if (price !== null && price > 0) levels.push({ label, price, tone });
  };
  add("Swing high", high, "info");
  add("Swing low", low, "info");
  if (trade) {
    add("Stop", num(trade.level), "sell");
    add("Break-even", num(trade.break_even), "warn");
    add("Best price", num(trade.best), "neutral");
    list(trade.targets).forEach((t, i) => {
      if (isObject(t)) add(`Target ${i + 1}${num(t.left) === 0 ? ", filled" : ""}`, num(t.price), "buy");
    });
  }
  return {
    cvd: num(s.cvd),
    high,
    low,
    trade: trade && { side: String(trade.side ?? "").toUpperCase(), filled: num(trade.filled), ordered: num(trade.ordered), closing: trade.closing === true },
    levels: levels.sort((a, b) => b.price - a.price),
  };
}

// ---------------------------------------------------------------- market making

export interface MmQuote {
  venue: string;
  bid: number | null;
  ask: number | null;
  spreadBps: number | null;
  /** Sides that are not quoted because the venue has no room (field `no_room`). */
  noRoom: string[];
}

export interface MmView {
  regime: string | null;
  net: number | null;
  quotes: MmQuote[];
}

export function mmView(s: unknown): MmView | null {
  if (!isObject(s) || !isObject(s.quotes)) return null;
  const quotes = s.quotes;
  const noRoom = isObject(s.no_room) ? s.no_room : {};
  const venues = Array.from(new Set([...Object.keys(quotes), ...Object.keys(noRoom)])).sort();
  const side = (v: unknown) => {
    const p = num(v);
    return p !== null && p > 0 ? p : null;
  };
  return {
    regime: text(s.regime),
    net: num(s.net),
    quotes: venues.map((venue) => {
      const [bid, ask] = [side(list(quotes[venue])[0]), side(list(quotes[venue])[1])];
      return {
        venue,
        bid,
        ask,
        spreadBps: bid !== null && ask !== null ? ((ask - bid) / ((ask + bid) / 2)) * 10_000 : null,
        noRoom: list(noRoom[venue]).map((x) => String(x).toUpperCase()),
      };
    }),
  };
}
