/**
 * F2 manual PAPER trading terminal client: the `terminal` backend (:8086).
 * `useTmFeed()` (mounted once by the page) keeps a msgpack WebSocket open for
 * book / trades / market / account / exec frames, loads the instrument list,
 * and keeps the selected symbol watched (POST /api/tm/watch every minute).
 * Order commands need the trade token from the PIN unlock; it lives in
 * sessionStorage only (gone when the tab closes). Cancels and close-position
 * need only the dashboard JWT. Paper only: nothing reaches an exchange.
 */
"use client";

import { useEffect } from "react";
import { decode } from "@msgpack/msgpack";
import { create } from "zustand";
import { useAuthStore } from "@/stores/authStore";
import { TM_API } from "@/lib/tmUrl";
import { HistoryPacer, type HistoryState } from "@/lib/history";
import { stopOfOrder, toTick, type CalcTicket } from "@/lib/tmStop";
import { firedKeys, freshlyFired } from "@/lib/tmAlerts";
import { DEFAULT_HOTKEYS, sanitizeHotkeys, type HotkeyMap, type Layout } from "@/lib/workspace";
import type {
  TmAccount,
  TmAlert,
  TmAlertResult,
  TmBook,
  TmClusters,
  TmDayStats,
  TmJournalNote,
  TmJournalRow,
  TmDensity,
  TmDepth,
  TmExec,
  TmFill,
  TmFootprint,
  TmIceberg,
  TmInstrument,
  TmKline,
  TmMarket,
  TmOrderKind,
  TmOrderResult,
  TmProfile,
  TmScan,
  TmSetting,
  TmSide,
  TmTif,
  TmTrade,
  TmUnlock,
  TmWsMessage,
} from "@/types";

export { TM_API };
export const TM_WS = process.env.NEXT_PUBLIC_TM_WS_URL ?? "ws://localhost:8086/ws";

const RECONNECT_MS = 3_000;
const WATCH_EVERY_MS = 60_000;
const SETTINGS_SAVE_MS = 800;
const TAPE_MAX = 3000;
const EXEC_MAX = 100;
const TOKEN_KEY = "mm_tm_trade_token";
const SYMBOL_KEY = "mm_tm_symbol";
const PRESETS_KEY = "mm_tm_presets";
/** Firings this browser has told already, and its sound switch (TERM-04). */
const ALERTS_TOLD_KEY = "mm_tm_alerts_told";
const ALERT_SOUND_KEY = "mm_tm_alert_sound";

export const DEFAULT_PRESETS = [100, 500, 1000, 5000, 10000];

const DENS_KEY = "mm_tm_dens_";
const ICEBERG_KEEP_MS = 120_000;
const VAP_MINUTES = 360;
/** How often it is checked whether the rest of a partial profile is due. */
const VAP_CHECK_MS = 5_000;
/** Older prints that count as news: half a page of the venue's history. */
const VAP_NEWS = 500;

/** Ladder density thresholds + iceberg filter (F2-07), per symbol in localStorage. */
export interface DensCfg {
  /** `median`: k x median row; `volume`: k x traded per minute (5-min avg); `manual`: sizes. */
  mode: "median" | "volume" | "manual";
  big: number;
  huge: number;
  /** Iceberg: traded >= mult x shown; min size 0 = the big threshold. */
  iceMult: number;
  iceMin: number;
  sound: boolean;
}

export const DEFAULT_DENS: DensCfg = { mode: "median", big: 20, huge: 60, iceMult: 2, iceMin: 0, sound: false };

function readDens(symbol: string): DensCfg {
  try {
    const raw = window.localStorage.getItem(DENS_KEY + symbol);
    if (raw) return { ...DEFAULT_DENS, ...(JSON.parse(raw) as Partial<DensCfg>) };
  } catch {
    /* default */
  }
  return DEFAULT_DENS;
}

/** Session volume at price by ladder row index (`floor(price / step)`): buy / sell volume. */
export interface Vap {
  /** Whether older trades of the window are still missing (S-04c). */
  history: HistoryState;
  symbol: string;
  step: number;
  levels: Map<number, { b: number; s: number }>;
}

let audio: AudioContext | null = null;
/** Short beep (density / iceberg alert). */
export function beep(freq = 880): void {
  try {
    audio = audio ?? new AudioContext();
    const o = audio.createOscillator();
    const gain = audio.createGain();
    o.frequency.value = freq;
    gain.gain.value = 0.05;
    o.connect(gain).connect(audio.destination);
    o.start();
    o.stop(audio.currentTime + 0.12);
  } catch {
    /* no audio */
  }
}

