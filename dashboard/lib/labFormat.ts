/**
 * Pure helpers of the lab page (F4-08): verdict order and tone, number formats,
 * the shape of the free-form `grid` / `exposure` documents, feed status and the
 * power sentence. Type imports only, so `node dashboard/lib/labFormat.test.mjs`
 * can run it as it is. Every metric may be missing: a missing one shows as a dash.
 */
import type { LabBoardRow, LabBucket, LabEquityPoint, LabError, LabMetrics, LabTrade } from "@/types/lab";

const DASH = "–";
/** A board whose newest evaluation is older than this is called stale. */
export const STALE_DAYS = 14;
/** The lab is paper research: this sentence is shown on every page of it. */
export const DISCLAIMER =
  "Research only, not investment advice. Results come from replays of recorded public market data with simulated fills; they do not predict real results and no order reaches an exchange.";

export type LabTone = "buy" | "sell" | "warn" | "info" | "neutral";

// ---------------------------------------------------------------- verdict

/** Order of the board: evidence, no evidence, negative, anything else (also no verdict yet). */
export function verdictRank(v: string | null | undefined): number {
  switch (v) {
    case "evidence":
      return 0;
    case "no evidence":
      return 1;
    case "negative":
      return 2;
    default:
      return 3;
  }
}

export function verdictLabel(v: string | null | undefined): string {
  return v === null || v === undefined || v === "" ? "not evaluated" : v;
}

export function verdictTone(v: string | null | undefined): LabTone {
  switch (v) {
    case "evidence":
      return "buy";
    case "negative":
      return "sell";
    case "no evidence":
      return "warn";
    default:
      return "neutral";
  }
}

/** The same order as the API: verdict, then DSR descending (missing DSR last). Does not mutate. */
export function sortBoard<T extends Pick<LabBoardRow, "verdict" | "metrics">>(rows: T[]): T[] {
  return [...rows].sort((a, b) => {
    const r = verdictRank(a.verdict) - verdictRank(b.verdict);
    if (r !== 0) return r;
    const da = num(a.metrics?.dsr);
    const db = num(b.metrics?.dsr);
    if (da === null && db === null) return 0;
    if (da === null) return 1;
    if (db === null) return -1;
    return db - da;
  });
}

// ---------------------------------------------------------------- numbers

export function num(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) ? v : null;
}

export function fixed(v: unknown, digits = 2): string {
  const n = num(v);
  return n === null ? DASH : n.toFixed(digits);
}

export function signed(v: unknown, digits = 2): string {
  const n = num(v);
  if (n === null) return DASH;
  const s = n.toFixed(digits);
  return n > 0 ? `+${s}` : s;
}

export function count(v: unknown): string {
  const n = num(v);
  return n === null ? DASH : Math.round(n).toLocaleString("en-US");
}

/** A price: 2 decimals from 1000 up, else up to 6 significant digits, so that a cheap coin keeps its digits. */
export function price(v: unknown): string {
  const n = num(v);
  if (n === null) return DASH;
  return Math.abs(n) >= 1000 ? n.toFixed(2) : String(Number(n.toPrecision(6)));
}

/** A probability-like number (DSR, PBO, q): 0..1 shown with 3 decimals. */
export function prob(v: unknown): string {
  const n = num(v);
  return n === null ? DASH : n.toFixed(3);
}

/** Net bps with its 95 % interval: `+3.20 [0.10, 6.30]`. The interval is dropped when it is not a pair of numbers. */
export function bpsCi(v: unknown, ci: unknown): { value: string; ci: string | null } {
  const value = signed(v, 2);
  if (Array.isArray(ci) && ci.length === 2 && num(ci[0]) !== null && num(ci[1]) !== null) {
    return { value, ci: `[${(ci[0] as number).toFixed(2)}, ${(ci[1] as number).toFixed(2)}]` };
  }
  return { value, ci: null };
}

