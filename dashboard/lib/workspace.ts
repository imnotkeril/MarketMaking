/**
 * Terminal workspace model (F2-12): a 12 x 12 grid of widgets with color link
 * groups. Ladder, tape, footprint and cluster search follow the single trading
 * symbol of the feed; charts carry their own symbol. Changing the symbol of a
 * widget retargets every widget of its link group: charts take the new symbol,
 * and a group that holds a trading-bound widget also moves the trading symbol.
 * Pure functions, no imports: tested by `node dashboard/lib/workspace.test.mjs`.
 */

export const GRID = 12;
/** Rows a layout may use: the first GRID rows fill the screen, more scroll below. */
export const MAX_ROWS = 36;
export const MAX_CHARTS = 6;
export const LINK_GROUPS = ["red", "green", "blue", "yellow"] as const;
export type LinkGroup = (typeof LINK_GROUPS)[number];
export const WIDGET_KINDS = ["ladder", "tape", "chart", "footprint", "clusters", "account", "hotkeys", "calc"] as const;
export type WidgetKind = (typeof WIDGET_KINDS)[number];
/** Widgets bound to the feed's trading symbol. */
export const TRADING_KINDS: readonly WidgetKind[] = ["ladder", "tape", "footprint", "clusters"];

export interface Widget {
  id: string;
  kind: WidgetKind;
  group: LinkGroup | null;
  /** Charts only: own symbol and interval. */
  symbol?: string;
  interval?: string;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface Layout {
  v: 1;
  widgets: Widget[];
}

export const isTrading = (w: Widget): boolean => TRADING_KINDS.includes(w.kind);

/** Linked M1 / M5 / H1 charts next to the ladder, tape and footprint, all in the red group. */
export function defaultLayout(symbol: string): Layout {
  const r: LinkGroup = "red";
  return {
    v: 1,
    widgets: [
      { id: "ladder", kind: "ladder", group: r, x: 0, y: 0, w: 3, h: 12 },
      { id: "tape", kind: "tape", group: r, x: 3, y: 0, w: 2, h: 12 },
      { id: "c1", kind: "chart", group: r, symbol, interval: "1m", x: 5, y: 0, w: 4, h: 6 },
      { id: "c2", kind: "chart", group: r, symbol, interval: "5m", x: 9, y: 0, w: 3, h: 3 },
      { id: "c3", kind: "chart", group: r, symbol, interval: "1h", x: 9, y: 3, w: 3, h: 3 },
      { id: "fp", kind: "footprint", group: r, x: 5, y: 6, w: 4, h: 6 },
      { id: "acct", kind: "account", group: null, x: 9, y: 6, w: 3, h: 6 },
    ],
  };
}

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, Math.round(v)));

/** Repairs a layout read from storage; `null` when it is not one. */
export function sanitize(raw: unknown, symbol: string): Layout | null {
  if (!raw || typeof raw !== "object") return null;
  const ws = (raw as { widgets?: unknown }).widgets;
  if (!Array.isArray(ws)) return null;
  const out: Widget[] = [];
  const ids = new Set<string>();
  let charts = 0;
  for (const it of ws) {
    if (!it || typeof it !== "object") continue;
    const o = it as Partial<Widget>;
    if (!o.kind || !WIDGET_KINDS.includes(o.kind)) continue;
    if (o.kind === "chart" && ++charts > MAX_CHARTS) continue;
    const id = typeof o.id === "string" && o.id && !ids.has(o.id) ? o.id : `w${out.length}_${Math.random().toString(36).slice(2, 7)}`;
    ids.add(id);
    const w = clamp(Number(o.w) || 3, 1, GRID);
    const h = clamp(Number(o.h) || 3, 1, MAX_ROWS);
    out.push({
      id,
      kind: o.kind,
      group: o.group && LINK_GROUPS.includes(o.group) ? o.group : null,
      ...(o.kind === "chart" ? { symbol: typeof o.symbol === "string" && o.symbol ? o.symbol : symbol, interval: typeof o.interval === "string" ? o.interval : "1m" } : {}),
      x: clamp(Number(o.x) || 0, 0, GRID - w),
      y: clamp(Number(o.y) || 0, 0, MAX_ROWS - h),
      w,
      h,
    });
  }
  return { v: 1, widgets: unstack(out) };
}