interface TradeToken {
  token: string;
  expiresAt: number;
}

function readToken(): TradeToken | null {
  try {
    const raw = window.sessionStorage.getItem(TOKEN_KEY);
    if (!raw) return null;
    const t = JSON.parse(raw) as TradeToken;
    return t.expiresAt > Date.now() ? t : null;
  } catch {
    return null;
  }
}

function readPresets(): number[] {
  try {
    const raw = window.localStorage.getItem(PRESETS_KEY);
    const v = raw ? (JSON.parse(raw) as unknown) : null;
    if (Array.isArray(v) && v.length === 5 && v.every((x) => typeof x === "number" && x > 0)) return v as number[];
  } catch {
    /* default */
  }
  return DEFAULT_PRESETS;
}

export interface DepthBook {
  symbol: string;
  step: number;
  synced: boolean;
  ts: number;
  bids: Map<number, [number, number]>;
  asks: Map<number, [number, number]>;
}

function applyDepth(prev: DepthBook | null, d: TmDepth): DepthBook | null {
  let cur = prev;
  if (d.full || !cur || cur.symbol !== d.symbol || cur.step !== d.step) {
    if (!d.full) return prev; // wait for the next full frame
    cur = { symbol: d.symbol, step: d.step, synced: d.synced, ts: d.ts, bids: new Map(), asks: new Map() };
  }
  for (const [side, rows] of [[cur.bids, d.bids], [cur.asks, d.asks]] as const) {
    for (const [p, q, since] of rows) {
      if (q === 0) side.delete(p);
      else side.set(p, [q, since]);
    }
  }
  return { ...cur, synced: d.synced, ts: d.ts };
}

interface TmStore {
  connected: boolean;
  instruments: TmInstrument[];
  symbol: string;
  book: TmBook | null;
  /** Deep local book at `step` (F2-06), price -> [size, since_ms]. */
  depth: DepthBook | null;
  tape: TmTrade[];
  /** Densities at the current step (F2-07). */
  density: TmDensity | null;
  /** Iceberg suspects of the last 2 min. */
  icebergs: TmIceberg[];
  densCfg: DensCfg;
  vap: Vap | null;
  /** Last cluster search (F2-11): marks on the footprint. */
  clusters: TmClusters | null;
  market: TmMarket | null;
  account: TmAccount | null;
  execs: TmExec[];
  fills: TmFill[];
  trade: TradeToken | null;
  /** USDT notional per preset key 1-5. */
  presets: number[];
  preset: number;
  /** Ladder price step as a multiple of the tick. */
  stepMult: number;
  hotkeys: HotkeyMap;
  /** Exact size from the position calculator (F2-13) with its side and stop (TERM-01): used instead of the preset
   * until a preset key is pressed. */
  sizeOverride: CalcTicket | null;
  /** Symbol whose saved settings are loaded (F2-12); edits save only after the load. */
  settingsFor: string | null;
  message: { text: string; tone: "ok" | "err" } | null;
  /** Alerts kept by the server (TERM-04); null: not read, or the server has none. */
  alerts: TmAlert[] | null;
  alertSound: boolean;
  /** What has fired, until the owner closes the banner. */
  alertNews: string[];
  /** Last submitted order: its status line follows `tm_exec` for this client id. */
  pending: { clientId: string; text: string } | null;
  setSymbol: (s: string) => void;
  setPreset: (i: number) => void;
  setPresets: (p: number[]) => void;
  setStepMult: (m: number) => void;
  setDensCfg: (c: DensCfg) => void;
  setHotkeys: (m: HotkeyMap) => void;
  say: (text: string, tone: "ok" | "err") => void;
}

export const useTmStore = create<TmStore>((set) => ({
  connected: false,
  instruments: [],
  symbol: "BTCUSDT",
  book: null,
  depth: null,
  tape: [],
  density: null,
  icebergs: [],
  densCfg: DEFAULT_DENS,
  vap: null,
  clusters: null,
  market: null,
  account: null,
  execs: [],
  fills: [],
  trade: null,
  presets: DEFAULT_PRESETS,
  preset: 0,
  stepMult: 1,
  hotkeys: DEFAULT_HOTKEYS,
  sizeOverride: null,
  settingsFor: null,
  message: null,
  alerts: null,
  alertSound: false,
  alertNews: [],
  pending: null,
  setSymbol: (s) => {
    try {
      window.localStorage.setItem(SYMBOL_KEY, s);
    } catch {
      /* ignore */
    }
    set({ symbol: s, book: null, depth: null, tape: [], market: null, stepMult: 1, density: null, icebergs: [], vap: null, clusters: null, densCfg: readDens(s), settingsFor: null, sizeOverride: null });
  },
  setPreset: (i) => set({ preset: i, sizeOverride: null }),
  setPresets: (p) => {
    try {
      window.localStorage.setItem(PRESETS_KEY, JSON.stringify(p));
    } catch {
      /* ignore */
    }
    set({ presets: p });
  },
  setStepMult: (m) => set({ stepMult: m }),
  setDensCfg: (c) =>
    set((st) => {
      try {
        window.localStorage.setItem(DENS_KEY + st.symbol, JSON.stringify(c));
      } catch {
        /* ignore */
      }
      return { densCfg: c };
    }),
  setHotkeys: (m) => set({ hotkeys: m }),
  say: (text, tone) => set({ message: { text, tone } }),
}));