/** Tone of a net-bps number by its interval: all above 0 = buy, all below = sell, else neutral. */
export function ciTone(v: unknown, ci: unknown): LabTone {
  const n = num(v);
  if (n === null) return "neutral";
  if (Array.isArray(ci) && ci.length === 2 && num(ci[0]) !== null && num(ci[1]) !== null) {
    if ((ci[0] as number) > 0) return "buy";
    if ((ci[1] as number) < 0) return "sell";
    return "neutral";
  }
  return "neutral";
}

/** Suffix of a per-period Sharpe: `/h` hourly series, `/d` daily, empty when not recorded. */
export function periodSuffix(period: unknown): string {
  return period === "hour" ? "/h" : period === "day" ? "/d" : "";
}

/** A p-value or q: 3 decimals, scientific notation below 0.001 (never shown as a false zero). */
export function pValue(v: unknown): string {
  const n = num(v);
  if (n === null) return DASH;
  return n > 0 && n < 0.001 ? n.toExponential(1) : n.toFixed(3);
}

export interface BucketRow extends LabBucket {
  key: number;
  label: string;
  /** Bar length, 0..1 of the largest |net_bps|. */
  share: number;
}

const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/** `metrics.bars.by_hour` / `by_weekday` in numeric order; keys without numbers are dropped. */
export function bucketRows(buckets: Record<string, LabBucket> | null | undefined, kind: "hour" | "weekday"): BucketRow[] {
  const rows: BucketRow[] = [];
  for (const [k, b] of Object.entries(buckets ?? {})) {
    const key = Number(k);
    if (!Number.isInteger(key) || num(b?.net_bps) === null || num(b?.trades) === null) continue;
    const label = kind === "hour" ? `${pad(key)}:00` : (WEEKDAYS[key] ?? k);
    rows.push({ key, label, trades: b.trades, net_bps: b.net_bps, share: 0 });
  }
  const max = Math.max(0, ...rows.map((r) => Math.abs(r.net_bps)));
  return rows.sort((a, b) => a.key - b.key).map((r) => ({ ...r, share: max > 0 ? Math.abs(r.net_bps) / max : 0 }));
}

/** A free-form registry value as one line of text. */
export function plain(v: unknown): string {
  if (v === null || v === undefined || v === "") return DASH;
  if (Array.isArray(v)) return v.length === 0 ? DASH : v.map(plain).join(", ");
  return typeof v === "object" ? JSON.stringify(v) : String(v);
}

// ---------------------------------------------------------------- time

const pad = (n: number) => String(n).padStart(2, "0");

/** `2026-12-15 10:00` UTC; the input itself when it is not a date. */
export function utcShort(iso: string | null | undefined): string {
  if (!iso) return DASH;
  const t = Date.parse(iso);
  if (!Number.isFinite(t)) return iso;
  const d = new Date(t);
  return `${d.getUTCFullYear()}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())} ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())}`;
}

export function utcDay(iso: string | null | undefined): string {
  if (!iso) return DASH;
  const t = Date.parse(iso);
  if (!Number.isFinite(t)) return iso;
  const d = new Date(t);
  return `${d.getUTCFullYear()}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())}`;
}

/** A date on a time axis: month and day, or year and month when the axis covers more than a year. */
export function axisDate(t: number, spanMs: number): string {
  const iso = new Date(t).toISOString();
  return spanMs > 365 * 86_400_000 ? iso.slice(0, 7) : iso.slice(5, 10);
}

/** `2026-12-12 → 2026-12-15`, either end may be missing. */
export function windowText(from: unknown, to: unknown): string {
  const a = typeof from === "string" ? utcDay(from) : DASH;
  const b = typeof to === "string" ? utcDay(to) : DASH;
  if (a === DASH && b === DASH) return DASH;
  return `${a} → ${b}`;
}

export function ageDays(iso: string | null | undefined, nowMs: number): number | null {
  if (!iso) return null;
  const t = Date.parse(iso);
  return Number.isFinite(t) ? (nowMs - t) / 86_400_000 : null;
}

// ---------------------------------------------------------------- feed status

export type LabFeed = "loading" | "ok" | "empty" | "stale" | "down" | "no_api";

