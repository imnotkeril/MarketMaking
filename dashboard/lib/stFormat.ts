/**
 * Pure helpers of the strategies page (F3-23): what a state means, which
 * commands fit it, and number formats. Type imports only, so that
 * `node dashboard/lib/stFormat.test.mjs` can run it as it is.
 * `state`, `reason` and the like are open sets: an unknown one is shown as it comes.
 */
import type { StAction, StCommandResult, StInstance } from "@/types";

/** The host sends its state every second. */
export const FEED_STALE_MS = 5_000;
/** Same limit as `/api/health` of the host: longer silence = a stuck task. */
export const REPORT_DEAD_S = 30;
const REPORT_LATE_S = 5;

const DASH = "–";

export type StTone = "buy" | "sell" | "warn" | "info" | "neutral";

// ---------------------------------------------------------------- feed

export type StFeed = "connecting" | "live" | "stale" | "down" | "no_api";

/**
 * `lastMs` is the browser time of the last state, so the clocks of host and
 * browser need not agree. `failed`: an attempt to reach the host did not work.
 */
export function feedStatus(f: { lastMs: number | null; nowMs: number; connected: boolean; failed: boolean; noApi: boolean }): StFeed {
  if (f.lastMs !== null && f.nowMs - f.lastMs <= FEED_STALE_MS) return "live";
  if (f.noApi) return "no_api";
  if (f.failed && !f.connected) return "down";
  return f.lastMs === null ? "connecting" : "stale";
}

// ---------------------------------------------------------------- instance

const STATE_TONE: Record<string, StTone> = {
  running: "buy",
  warmup: "info",
  created: "info",
  closing: "warn",
  blocked: "warn",
  stopped: "neutral",
};

type StateFields = Pick<StInstance, "state" | "alive" | "killed" | "locked" | "halt_reason">;

/** Its state, and the halt on top of it. A halted instance is never green. */
export function stateBadges(i: StateFields): { label: string; tone: StTone }[] {
  const halt = i.killed ? "killed" : i.locked || i.halt_reason !== null ? "locked" : null;
  // The last report of a task that is gone can still say "running".
  const gone = !i.alive && i.state !== "blocked" && i.state !== "stopped";
  const tone = STATE_TONE[i.state] ?? "neutral";
  const out: { label: string; tone: StTone }[] = [];
  if (halt) out.push({ label: halt, tone: i.killed ? "sell" : "warn" });
  out.push({ label: gone ? "not running" : i.state || "unknown", tone: gone || (halt && tone === "buy") ? "neutral" : tone });
  return out;
}

/** Every different reason, the one that matters most first. */
export function reasons(i: Pick<StInstance, "halt_reason" | "lock_reason" | "reason">): string[] {
  const out: string[] = [];
  for (const r of [i.halt_reason, i.lock_reason, i.reason]) if (r && !out.some((o) => o.includes(r))) out.push(r);
  return out;
}

/**
 * Commands that make sense now. `fresh` = the state on the screen is current;
 * an old one must never hide the kill.
 */
export function rowActions(i: Pick<StInstance, "killed" | "desired_state" | "alive">, fresh: boolean): StAction[] {
  const out: StAction[] = [];
  if (i.desired_state === "stopped" || (i.desired_state === "" && !i.alive)) out.push("start");
  if (i.desired_state !== "stopped" || i.alive) out.push("stop");
  if (i.killed) out.push("clear_kill");
  if (!i.killed || !fresh) out.push("kill");
  return out;
}

/** Instances at work: a killed one keeps its task, but it does not count. */
export function runningCount(instances: Pick<StInstance, "alive" | "killed">[]): number {
  return instances.filter((i) => i.alive && !i.killed).length;
}

/** An instance without a task may report nothing: that is "unknown", not zero. */
export function knownEquity(i: Pick<StInstance, "alive" | "equity">): number | null {
  return !i.alive && i.equity === 0 ? null : i.equity;
}

export function openPositions<T extends { qty: number }>(positions: T[]): T[] {
  return positions.filter((p) => p.qty !== 0);
}

/** Share of the daily loss limit that is used, in percent; null without a limit. */
export function lossUsedPct(pnl: number | null, limit: number | null): number | null {
  if (pnl === null || limit === null || !(limit > 0)) return null;
  return (Math.max(0, -pnl) / limit) * 100;
}

export function sharePct(value: number, max: number): number | null {
  return max > 0 ? (value / max) * 100 : null;
}

/** Seconds between two host times, never negative; null when one is missing or broken. */
export function ageS(from: string | null, to: string | null): number | null {
  const ms = Date.parse(to ?? "") - Date.parse(from ?? "");
  return Number.isFinite(ms) ? Math.max(0, ms / 1000) : null;
}

type HealthFields = Pick<StInstance, "alive" | "updated_at" | "unsaved_writes" | "capture">;