const overlaps = (a: Widget, b: Widget) => a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y;

/** Moves every widget that overlaps an earlier one to the first free spot (below, if the screen is full). */
export function unstack(ws: Widget[]): Widget[] {
  const placed: Widget[] = [];
  for (const w of ws) {
    placed.push(placed.some((o) => overlaps(o, w)) ? { ...w, ...freeSpot({ v: 1, widgets: placed }, w.w, w.h) } : w);
  }
  return placed;
}

/** Rows the layout spans (at least GRID). */
export function rowsOf(layout: Layout): number {
  return Math.max(GRID, ...layout.widgets.map((w) => w.y + w.h));
}

/** Widgets that move with `id`: its link group, or itself alone. */
export function linked(layout: Layout, id: string): Widget[] {
  const me = layout.widgets.find((w) => w.id === id);
  if (!me) return [];
  return me.group === null ? [me] : layout.widgets.filter((w) => w.group === me.group);
}

/**
 * Sets `symbol` on the link group of widget `id`. `trading` is true when the
 * group holds a trading-bound widget: the caller then moves the feed's symbol.
 */
export function retarget(layout: Layout, id: string, symbol: string): { layout: Layout; trading: boolean } {
  const group = linked(layout, id);
  const ids = new Set(group.map((w) => w.id));
  const trading = group.some(isTrading);
  return {
    trading,
    layout: { ...layout, widgets: layout.widgets.map((w) => (ids.has(w.id) && w.kind === "chart" ? { ...w, symbol } : w)) },
  };
}

/** The trading symbol moved (symbol picker, ladder group): charts linked to a trading widget follow. */
export function followTrading(layout: Layout, symbol: string): Layout {
  const groups = new Set(layout.widgets.filter((w) => isTrading(w) && w.group !== null).map((w) => w.group));
  let changed = false;
  const widgets = layout.widgets.map((w) => {
    if (w.kind !== "chart" || w.group === null || !groups.has(w.group) || w.symbol === symbol) return w;
    changed = true;
    return { ...w, symbol };
  });
  return changed ? { ...layout, widgets } : layout;
}

/** Symbol of a chart linked to a trading widget: the layout's trading symbol, if it has one. */
export function linkedTradingSymbol(layout: Layout): string | null {
  const groups = new Set(layout.widgets.filter((w) => isTrading(w) && w.group !== null).map((w) => w.group));
  return layout.widgets.find((w) => w.kind === "chart" && w.group !== null && groups.has(w.group) && w.symbol)?.symbol ?? null;
}

/** First free top-left cell for a `w` x `h` widget (scan by rows), else the origin. */
export function freeSpot(layout: Layout, w: number, h: number): { x: number; y: number } {
  const busy = (x: number, y: number) =>
    layout.widgets.some((o) => x < o.x + o.w && x + w > o.x && y < o.y + o.h && y + h > o.y);
  for (let y = 0; y <= MAX_ROWS - h; y++) for (let x = 0; x <= GRID - w; x++) if (!busy(x, y)) return { x, y };
  return { x: 0, y: Math.max(0, MAX_ROWS - h) };
}

/** Adds a widget of `kind` (charts capped at [`MAX_CHARTS`]). */
export function addWidget(layout: Layout, kind: WidgetKind, symbol: string): Layout {
  if (kind === "chart" && layout.widgets.filter((w) => w.kind === "chart").length >= MAX_CHARTS) return layout;
  const size = { w: 3, h: 4 };
  const at = freeSpot(layout, size.w, size.h);
  const id = `${kind}_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 5)}`;
  const wdg: Widget = { id, kind, group: kind === "account" || kind === "hotkeys" || kind === "calc" ? null : "red", ...at, ...size, ...(kind === "chart" ? { symbol, interval: "1m" } : {}) };
  return { ...layout, widgets: [...layout.widgets, wdg] };
}