/** Per-symbol terminal settings stored server-side (F2-12, `tm_symbol_settings`). */
export interface SymbolSettings {
  stepMult: number;
  dens: DensCfg;
  presets: number[];
  hotkeys: HotkeyMap;
}

function currentSettings(): SymbolSettings {
  const s = useTmStore.getState();
  return { stepMult: s.stepMult, dens: s.densCfg, presets: s.presets, hotkeys: s.hotkeys };
}

/** Loads the symbol's saved settings; a symbol without a row keeps presets / hotkeys and its local densities. */
async function loadSymbolSettings(symbol: string): Promise<void> {
  const r = await call<TmSetting<Partial<SymbolSettings>>[]>("GET", `/api/tm/symbol_settings?symbol=${encodeURIComponent(symbol)}`);
  const st = useTmStore.getState();
  if (st.symbol !== symbol || r.status !== 200 || !r.data) return; // unreachable: stay on local values, do not save
  const b = r.data[0]?.body ?? {};
  const presets = Array.isArray(b.presets) && b.presets.length === 5 && b.presets.every((x) => typeof x === "number" && x > 0) ? b.presets : st.presets;
  useTmStore.setState({
    stepMult: typeof b.stepMult === "number" && b.stepMult >= 1 ? b.stepMult : st.stepMult,
    densCfg: b.dens ? { ...DEFAULT_DENS, ...b.dens } : st.densCfg,
    presets,
    hotkeys: b.hotkeys ? sanitizeHotkeys(b.hotkeys) : st.hotkeys,
    settingsFor: symbol,
  });
}

let saveTimer: number | undefined;
function scheduleSettingsSave(): void {
  window.clearTimeout(saveTimer);
  saveTimer = window.setTimeout(() => {
    const st = useTmStore.getState();
    if (st.settingsFor !== st.symbol) return;
    void call("POST", "/api/tm/symbol_settings", { symbol: st.symbol, body: currentSettings() });
  }, SETTINGS_SAVE_MS);
}

/** Closed round trips of the UTC day (F2-14); null when unreachable. */
export async function loadDayStats(): Promise<TmDayStats | null> {
  const r = await call<TmDayStats>("GET", "/api/tm/day_stats");
  return r.status === 200 ? r.data : null;
}

/** Table of the density screener (TERM-05); null when unreachable. */
export async function loadScan(): Promise<TmScan | null> {
  const r = await call<TmScan>("GET", "/api/tm/scan");
  return r.status === 200 ? r.data : null;
}

/** Journal rows of the last `days` days, newest first (F2-15); null when unreachable. */
export async function loadJournal(days: number): Promise<TmJournalRow[] | null> {
  const r = await call<TmJournalRow[]>("GET", `/api/tm/journal?days=${days}`);
  return r.status === 200 ? r.data : null;
}

/** Saves a journal note; the error text on refusal. */
export async function saveJournalNote(n: Omit<TmJournalNote, "updated_at">): Promise<string | null> {
  const r = await call<{ error?: string }>("POST", "/api/tm/journal", n);
  return r.status === 200 ? null : (r.data?.error ?? `HTTP ${r.status}`);
}

/** Saved layouts, most recently changed first. `null` when the terminal is unreachable. */
export async function loadLayouts(): Promise<TmSetting<Layout>[] | null> {
  const r = await call<TmSetting<Layout>[]>("GET", "/api/tm/layouts");
  return r.status === 200 && r.data ? r.data : null;
}

export async function saveLayout(name: string, layout: Layout): Promise<boolean> {
  const r = await call("POST", "/api/tm/layouts", { name, body: layout });
  return r.status === 200;
}

export async function deleteLayout(name: string): Promise<boolean> {
  const r = await call("POST", "/api/tm/layouts/delete", { name });
  return r.status === 200;
}