/** `hostNow`: host time of the same message, so browser clock errors do not count. */
export function dataHealth(i: HealthFields, hostNow: string): { label: string; tone: StTone } {
  if (!i.alive) return { label: "no reports", tone: "neutral" };
  const age = ageS(i.updated_at, hostNow);
  if (age === null || age > REPORT_DEAD_S) return { label: age === null ? "no report time" : `silent ${uptime(age)}`, tone: "sell" };
  if (i.unsaved_writes > 0) return { label: `${i.unsaved_writes} unsaved, no new orders`, tone: "sell" };
  if (age > REPORT_LATE_S) return { label: `late ${age.toFixed(0)} s`, tone: "warn" };
  if (i.capture === "failed") return { label: "capture failed", tone: "warn" };
  return { label: "ok", tone: "buy" };
}

// ---------------------------------------------------------------- commands

export const ACTION_LABEL: Record<StAction, string> = {
  start: "Start",
  stop: "Stop",
  kill: "Kill",
  clear_kill: "Clear kill",
  lifecycle: "Lifecycle",
  kill_all: "Kill all",
  clear_kill_all: "Clear kill all",
};

/** The safe direction needs no PIN (header of strategies.rs). */
export function needsPin(action: StAction): boolean {
  return action !== "stop" && action !== "kill" && action !== "kill_all";
}

/** What the host did, in its own words, plus what they mean for the owner. */
export function resultText(r: StCommandResult): { title: string; message: string; note: string | null } {
  const title = `${ACTION_LABEL[r.action] ?? r.action}${r.id ? ` ${r.id}` : ""}: ${r.changed ? "done" : "nothing changed, it was so already"}`;
  const who = r.id ?? "The instances";
  const note =
    r.effect === "after_restart"
      ? `Not running now. ${who} ${r.id ? "comes" : "come"} back only with the next start of the strategy host, and this page cannot restart the host.`
      : null;
  return { title, message: r.message, note };
}

/** The host's own message; for some codes also what to do (header of strategies.rs). */
export function errorText(status: number, body: unknown): string {
  const { error, message } = (body ?? {}) as { error?: string; message?: string };
  if (!message) {
    if (status === 403) return "The host refused this page: its address is not in allowed_origins.";
    if (status === 404) return "The running host has no control API yet.";
    return `The host answered ${status}.`;
  }
  if (error === "timeout") return `${message}. The command may still go on: look at the state.`;
  return message;
}

// ---------------------------------------------------------------- formats

function ok(v: number | null | undefined): v is number {
  return v !== null && v !== undefined && Number.isFinite(v);
}

function grouped(v: number, digits: number): string {
  return v.toLocaleString("en-US", { minimumFractionDigits: digits, maximumFractionDigits: digits });
}

/** $10,012.50, "–" when unknown. */
export function money(v: number | null | undefined, digits = 2): string {
  if (!ok(v)) return DASH;
  return `${v < 0 ? "-" : ""}$${grouped(Math.abs(v), digits)}`;
}

/** +$12.50 / -$3.10; what rounds to zero has no sign. */
export function signedMoney(v: number | null | undefined, digits = 2): string {
  if (!ok(v)) return DASH;
  const abs = grouped(Math.abs(v), digits);
  const sign = Number(Math.abs(v).toFixed(digits)) === 0 ? "" : v > 0 ? "+" : "-";
  return `${sign}$${abs}`;
}

/** At most 8 decimals, no trailing zeros. */
export function quantity(v: number): string {
  return ok(v) ? v.toLocaleString("en-US", { maximumFractionDigits: 8 }) : DASH;
}

export function price(v: number): string {
  return ok(v) ? grouped(v, Math.abs(v) >= 1 || v === 0 ? 2 : 6) : DASH;
}

/** 45s, 12m, 5h 12m, 3d 4h. */
export function uptime(seconds: number | null): string {
  if (!ok(seconds)) return DASH;
  const s = Math.floor(seconds);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  return h < 24 ? `${h}h ${m % 60}m` : `${Math.floor(h / 24)}d ${h % 24}h`;
}

/** `binance_usdm:ETHUSDT:perp` -> `ETHUSDT perp`; anything else as it is. */
export function instrumentShort(id: string): string {
  const [, symbol, kind, ...rest] = id.split(":");
  return symbol && kind && rest.length === 0 ? `${symbol} ${kind}` : id;
}

/** +1.25 bps; what rounds to zero has no sign. */
export function signedBps(v: number | null | undefined, digits = 2): string {
  if (!ok(v)) return DASH;
  const sign = Number(Math.abs(v).toFixed(digits)) === 0 ? "" : v > 0 ? "+" : "-";
  return `${sign}${grouped(Math.abs(v), digits)} bps`;
}

/** RFC3339 -> `12-15 10:00:01`, UTC; anything else as it is. */
export function utcShort(iso: string | null): string {
  if (iso === null) return DASH;
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toISOString().slice(5, 19).replace("T", " ");
}
