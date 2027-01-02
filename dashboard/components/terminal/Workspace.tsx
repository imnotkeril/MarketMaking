/**
 * F2-12 terminal workspace: a 24 x 24 grid of widgets (ladder, tape, footprint,
 * cluster search, 1-6 candle charts, account + orders, hotkeys) with color link
 * groups. Named layouts live server-side (`tm_layouts`): the active one saves
 * itself on every change, so it survives a reload and opens the same in a
 * second browser (the browser remembers which name it last used; a new
 * browser opens the most recently changed layout).
 *
 * Widgets move by dragging their header and resize from the right / bottom /
 * left edges and corners (react-grid-layout, vertical compaction); "Lock"
 * freezes the geometry. The first 24 rows fill the visible height, a layout
 * taller than that scrolls.
 */
"use client";

import "react-grid-layout/css/styles.css";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { GridLayout, verticalCompactor, type Layout as GridItems } from "react-grid-layout";
import { Alerts } from "@/components/terminal/Alerts";
import { CandleChart, CHART_INTERVALS, chartInterval } from "@/components/terminal/Chart";
import { ClusterSearch } from "@/components/terminal/ClusterSearch";
import { DensityScreener } from "@/components/terminal/DensityScreener";
import { Footprint } from "@/components/terminal/Footprint";
import { PositionCalc } from "@/components/terminal/PositionCalc";
import { Ladder } from "@/components/terminal/Ladder";
import { LadderSettings } from "@/components/terminal/LadderSettings";
import { Tape } from "@/components/terminal/Tape";
import { AccountPanel, HotkeyHelp, OrdersPanel } from "@/components/terminal/TerminalPanels";
import { deleteLayout, loadLayouts, saveLayout, useTmStore } from "@/lib/tmApi";
import { cn } from "@/lib/utils";
import {
  addWidget,
  applyGeometry,
  defaultLayout,
  followTrading,
  GRID,
  isTrading,
  linkedTradingSymbol,
  LINK_GROUPS,
  MAX_ROWS,
  MIN_H,
  MIN_W,
  patchWidget,
  removeWidget,
  retarget,
  sanitize,
  WIDGET_KINDS,
  type Layout,
  type LinkGroup,
  type Widget,
  type WidgetKind,
} from "@/lib/workspace";

const ACTIVE_KEY = "mm_tm_layout";
const LOCK_KEY = "mm_tm_layout_lock";
/** Smallest row: below it the workspace scrolls instead of squeezing widgets. */
const MIN_ROW_PX = 28;
/** Gap between widgets, px. */
const GAP = 2;
/** Waits between layout-list retries before falling back to the default. */
const RETRY_MS = [1000, 2000, 4000];
const DEFAULT_NAME = "Default";
const SAVE_MS = 600;

const GROUP_COLOR: Record<LinkGroup, string> = { red: "#ff5c5c", green: "#3ddc84", blue: "#5b9dff", yellow: "#f5c542" };
const TITLE: Record<WidgetKind, string> = {
  ladder: "DOM · paper",
  tape: "Tape",
  chart: "Chart",
  footprint: "Footprint",
  clusters: "Clusters",
  account: "Account · orders",
  hotkeys: "Hotkeys",
  calc: "Position calc",
  alerts: "Alerts",
  screener: "Density screener",
};

function readKey(key: string): string | null {
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

function writeKey(key: string, value: string): void {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    /* ignore */
  }
}

/** Link-group picker: a dot per color plus "none". */
function GroupDot({ group, onChange }: { group: LinkGroup | null; onChange: (g: LinkGroup | null) => void }) {
  const [open, setOpen] = useState(false);
  return (
    <span className="relative">
      <button
        type="button"
        title="Link group"
        aria-label={`Link group ${group ?? "none"}`}
        onClick={() => setOpen(!open)}
        className="block h-3 w-3 rounded-full border border-bg-border"
        style={{ background: group ? GROUP_COLOR[group] : "transparent" }}
      />
      {open && (
        <span className="absolute left-0 top-4 z-30 flex gap-1 rounded border border-bg-border bg-bg-elevated p-1">
          {[...LINK_GROUPS, null].map((g) => (
            <button
              key={g ?? "none"}
              type="button"
              aria-label={`Set link ${g ?? "none"}`}
              onClick={() => {
                onChange(g);
                setOpen(false);
              }}
              className="h-3 w-3 rounded-full border border-bg-border"
              style={{ background: g ? GROUP_COLOR[g] : "transparent" }}
            />
          ))}
        </span>
      )}
    </span>
  );
}