function token(): string | null {
  return useAuthStore.getState().token;
}

async function call<T>(method: "GET" | "POST", path: string, body?: unknown): Promise<{ status: number; data: T | null }> {
  const t = token();
  if (!t) return { status: 401, data: null };
  try {
    const r = await fetch(`${TM_API}${path}`, {
      method,
      headers: { Authorization: `Bearer ${t}`, ...(body === undefined ? {} : { "Content-Type": "application/json" }) },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (r.status === 401) {
      useAuthStore.getState().logout();
      return { status: 401, data: null };
    }
    const data = r.headers.get("content-type")?.includes("json") ? ((await r.json()) as T) : null;
    return { status: r.status, data };
  } catch {
    return { status: 0, data: null };
  }
}

/** Decimal string of `v` on the `step` grid (rounded down), without float noise. */
export function onGrid(v: number, step: string): string {
  const s = Number(step);
  if (!(s > 0) || !Number.isFinite(v)) return "0";
  const decimals = step.includes(".") ? step.split(".")[1].replace(/0+$/, "").length : 0;
  const n = Math.floor(v / s + 1e-9);
  return (n * s).toFixed(decimals);
}

/** Decimal places of a grid step string. */
export function decimalsOf(step: string): number {
  return step.includes(".") ? step.split(".")[1].replace(/0+$/, "").length : 0;
}

export function currentInstrument(): TmInstrument | undefined {
  const { instruments, symbol } = useTmStore.getState();
  return instruments.find((i) => i.symbol === symbol);
}

/** Quantity (decimal string) of the active preset at `price`. */
export function presetQty(price: number): string | null {
  const inst = currentInstrument();
  const { presets, preset, sizeOverride, symbol } = useTmStore.getState();
  if (sizeOverride && sizeOverride.symbol === symbol && Number(sizeOverride.qty) > 0) return sizeOverride.qty;
  if (!inst || !(price > 0)) return null;
  const q = onGrid(presets[preset] / (price * inst.contract_size), inst.lot);
  return Number(q) > 0 ? q : null;
}

function report(r: { status: number; data: TmOrderResult | null }, what: string): boolean {
  const { say } = useTmStore.getState();
  if (r.status === 403) {
    useTmStore.setState({ trade: null });
    try {
      window.sessionStorage.removeItem(TOKEN_KEY);
    } catch {
      /* ignore */
    }
    say("Trading is locked: unlock with the PIN first", "err");
    return false;
  }
  if (!r.data) {
    say(`${what}: terminal unreachable (HTTP ${r.status})`, "err");
    return false;
  }
  if (!r.data.ok) {
    say(`${what}: ${r.data.reason ?? "refused"}`, "err");
    return false;
  }
  return true;
}

export interface OrderInput {
  side: TmSide;
  kind: TmOrderKind;
  price?: number;
  trigger?: number;
  qty?: string;
  tif?: TmTif;
  reduceOnly?: boolean;
}

/** Sends a paper order for the selected symbol. */
export async function placeOrder(o: OrderInput): Promise<boolean> {
  const { trade, symbol, say, book, account, sizeOverride } = useTmStore.getState();
  const inst = currentInstrument();
  if (!inst) return false;
  // Day lock or kill (F2-14): only reduce-only orders pass (the server enforces the same).
  if ((account?.lock || account?.killed) && !o.reduceOnly) {
    say(`Trading is locked for the day: ${account?.lock?.reason ?? "killed"}`, "err");
    return false;
  }
  if (!trade || trade.expiresAt <= Date.now()) {
    say("Trading is locked: unlock with the PIN first", "err");
    return false;
  }
  const ref = o.price ?? o.trigger ?? (o.side === "BUY" ? book?.asks[0]?.[0] : book?.bids[0]?.[0]) ?? 0;
  const qty = o.qty ?? presetQty(ref);
  if (!qty) {
    say("Size is below one lot at this price", "err");
    return false;
  }
  const body = {
    trade_token: trade.token,
    client_id: crypto.randomUUID(),
    symbol,
    side: o.side,
    qty,
    kind: o.kind,
    price: o.price === undefined ? undefined : onGrid(o.price, inst.tick),
    trigger: o.trigger === undefined ? undefined : onGrid(o.trigger, inst.tick),
    tif: o.tif ?? "gtc",
    reduce_only: o.reduceOnly ?? false,
    // Without one the server sets the default stop (TERM-01).
    stop: o.reduceOnly ? undefined : stopOfOrder(sizeOverride, symbol, o.side),
  };
  const what = body.tif === "fok" ? "fok" : o.kind;
  const text = `${o.side} ${qty} ${what}${body.trigger ? ` stop ${body.trigger}` : ""}${body.price ? ` @ ${body.price}` : ""}`;
  useTmStore.setState({ pending: { clientId: body.client_id, text } });
  const r = await call<TmOrderResult>("POST", "/api/tm/order", body);
  const ok = report(r, `${o.side} ${what}`);
  // An exec frame may have beaten the HTTP reply: keep that newer status.
  if (ok && !useTmStore.getState().message?.text.startsWith(`${text}: `)) say(`${text}: ${r.data?.order?.status}`, "ok");
  return ok;
}

/** Status line for an exec event of the last submitted order. */
function execStatus(e: TmExec): { text: string; tone: "ok" | "err" } | null {
  switch (e.kind) {
    case "ack":
      return { text: "open", tone: "ok" };
    case "fill":
      return { text: `filled ${e.qty ?? ""} @ ${e.price ?? ""}${e.remaining ? `, ${e.remaining} left` : ""}`, tone: "ok" };
    case "triggered":
      return { text: "triggered", tone: "ok" };
    case "cancelled":
      return { text: `cancelled${e.reason ? ` (${e.reason})` : ""}`, tone: "ok" };
    case "reject":
      return { text: `rejected: ${e.reason ?? "?"}`, tone: "err" };
    default:
      return null;
  }
}

type TradeListener = (symbol: string, trades: TmTrade[]) => void;
const tradeListeners = new Set<TradeListener>();

/** Raw `tm_trades` batches (oldest first) for live consumers such as the chart. */
export function onTrades(fn: TradeListener): () => void {
  tradeListeners.add(fn);
  return () => {
    tradeListeners.delete(fn);
  };
}

/**
 * The selected symbol while the server refuses to stream it (S-04). Without live prints every footprint / profile
 * poll would walk the venue's REST history again, so the polls wait until the watch is accepted.
 */
let noFeed: string | null = null;

/** Footprint bars (F2-08 API): `bar` 1m/5m/15m/30m/1h, tN, rN; `step` ticks (0 = auto). */
export async function loadFootprint(symbol: string, bar: string, step: number, q: { minutes?: number; from?: number }): Promise<TmFootprint | null> {
  if (symbol === noFeed) return null;
  const win = q.from !== undefined ? `from=${q.from}` : `minutes=${q.minutes ?? 60}`;
  const r = await call<TmFootprint>("GET", `/api/tm/footprint?symbol=${encodeURIComponent(symbol)}&bar=${bar}&step=${step}&${win}`);
  return r.status === 200 ? r.data : null;
}

/** Cluster search over recorded trades (F2-11); stores the answer for the footprint marks. */
export async function searchClusters(p: { bar: string; days: number; metric: string; top: number; dir: string; fromH: number; toH: number }): Promise<string | null> {
  const s = useTmStore.getState().symbol;
  const q = `symbol=${encodeURIComponent(s)}&bar=${p.bar}&days=${p.days}&metric=${p.metric}&top=${p.top}&dir=${p.dir}&from_h=${p.fromH}&to_h=${p.toH}`;
  const r = await call<TmClusters & { error?: string }>("GET", `/api/tm/clusters?${q}`);
  if (r.status === 200 && r.data) {
    useTmStore.setState({ clusters: r.data });
    return null;
  }
  return r.data?.error ?? `HTTP ${r.status}`;
}

/** Volume profile over the last `minutes` at `step` ticks (0 = auto). */
export async function loadProfile(symbol: string, step: number, minutes: number): Promise<TmProfile | null> {
  if (symbol === noFeed) return null;
  const r = await call<TmProfile>("GET", `/api/tm/profile?symbol=${encodeURIComponent(symbol)}&step=${step}&minutes=${minutes}`);
  return r.status === 200 ? r.data : null;
}

/** Public candle history of the venue (served by the terminal, no keys). */
export async function loadKlines(symbol: string, interval: string, limit = 500): Promise<TmKline[] | null> {
  const r = await call<TmKline[]>("GET", `/api/tm/klines?symbol=${encodeURIComponent(symbol)}&interval=${interval}&limit=${limit}`);
  return r.status === 200 && Array.isArray(r.data) ? r.data : null;
}

export async function cancelOrder(clientId: string): Promise<void> {
  report(await call<TmOrderResult>("POST", "/api/tm/cancel", { client_id: clientId }), "Cancel");
}

export async function cancelAll(symbol?: string): Promise<void> {
  const r = await call<TmOrderResult>("POST", "/api/tm/cancel_all", symbol ? { symbol } : {});
  if (report(r, "Cancel all")) useTmStore.getState().say(`Cancelled ${r.data?.events.filter((e) => e.kind === "cancelled").length ?? 0}`, "ok");
}

/** Moves the protecting stop of the open position in the selected symbol (TERM-01). */
export async function moveStop(price: number): Promise<boolean> {
  const { symbol, trade, say } = useTmStore.getState();
  const inst = currentInstrument();
  if (!inst) return false;
  if (!trade) {
    say("Trading is locked: unlock with the PIN first", "err");
    return false;
  }
  const p = toTick(price, inst.tick);
  const ok = report(await call<TmOrderResult>("POST", "/api/tm/stop", { trade_token: trade.token, symbol, price: p }), "Stop");
  if (ok) say(`Stop of ${symbol} moved to ${p}`, "ok");
  return ok;
}

export async function closePosition(): Promise<void> {
  const { symbol, say } = useTmStore.getState();
  const r = await call<TmOrderResult>("POST", "/api/tm/close", { symbol, client_id: crypto.randomUUID() });
  if (report(r, "Close")) say(`Closed ${symbol}`, "ok");
}

export async function reversePosition(): Promise<void> {
  const { symbol, trade, say } = useTmStore.getState();
  if (!trade) {
    say("Trading is locked: unlock with the PIN first", "err");
    return;
  }
  const r = await call<TmOrderResult>("POST", "/api/tm/reverse", { trade_token: trade.token, symbol, client_id: crypto.randomUUID() });
  if (report(r, "Reverse")) say(`Reversed ${symbol}`, "ok");
}

/** Takes the list of the server; what has fired since this browser last looked gets a message and the optional sound. */
function takeAlerts(list: TmAlert[]): void {
  let told: string[] = [];
  try {
    const v = JSON.parse(window.localStorage.getItem(ALERTS_TOLD_KEY) ?? "[]") as unknown;
    if (Array.isArray(v)) told = v.filter((x): x is string => typeof x === "string");
  } catch {
    /* tell them again */
  }
  // another tab may have told it and written the key: this one still has its own list
  const before = useTmStore.getState().alerts;
  const news = freshlyFired(list, before ? firedKeys(before) : told);
  useTmStore.setState({ alerts: list });
  try {
    window.localStorage.setItem(ALERTS_TOLD_KEY, JSON.stringify(firedKeys(list)));
  } catch {
    /* this page only */
  }
  if (news.length === 0) return;
  useTmStore.setState((s) => ({ alertNews: [...s.alertNews, ...news.map((a) => `${a.text}${a.note ? ` (${a.note})` : ""}`)] }));
  if (useTmStore.getState().alertSound) beep(1320);
}

async function loadAlerts(): Promise<void> {
  const r = await call<TmAlert[]>("GET", "/api/tm/alerts");
  if (r.status === 200 && Array.isArray(r.data)) takeAlerts(r.data);
}

export function setAlertSound(on: boolean): void {
  try {
    window.localStorage.setItem(ALERT_SOUND_KEY, on ? "1" : "0");
  } catch {
    /* this page only */
  }
  useTmStore.setState({ alertSound: on });
  if (on) beep(1320);
}

/** Adds an alert; needs the login only, it never sends an order. The reason when it is refused. */
export async function addAlert(symbol: string, body: Record<string, unknown>): Promise<string | null> {
  const r = await call<TmAlertResult>("POST", "/api/tm/alerts", { ...body, id: crypto.randomUUID(), symbol });
  return r.data?.ok ? null : (r.data?.reason ?? `terminal unreachable (HTTP ${r.status})`);
}

export async function alertCommand(what: "arm" | "delete", id: string): Promise<boolean> {
  const r = await call<TmAlertResult>("POST", `/api/tm/alerts/${what}`, { id });
  if (r.data?.ok) return true;
  useTmStore.getState().say(`Alert: ${r.data?.reason ?? `terminal unreachable (HTTP ${r.status})`}`, "err");
  return false;
}

/** PIN -> trade token. */
export async function unlock(pin: string): Promise<{ ok: boolean; message?: string }> {
  const r = await call<TmUnlock & { error?: string }>("POST", "/api/tm/unlock", { pin });
  if (r.status === 200 && r.data?.trade_token) {
    const t = { token: r.data.trade_token, expiresAt: r.data.expires_at };
    try {
      window.sessionStorage.setItem(TOKEN_KEY, JSON.stringify(t));
    } catch {
      /* ignore */
    }
    useTmStore.setState({ trade: t });
    return { ok: true };
  }
  return { ok: false, message: r.data?.error ?? `Unlock failed (HTTP ${r.status})` };
}

export function lockTrading(): void {
  // The server revokes every trade token issued so far (S-03); a copied token stops working too.
  void call("POST", "/api/tm/lock", {});
  try {
    window.sessionStorage.removeItem(TOKEN_KEY);
  } catch {
    /* ignore */
  }
  useTmStore.setState({ trade: null });
}

export async function loadFills(): Promise<void> {
  const r = await call<TmFill[]>("GET", "/api/tm/fills?hours=24");
  if (r.data) useTmStore.setState({ fills: r.data });
}

/** Opens the terminal feed while the page is mounted. */
export function useTmFeed(): void {
  const jwt = useAuthStore((s) => s.token);
  const symbol = useTmStore((s) => s.symbol);
  const stepMult = useTmStore((s) => s.stepMult);
  const densCfg = useTmStore((s) => s.densCfg);

  // One-time client state + instruments.
  useEffect(() => {
    let saved: string | null = null;
    try {
      saved = window.localStorage.getItem(SYMBOL_KEY);
    } catch {
      /* ignore */
    }
    const sym = saved ?? useTmStore.getState().symbol;
    let alertSound = false;
    try {
      alertSound = window.localStorage.getItem(ALERT_SOUND_KEY) === "1";
    } catch {
      /* off */
    }
    useTmStore.setState({ alertSound, trade: readToken(), presets: readPresets(), densCfg: readDens(sym), ...(saved ? { symbol: saved } : {}) });
  }, []);

  useEffect(() => {
    if (!jwt) return;
    void call<TmInstrument[]>("GET", "/api/tm/instruments").then((r) => r.data && useTmStore.setState({ instruments: r.data }));
    void loadFills();
  }, [jwt]);

  // Saved per-symbol settings: load on symbol change, save edits (debounced).
  useEffect(() => {
    if (!jwt) return;
    void loadSymbolSettings(symbol);
  }, [jwt, symbol]);
  useEffect(
    () =>
      useTmStore.subscribe((s, p) => {
        if (s.settingsFor === null || s.settingsFor !== s.symbol || p.settingsFor !== s.settingsFor) return;
        if (s.stepMult !== p.stepMult || s.densCfg !== p.densCfg || s.presets !== p.presets || s.hotkeys !== p.hotkeys) scheduleSettingsSave();
      }),
    [],
  );

  // Watch heartbeat for the selected symbol.
  useEffect(() => {
    if (!jwt) return;
    const density = { mode: densCfg.mode, big: densCfg.big, huge: densCfg.huge, ice_mult: densCfg.iceMult, ice_min: densCfg.iceMin };
    let alive = true;
    // A refused symbol (too many watched, S-04) has no feed: say why, else the page waits for a book forever.
    let refused: string | null = null;
    const settle = () => {
      if (refused !== null && useTmStore.getState().message?.text === refused) useTmStore.setState({ message: null });
      refused = null;
      noFeed = null;
    };
    const watch = () =>
      void call<{ ok: boolean; reason?: string }>("POST", "/api/tm/watch", { symbol, step: stepMult, density }).then((r) => {
        if (!alive || !r.data) return;
        if (r.data.ok) return settle();
        noFeed = symbol;
        refused = `No feed for ${symbol}: ${r.data.reason ?? `HTTP ${r.status}`}`;
        useTmStore.getState().say(refused, "err");
      });
    watch();
    const t = window.setInterval(watch, WATCH_EVERY_MS);
    return () => {
      alive = false;
      settle();
      window.clearInterval(t);
    };
  }, [jwt, symbol, stepMult, densCfg]);

  // Session volume-at-price: last 6 h profile at the ladder step, then live prints.
  useEffect(() => {
    if (!jwt) return;
    let alive = true;
    let busy = false;
    const pacer = new HistoryPacer();
    // A profile does not tell how far back it reaches: more prints than the live ones since the start are older trades.
    let live = 0;
    let seen = 0;
    const offTrades = onTrades((s, trades) => {
      if (s === symbol) live += trades.filter((t) => !t.liq).length;
    });
    useTmStore.setState({ vap: null });
    const load = async () => {
      busy = true;
      const r = await call<TmProfile>("GET", `/api/tm/profile?symbol=${symbol}&step=${stepMult}&minutes=${VAP_MINUTES}`);
      busy = false;
      if (!alive) return;
      const d = r.status === 200 ? r.data : null;
      const older = d ? d.prints - live : 0;
      // the two counts are cut at slightly different moments
      if (older >= seen + VAP_NEWS) seen = older;
      pacer.answer(d?.source ?? null, seen, Date.now());
      if (!d) {
        const vap = useTmStore.getState().vap;
        if (vap) useTmStore.setState({ vap: { ...vap, history: pacer.state } });
        return;
      }
      const levels = new Map<number, { b: number; s: number }>();
      d.levels.forEach((l) => levels.set(Math.floor(l.p / d.step + 1e-9), { b: l.a, s: l.b }));
      useTmStore.setState({ vap: { symbol, step: d.step, levels, history: pacer.state } });
    };
    void load();
    const t = window.setInterval(() => {
      if (!busy && pacer.due(Date.now(), document.hidden)) void load();
    }, VAP_CHECK_MS);
    return () => {
      alive = false;
      offTrades();
      window.clearInterval(t);
    };
  }, [jwt, symbol, stepMult]);

  // WebSocket.
  useEffect(() => {
    if (!jwt) return;
    let alive = true;
    let ws: WebSocket | null = null;
    let retry: number | undefined;
    const connect = () => {
      ws = new WebSocket(`${TM_WS}?token=${encodeURIComponent(jwt)}`);
      ws.binaryType = "arraybuffer";
      ws.onopen = () => {
        useTmStore.setState({ connected: true });
        void loadAlerts();
      };
      ws.onmessage = (e: MessageEvent<ArrayBuffer>) => {
        let msg: TmWsMessage;
        try {
          msg = decode(new Uint8Array(e.data)) as TmWsMessage;
        } catch {
          return;
        }
        const s = useTmStore.getState();
        switch (msg.type) {
          case "tm_book":
            if (msg.data.symbol === s.symbol) useTmStore.setState({ book: msg.data });
            break;
          case "tm_depth":
            if (msg.data.symbol === s.symbol) useTmStore.setState({ depth: applyDepth(s.depth, msg.data) });
            break;
          case "tm_trades":
            tradeListeners.forEach((fn) => fn(msg.data.symbol, msg.data.trades));
            if (s.vap && s.vap.symbol === msg.data.symbol) {
              for (const t of msg.data.trades) {
                if (t.liq) continue;
                const k = Math.floor(t.price / s.vap.step + 1e-9);
                const e = s.vap.levels.get(k) ?? { b: 0, s: 0 };
                if (t.side === "BUY") e.b += t.qty;
                else e.s += t.qty;
                s.vap.levels.set(k, e);
              }
            }
            if (msg.data.symbol === s.symbol) {
              const fresh = [...msg.data.trades].reverse();
              useTmStore.setState({ tape: [...fresh, ...s.tape].slice(0, TAPE_MAX) });
            }
            break;
          case "tm_density":
            if (msg.data.symbol === s.symbol) {
              if (s.densCfg.sound && s.density) {
                const before = new Set(s.density.levels.filter((l) => l.huge).map((l) => l.p));
                if (msg.data.levels.some((l) => l.huge && !before.has(l.p))) beep(660);
              }
              useTmStore.setState({ density: msg.data });
            }
            break;
          case "tm_iceberg":
            if (msg.data.symbol === s.symbol) {
              if (s.densCfg.sound) beep(990);
              const cut = msg.data.ts - ICEBERG_KEEP_MS;
              useTmStore.setState({ icebergs: [msg.data, ...s.icebergs.filter((i) => i.ts >= cut && i.p !== msg.data.p)].slice(0, 50) });
            }
            break;
          case "tm_market":
            if (msg.data.symbol === s.symbol) useTmStore.setState({ market: msg.data });
            break;
          case "tm_account":
            useTmStore.setState({ account: msg.data });
            break;
          case "tm_exec":
            useTmStore.setState({ execs: [msg.data, ...s.execs].slice(0, EXEC_MAX) });
            if (s.pending && s.pending.clientId === msg.data.client_id) {
              const st = execStatus(msg.data);
              if (st) s.say(`${s.pending.text}: ${st.text}`, st.tone);
            }
            if (msg.data.kind === "fill") void loadFills();
            break;
          case "tm_alerts":
            takeAlerts(msg.data);
            break;
        }
      };
      ws.onclose = () => {
        useTmStore.setState({ connected: false });
        if (alive) retry = window.setTimeout(connect, RECONNECT_MS);
      };
    };
    connect();
    return () => {
      alive = false;
      if (retry !== undefined) window.clearTimeout(retry);
      ws?.close();
    };
  }, [jwt]);

  // Drop an expired trade token.
  useEffect(() => {
    const t = window.setInterval(() => {
      const tr = useTmStore.getState().trade;
      if (tr && tr.expiresAt <= Date.now()) lockTrading();
    }, 10_000);
    return () => window.clearInterval(t);
  }, []);
}