/** Moves / resizes widget `id` by deltas, kept inside the grid. */
export function nudge(layout: Layout, id: string, d: { x?: number; y?: number; w?: number; h?: number }): Layout {
  return {
    ...layout,
    widgets: layout.widgets.map((o) => {
      if (o.id !== id) return o;
      const w = clamp(o.w + (d.w ?? 0), 1, GRID);
      const h = clamp(o.h + (d.h ?? 0), 1, MAX_ROWS);
      return { ...o, w, h, x: clamp(o.x + (d.x ?? 0), 0, GRID - w), y: clamp(o.y + (d.y ?? 0), 0, MAX_ROWS - h) };
    }),
  };
}

export function patchWidget(layout: Layout, id: string, p: Partial<Widget>): Layout {
  return { ...layout, widgets: layout.widgets.map((o) => (o.id === id ? { ...o, ...p } : o)) };
}

export function removeWidget(layout: Layout, id: string): Layout {
  return { ...layout, widgets: layout.widgets.filter((o) => o.id !== id) };
}

/** Hotkey actions (CScalp default map, F2-00) and their keys (`KeyboardEvent.key`, lowercased). */
export const HOTKEY_ACTIONS = [
  ["buyBid", "buy limit @ bid"],
  ["sellAsk", "sell limit @ ask"],
  ["buyMkt", "buy market"],
  ["sellMkt", "sell market"],
  ["reverse", "reverse"],
  ["close", "close position"],
  ["cancelAll", "cancel all"],
  ["stop", "stop at cursor"],
  ["stepUp", "ladder step +"],
  ["stepDown", "ladder step −"],
  ["center", "center ladder"],
] as const;
export type HotkeyAction = (typeof HOTKEY_ACTIONS)[number][0];
export type HotkeyMap = Record<HotkeyAction, string>;

export const DEFAULT_HOTKEYS: HotkeyMap = {
  buyBid: "a",
  sellAsk: "s",
  buyMkt: "t",
  sellMkt: "y",
  reverse: "r",
  close: "d",
  cancelAll: " ",
  stop: "v",
  stepUp: "+",
  stepDown: "-",
  center: "c",
};

/** Action bound to `key`; `=` also steps up while `+` is bound (unshifted plus key). Digits 1-5 stay size presets. */
export function actionFor(map: HotkeyMap, key: string): HotkeyAction | null {
  const k = key.toLowerCase();
  for (const [a] of HOTKEY_ACTIONS) if (map[a] === k) return a;
  if (k === "=" && map.stepUp === "+") return "stepUp";
  return null;
}

/** A bindable key: one printable character (no Shift/Tab/Enter/F-keys), not a size preset digit. */
export const bindableKey = (k: string) => k.length === 1 && !/^[1-5]$/.test(k);

/**
 * Merges a stored map over the defaults. `""` means unbound and is kept
 * (it is not replaced by the default key); a key bound twice keeps only
 * its first action.
 */
export function sanitizeHotkeys(raw: unknown): HotkeyMap {
  const out: HotkeyMap = { ...DEFAULT_HOTKEYS };
  if (raw && typeof raw === "object") {
    for (const [a] of HOTKEY_ACTIONS) {
      const v = (raw as Record<string, unknown>)[a];
      if (typeof v === "string" && (v === "" || bindableKey(v))) out[a] = v.toLowerCase();
    }
  }
  const seen = new Set<string>();
  for (const [a] of HOTKEY_ACTIONS) {
    if (out[a] === "") continue;
    if (seen.has(out[a])) out[a] = "";
    else seen.add(out[a]);
  }
  return out;
}