/** Symbol field of a widget header: commits on Enter / blur when the symbol is listed. */
function SymbolField({ value, onCommit }: { value: string; onCommit: (s: string) => void }) {
  const instruments = useTmStore((s) => s.instruments);
  const [text, setText] = useState(value);
  useEffect(() => setText(value), [value]);
  const commit = () => {
    const s = text.trim().toUpperCase();
    if (s !== value && instruments.some((i) => i.symbol === s)) onCommit(s);
    else setText(value);
  };
  return (
    <input
      value={text}
      list="tm-symbols"
      aria-label="Widget symbol"
      onChange={(e) => setText(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
      className="w-24 rounded bg-bg-secondary px-1 font-data text-text-primary outline-none"
    />
  );
}

function body(w: Widget, setLayout: (f: (l: Layout) => Layout) => void): ReactNode {
  switch (w.kind) {
    case "ladder":
      return (
        <div className="flex h-full flex-col">
          <LadderSettings />
          <div className="min-h-0 flex-1">
            <Ladder />
          </div>
        </div>
      );
    case "tape":
      return <Tape />;
    case "chart":
      return (
        <CandleChart
          bare
          symbol={w.symbol}
          interval={w.interval}
          onInterval={(v) => setLayout((l) => patchWidget(l, w.id, { interval: v }))}
        />
      );
    case "footprint":
      return <Footprint />;
    case "clusters":
      return <ClusterSearch />;
    case "account":
      return (
        // short widget: the whole column scrolls, the orders list keeps a usable height
        <div className="flex h-full flex-col overflow-y-auto">
          <AccountPanel />
          <div className="flex min-h-[160px] flex-1 flex-col border-t border-bg-border">
            <OrdersPanel />
          </div>
        </div>
      );
    case "hotkeys":
      return <HotkeyHelp />;
    case "calc":
      return <PositionCalc />;
    case "alerts":
      return <Alerts />;
    case "screener":
      return <DensityScreener />;
  }
}

export function Workspace() {
  const symbol = useTmStore((s) => s.symbol);
  const setSymbol = useTmStore((s) => s.setSymbol);
  const instruments = useTmStore((s) => s.instruments);
  const say = useTmStore((s) => s.say);
  const [names, setNames] = useState<string[]>([]);
  const [name, setName] = useState<string>(DEFAULT_NAME);
  const [layout, setLayoutState] = useState<Layout | null>(null);
  const [edit, setEdit] = useState(false);
  const [locked, setLocked] = useState(false);
  useEffect(() => setLocked(readKey(LOCK_KEY) === "1"), []);
  /** Changes to persist (false while a layout is being loaded). */
  const dirty = useRef(false);
  /** The layout list could not be read: the shown default must not overwrite a stored layout (R-10). */
  const unsafe = useRef(false);
  // rows: the first GRID fill the visible area (but never below MIN_ROW_PX), extra rows scroll
  const area = useRef<HTMLDivElement>(null);
  const [areaH, setAreaH] = useState(0);
  const [areaW, setAreaW] = useState(0);
  useEffect(() => {
    const el = area.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      setAreaH(el.clientHeight);
      setAreaW(el.clientWidth);
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [layout === null]); // eslint-disable-line react-hooks/exhaustive-deps -- the area mounts once the layout is loaded

  const setLayout = (f: (l: Layout) => Layout) => {
    dirty.current = true;
    setLayoutState((l) => (l ? f(l) : l));
  };

  // Load the layout list once; open the one this browser used last, else the newest, else the default.
  useEffect(() => {
    let alive = true;
    // retry: the terminal may be restarting or the login token not ready yet
    const load = async () => {
      for (const wait of RETRY_MS) {
        const rows = await loadLayouts();
        if (rows !== null || !alive) return rows;
        await new Promise((r) => window.setTimeout(r, wait));
      }
      return loadLayouts();
    };
    void load().then((rows) => {
      if (!alive) return;
      const sym = useTmStore.getState().symbol;
      const list = rows ?? [];
      setNames(list.map((r) => r.name));
      const want = readKey(ACTIVE_KEY);
      const row = list.find((r) => r.name === want) ?? list[0];
      const l = row ? sanitize(row.body, sym) : null;
      unsafe.current = rows === null;
      dirty.current = rows !== null && !row; // first run: store the default
      setName(row?.name ?? DEFAULT_NAME);
      setLayoutState(l ? adopt(l) : defaultLayout(sym));
      if (rows === null) say("Layouts: terminal unreachable, using the default (not saved)", "err");
    });
    return () => {
      alive = false;
    };
  }, [say]);

  // Persist the active layout (debounced).
  useEffect(() => {
    if (!layout || !dirty.current || unsafe.current) return;
    const t = window.setTimeout(() => {
      dirty.current = false;
      writeKey(ACTIVE_KEY, name);
      void saveLayout(name, layout).then((ok) => {
        if (!ok) say(`Layout "${name}" not saved`, "err");
        else setNames((n) => (n.includes(name) ? n : [name, ...n]));
      });
    }, SAVE_MS);
    return () => window.clearTimeout(t);
  }, [layout, name, say]);

  // Trading symbol moved (picker, ladder group): linked charts follow.
  useEffect(() => {
    setLayoutState((l) => {
      if (!l) return l;
      const n = followTrading(l, symbol);
      if (n !== l) dirty.current = true;
      return n;
    });
  }, [symbol]);

  /** A loaded layout brings its trading symbol (charts linked to the ladder group). */
  const adopt = (l: Layout) => {
    const s = linkedTradingSymbol(l, useTmStore.getState().instruments.map((i) => i.symbol));
    if (s && s !== useTmStore.getState().symbol) useTmStore.getState().setSymbol(s);
    return l;
  };

  const open = async (n: string) => {
    const rows = await loadLayouts();
    const row = rows?.find((r) => r.name === n);
    if (!row) return say(`Layout "${n}" not found`, "err");
    // an edit still waiting for its debounce goes to the old layout first (R-10)
    if (dirty.current && layout && !unsafe.current) void saveLayout(name, layout);
    unsafe.current = false;
    dirty.current = false;
    writeKey(ACTIVE_KEY, n);
    setName(n);
    const l = sanitize(row.body, useTmStore.getState().symbol);
    setLayoutState(l ? adopt(l) : defaultLayout(useTmStore.getState().symbol));
  };

  const saveAs = () => {
    const n = window.prompt("Layout name (letters, digits, space, _-.)", `${name} copy`)?.trim();
    if (!n || !layout) return;
    if (n.length > 40 || !/^[A-Za-z0-9 _.-]+$/.test(n)) return say("Layout name: 1-40 letters, digits, space, _-.", "err");
    dirty.current = true;
    setName(n);
    setLayoutState({ ...layout });
  };

  const remove = async () => {
    if (!window.confirm(`Delete layout "${name}"?`)) return;
    if (!(await deleteLayout(name))) return say(`Layout "${name}" not deleted`, "err");
    const rest = names.filter((x) => x !== name);
    setNames(rest);
    if (rest.length > 0) await open(rest[0]);
    else {
      dirty.current = true;
      setName(DEFAULT_NAME);
      setLayoutState(defaultLayout(symbol));
    }
  };

  /** Drag / resize result from the grid: stored only when a widget really moved. */
  const onGrid = (items: GridItems) =>
    setLayoutState((l) => {
      if (!l) return l;
      const n = applyGeometry(l, items);
      if (n !== l) dirty.current = true;
      return n;
    });

  const toggleLock = () => {
    writeKey(LOCK_KEY, locked ? "0" : "1");
    setLocked(!locked);
  };

  const retargetWidget = (w: Widget, s: string) => {
    if (!layout) return;
    const r = retarget(layout, w.id, s);
    dirty.current = true;
    setLayoutState(r.layout);
    if ((r.trading || isTrading(w)) && s !== symbol) setSymbol(s);
  };

  if (!layout) return <div className="flex-1 p-4 text-sm text-text-muted">Loading workspace…</div>;

  const charts = layout.widgets.filter((w) => w.kind === "chart").length;
  const rowPx = Math.max(MIN_ROW_PX, Math.floor((areaH - (GRID - 1) * GAP) / GRID));
  const btn = "rounded px-2 py-0.5 text-text-secondary hover:bg-bg-tertiary hover:text-text-primary";
  const items: GridItems = layout.widgets.map((w) => ({ i: w.id, x: w.x, y: w.y, w: w.w, h: w.h, minW: MIN_W, minH: MIN_H }));

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <datalist id="tm-symbols">
        {instruments.map((i) => (
          <option key={i.symbol} value={i.symbol} />
        ))}
      </datalist>
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1 border-b border-bg-border bg-bg-secondary px-3 py-1 text-sm font-ui">
        <span className="text-xs uppercase tracking-wide text-text-muted">Layout</span>
        <select
          aria-label="Layout"
          value={name}
          onChange={(e) => void open(e.target.value)}
          className="rounded border border-bg-border bg-bg-primary px-1.5 py-0.5 text-text-primary"
        >
          {(names.includes(name) ? names : [name, ...names]).map((n) => (
            <option key={n} value={n}>
              {n}
            </option>
          ))}
        </select>
        <button type="button" className={btn} onClick={saveAs}>
          Save as…
        </button>
        <button type="button" className={btn} onClick={() => void remove()}>
          Delete
        </button>
        <span className="h-4 w-px bg-bg-border" />
        <button type="button" className={cn(btn, edit && "bg-bg-tertiary text-text-primary")} onClick={() => setEdit(!edit)} aria-expanded={edit}>
          + Widgets
        </button>
        <button
          type="button"
          className={btn}
          onClick={() => {
            if (window.confirm("Reset this layout to the default?")) setLayout(() => defaultLayout(symbol));
          }}
        >
          Reset
        </button>
        <button
          type="button"
          title={locked ? "Layout locked: unlock to drag and resize widgets" : "Drag a widget by its header, resize from its edges; lock to freeze"}
          className={cn(btn, locked && "text-warn")}
          onClick={toggleLock}
        >
          {locked ? "Locked" : "Lock"}
        </button>
        <span className="h-4 w-px bg-bg-border" />
        <a href="/terminal/journal" className={btn}>
          Journal
        </a>
        {!locked && <span className="ml-auto hidden text-xs text-text-muted xl:inline">drag header to move · drag edges to resize</span>}
        {edit && (
          <div className="flex w-full flex-wrap items-center gap-1 pb-0.5">
            <span className="text-xs text-text-muted">add:</span>
            {WIDGET_KINDS.map((k) => (
              <button
                key={k}
                type="button"
                disabled={k === "chart" && charts >= 6}
                className={cn(btn, "border border-bg-border disabled:opacity-40")}
                onClick={() => setLayout((l) => addWidget(l, k, symbol))}
              >
                {TITLE[k]}
              </button>
            ))}
          </div>
        )}
      </div>
      <div ref={area} className="tm-grid min-h-0 flex-1 overflow-y-auto overflow-x-hidden bg-bg-border">
        {areaW > 0 && (
          <GridLayout
            width={areaW}
            layout={items}
            gridConfig={{ cols: GRID, rowHeight: rowPx, margin: [GAP, GAP], containerPadding: [0, 0], maxRows: MAX_ROWS }}
            dragConfig={{ enabled: !locked, handle: ".tm-drag", cancel: "input,select,button,textarea,a,.tm-nodrag", threshold: 4 }}
            resizeConfig={{ enabled: !locked, handles: ["se", "sw", "e", "w", "s"] }}
            compactor={verticalCompactor}
            onLayoutChange={onGrid}
          >
            {layout.widgets.map((w) => (
              <section key={w.id} data-widget={w.kind} className="flex min-h-0 min-w-0 flex-col overflow-hidden bg-bg-primary">
                <div
                  className={cn(
                    "tm-drag flex shrink-0 items-center gap-1.5 overflow-hidden whitespace-nowrap border-b border-bg-border bg-bg-secondary px-2 py-0.5 text-[11px] font-ui",
                    !locked && "cursor-move",
                  )}
                >
                  {w.kind !== "account" && w.kind !== "hotkeys" && w.kind !== "calc" && w.kind !== "alerts" && w.kind !== "screener" && (
                    <GroupDot group={w.group} onChange={(g) => setLayout((l) => patchWidget(l, w.id, { group: g }))} />
                  )}
                  <span className="uppercase tracking-wide text-text-secondary">{TITLE[w.kind]}</span>
                  {w.kind === "chart" || isTrading(w) ? (
                    <SymbolField value={w.kind === "chart" ? (w.symbol ?? symbol) : symbol} onCommit={(s) => retargetWidget(w, s)} />
                  ) : null}
                  {w.kind === "chart" &&
                    CHART_INTERVALS.map((iv) => (
                      <button
                        key={iv}
                        type="button"
                        onClick={() => setLayout((l) => patchWidget(l, w.id, { interval: iv }))}
                        className={iv === chartInterval(w.interval) ? "rounded bg-bg-tertiary px-1 text-text-primary" : "rounded px-1 text-text-muted hover:text-text-primary"}
                      >
                        {iv}
                      </button>
                    ))}
                  <span className="flex-1" />
                  {edit && (
                    <button type="button" aria-label="Remove widget" title="Remove widget" className="rounded px-1 text-text-muted hover:text-sell" onClick={() => setLayout((l) => removeWidget(l, w.id))}>
                      ✕
                    </button>
                  )}
                </div>
                <div className="min-h-0 flex-1">{body(w, setLayout)}</div>
              </section>
            ))}
          </GridLayout>
        )}
      </div>
    </div>
  );
}