/**
 * What the board is. `status` is the HTTP status of the last read (0 = no answer,
 * null = nothing yet). A 404 on the list means the running bot is an older build without `/api/lab`.
 */
export function feedStatus(f: {
  status: number | null;
  loading: boolean;
  total: number | null;
  newestEvaluatedAt: string | null;
  nowMs: number;
}): LabFeed {
  if (f.status === 0) return "down";
  if (f.status === 404) return "no_api";
  if (f.status !== null && f.status !== 200) return "down";
  if (f.status === null || f.loading) return "loading";
  if (!f.total) return "empty";
  const age = ageDays(f.newestEvaluatedAt, f.nowMs);
  return age !== null && age > STALE_DAYS ? "stale" : "ok";
}

export function newestEvaluation(rows: { evaluated_at: string }[]): string | null {
  let best: string | null = null;
  let bestT = -Infinity;
  for (const r of rows) {
    const t = Date.parse(r.evaluated_at);
    if (Number.isFinite(t) && t > bestT) {
      bestT = t;
      best = r.evaluated_at;
    }
  }
  return best;
}

/** Text of a refusal; the body is `{error, message}` when the API wrote it. */
export function errorText(status: number, body: unknown): string {
  const b = body as Partial<LabError> | null;
  const msg = b && typeof b.message === "string" ? b.message : null;
  switch (status) {
    case 0:
      return "No answer from the bot API.";
    case 401:
      return "The login expired. Log in again.";
    case 403:
      return "The bot API refused this origin.";
    case 404:
      return b?.error === "unknown_hypothesis" ? (msg ?? "Unknown hypothesis.") : "The running bot has no lab API yet.";
    default:
      return msg ?? `The bot API answered ${status}.`;
  }
}

// ---------------------------------------------------------------- power

/**
 * The sentence that tells what a sample can and cannot show: the smallest effect it
 * could have detected. With no number it says that the power is unknown.
 */
export function powerSentence(m: Pick<LabMetrics, "mde_bps" | "oos_trades">): string {
  const mde = num(m.mde_bps);
  const n = num(m.oos_trades);
  if (mde === null) return "The smallest effect this sample could detect is not known yet: a result without it says little.";
  const trades = n === null ? "this sample" : `${Math.round(n).toLocaleString("en-US")} out-of-sample trades`;
  return `With ${trades} an edge smaller than ${mde.toFixed(1)} bps net per trade would have been missed (80 % power, 5 % level): "no evidence" below that is not evidence of no edge.`;
}

// ---------------------------------------------------------------- free-form documents

export interface GridAxis {
  name: string;
  values: string[];
  src: string | null;
}

export interface GridView {
  sets: number | null;
  axes: GridAxis[];
}

const isObj = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

function showValue(v: unknown): string {
  if (typeof v === "string") return v;
  if (typeof v === "number" || typeof v === "boolean" || v === null) return String(v);
  return JSON.stringify(v);
}

/** `grid` as registered: `{sets, axes: {name: {values, src}}}`. Anything else gives no axes. */
export function parseGrid(grid: unknown): GridView {
  if (!isObj(grid)) return { sets: null, axes: [] };
  const axes: GridAxis[] = [];
  const raw = grid.axes;
  if (isObj(raw)) {
    for (const [name, a] of Object.entries(raw)) {
      if (Array.isArray(a)) axes.push({ name, values: a.map(showValue), src: null });
      else if (isObj(a)) {
        const vals = Array.isArray(a.values) ? a.values.map(showValue) : [];
        axes.push({ name, values: vals, src: typeof a.src === "string" ? a.src : null });
      }
    }
  }
  return { sets: num(grid.sets), axes };
}

export interface ExposureRow {
  /** `rule1_queue` */
  key: string;
  /** 1..5 when the key starts with `ruleN`, else null. */
  rule: number | null;
  /** Rest of the key, `queue`. */
  name: string;
  exposed: boolean | null;
  effect: string;
}

/** `exposure` as registered: `{ruleN_name: {exposed, effect}}`, ordered by rule number. */
export function parseExposure(exposure: unknown): ExposureRow[] {
  if (!isObj(exposure)) return [];
  const rows: ExposureRow[] = [];
  for (const [key, v] of Object.entries(exposure)) {
    const m = /^rule(\d+)(?:_(.*))?$/.exec(key);
    const o = isObj(v) ? v : {};
    rows.push({
      key,
      rule: m ? Number(m[1]) : null,
      name: (m ? (m[2] ?? "") : key).replace(/_/g, " "),
      exposed: typeof o.exposed === "boolean" ? o.exposed : null,
      effect: typeof o.effect === "string" ? o.effect : typeof v === "string" ? v : isObj(v) ? "" : showValue(v),
    });
  }
  return rows.sort((a, b) => (a.rule ?? 99) - (b.rule ?? 99));
}

// ---------------------------------------------------------------- trades

/** Prices of a sampled trade: its own, else those of its only leg (a `bars` trade). Several legs have no one price. */
export function tradePrices(t: Partial<LabTrade>): { entry: number | null; exit: number | null } {
  const leg = t.legs?.length === 1 ? t.legs[0] : undefined;
  return { entry: num(t.entry_price) ?? num(leg?.entry_px), exit: num(t.exit_price) ?? num(leg?.exit_px) };
}

// ---------------------------------------------------------------- equity

/** At most `max` points, always keeping the first and the last. */
export function thin<T>(points: T[], max: number): T[] {
  if (points.length <= max || max < 2) return points;
  const out: T[] = [];
  const step = (points.length - 1) / (max - 1);
  for (let i = 0; i < max; i++) out.push(points[Math.round(i * step)]);
  return out;
}

export function equityPoints(eq: LabEquityPoint[] | null | undefined): { t: number; net_bps: number; fold?: number }[] {
  if (!eq) return [];
  const out: { t: number; net_bps: number; fold?: number }[] = [];
  for (const p of eq) {
    const t = Date.parse(p.ts);
    const v = num(p.net_bps);
    if (Number.isFinite(t) && v !== null) out.push({ t, net_bps: v, fold: p.fold });
  }
  return out.sort((a, b) => a.t - b.t);
}

/** Running maximum of the cumulative series (starting at 0) minus the series: how far below its best it stands, bps. */
export function drawdownPoints(eq: LabEquityPoint[] | null | undefined): { t: number; dd: number }[] {
  let best = 0;
  return equityPoints(eq).map((p) => {
    best = Math.max(best, p.net_bps);
    return { t: p.t, dd: best - p.net_bps };
  });
}

/** `thin` for a drawdown: keeps the ends and the deepest point of every slice, so that the maximum stays on the chart. */
export function thinDeepest<T extends { dd: number }>(points: T[], max: number): T[] {
  if (points.length <= max || max < 3) return points;
  const inner = points.slice(1, -1);
  const size = inner.length / (max - 2);
  const out = [points[0]];
  for (let i = 0; i < max - 2; i++) {
    const slice = inner.slice(Math.floor(i * size), Math.floor((i + 1) * size));
    out.push(slice.reduce((a, b) => (b.dd > a.dd ? b : a)));
  }
  out.push(points[points.length - 1]);
  return out;
}

// ---------------------------------------------------------------- in sample / out of sample

/** Why a fold, or all folds together, has no OOS / IS ratio; null when it has one. */
export function noRatioReason(r: { oos_is_ratio?: number | null; is_mean_bps?: number | null; oos_mean_bps?: number | null; chosen?: number | null }): string | null {
  if (num(r.oos_is_ratio) !== null) return null;
  if (r.chosen === null) return "no set chosen";
  const is = num(r.is_mean_bps);
  if (is === null) return "no in-sample trades";
  if (is <= 0) return "in-sample mean not positive";
  return num(r.oos_mean_bps) === null ? "no out-of-sample trades" : "not recorded";
}

export function engineParityTone(v: unknown): LabTone {
  return v === "passed" ? "buy" : v === "failed" ? "sell" : "neutral";
}
