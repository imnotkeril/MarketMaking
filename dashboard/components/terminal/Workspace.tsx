/**
 * F2-12 terminal workspace: a 12 x 12 grid of widgets (ladder, tape, footprint,
 * cluster search, 1-6 candle charts, account + orders, hotkeys) with color link
 * groups. Named layouts live server-side (`tm_layouts`): the active one saves
 * itself on every change, so it survives a reload and opens the same in a
 * second browser (the browser remembers which name it last used; a new
 * browser opens the most recently changed layout).
 */
"use client";

import { useEffect, useRef, useState, type ReactNode } from "react";
import { CandleChart, CHART_INTERVALS, chartInterval } from "@/components/terminal/Chart";
import { ClusterSearch } from "@/components/terminal/ClusterSearch";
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
  defaultLayout,
  followTrading,
  GRID,
  rowsOf,
  isTrading,
  linkedTradingSymbol,
  LINK_GROUPS,
  nudge,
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
/** Smallest row: below it the workspace scrolls instead of squeezing widgets. */
const MIN_ROW_PX = 60;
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
};

function readActive(): string | null {
  try {
    return window.localStorage.getItem(ACTIVE_KEY);
  } catch {
    return null;
  }
}

function writeActive(name: string): void {
  try {
    window.localStorage.setItem(ACTIVE_KEY, name);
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
        <div className="flex h-full flex-col">
          <AccountPanel />
          <div className="min-h-0 flex-1 border-t border-bg-border">
            <OrdersPanel />
          </div>
        </div>
      );
    case "hotkeys":
      return <HotkeyHelp />;
    case "calc":
      return <PositionCalc />;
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
  /** Changes to persist (false while a layout is being loaded). */
  const dirty = useRef(false);
  // rows: the first GRID fill the visible area (but never below MIN_ROW_PX), extra rows scroll
  const area = useRef<HTMLDivElement>(null);
  const [areaH, setAreaH] = useState(0);
  useEffect(() => {
    const el = area.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setAreaH(el.clientHeight));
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
      const want = readActive();
      const row = list.find((r) => r.name === want) ?? list[0];
      const l = row ? sanitize(row.body, sym) : null;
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
    if (!layout || !dirty.current) return;
    const t = window.setTimeout(() => {
      dirty.current = false;
      writeActive(name);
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
    const s = linkedTradingSymbol(l);
    if (s && s !== useTmStore.getState().symbol) useTmStore.getState().setSymbol(s);
    return l;
  };

  const open = async (n: string) => {
    const rows = await loadLayouts();
    const row = rows?.find((r) => r.name === n);
    if (!row) return say(`Layout "${n}" not found`, "err");
    dirty.current = false;
    writeActive(n);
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

  const retargetWidget = (w: Widget, s: string) => {
    if (!layout) return;
    const r = retarget(layout, w.id, s);
    dirty.current = true;
    setLayoutState(r.layout);
    if ((r.trading || isTrading(w)) && s !== symbol) setSymbol(s);
  };

  if (!layout) return <div className="flex-1 p-4 text-sm text-text-muted">Loading workspace…</div>;

  const charts = layout.widgets.filter((w) => w.kind === "chart").length;
  const rows = rowsOf(layout);
  const rowPx = Math.max(MIN_ROW_PX, Math.floor((areaH - (GRID - 1)) / GRID));
  const btn = "rounded px-1.5 text-text-muted hover:bg-bg-secondary hover:text-text-primary";

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <datalist id="tm-symbols">
        {instruments.map((i) => (
          <option key={i.symbol} value={i.symbol} />
        ))}
      </datalist>
      <div className="flex items-center gap-2 border-b border-bg-border px-2 py-1 text-xs font-ui">
        <span className="uppercase tracking-wide text-text-muted">Layout</span>
        <select
          aria-label="Layout"
          value={name}
          onChange={(e) => void open(e.target.value)}
          className="rounded bg-bg-secondary px-1 text-text-primary"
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
        <a href="/terminal/journal" className={btn}>
          Journal
        </a>
        <button type="button" className={cn(btn, edit && "bg-bg-elevated text-text-primary")} onClick={() => setEdit(!edit)}>
          {edit ? "Done" : "Edit"}
        </button>
        {edit && (
          <>
            <span className="text-text-muted">add:</span>
            {WIDGET_KINDS.map((k) => (
              <button
                key={k}
                type="button"
                disabled={k === "chart" && charts >= 6}
                className={cn(btn, "disabled:opacity-40")}
                onClick={() => setLayout((l) => addWidget(l, k, symbol))}
              >
                +{k}
              </button>
            ))}
            <button
              type="button"
              className={btn}
              onClick={() => {
                if (window.confirm("Reset this layout to the default?")) setLayout(() => defaultLayout(symbol));
              }}
            >
              reset
            </button>
          </>
        )}
      </div>
      <div ref={area} className="min-h-0 flex-1 overflow-y-auto overflow-x-hidden">
      <div
        className="grid gap-px bg-bg-border"
        style={{
          gridTemplateColumns: `repeat(${GRID}, minmax(0, 1fr))`,
          gridTemplateRows: `repeat(${rows}, ${rowPx}px)`,
        }}
      >
        {layout.widgets.map((w, i) => (
          <section
            key={w.id}
            data-widget={w.kind}
            className="relative flex min-h-0 min-w-0 flex-col overflow-hidden bg-bg-primary"
            style={{ gridColumn: `${w.x + 1} / span ${w.w}`, gridRow: `${w.y + 1} / span ${w.h}`, zIndex: i + 1 }}
          >
            <div className="flex items-center gap-1.5 border-b border-bg-border px-2 py-0.5 text-[11px] font-ui">
              {w.kind !== "account" && w.kind !== "hotkeys" && w.kind !== "calc" && (
                <GroupDot group={w.group} onChange={(g) => setLayout((l) => patchWidget(l, w.id, { group: g }))} />
              )}
              <span className="uppercase tracking-wide text-text-muted">{TITLE[w.kind]}</span>
              {w.kind === "chart" || isTrading(w) ? (
                <SymbolField value={w.kind === "chart" ? (w.symbol ?? symbol) : symbol} onCommit={(s) => retargetWidget(w, s)} />
              ) : null}
              {w.kind === "chart" &&
                CHART_INTERVALS.map((iv) => (
                  <button
                    key={iv}
                    type="button"
                    onClick={() => setLayout((l) => patchWidget(l, w.id, { interval: iv }))}
                    className={iv === chartInterval(w.interval) ? "rounded bg-bg-secondary px-1 text-text-primary" : "rounded px-1 text-text-muted hover:text-text-primary"}
                  >
                    {iv}
                  </button>
                ))}
              <span className="flex-1" />
              {edit && (
                <span className="flex gap-0.5 text-text-muted">
                  {(
                    [
                      ["←", { x: -1 }],
                      ["→", { x: 1 }],
                      ["↑", { y: -1 }],
                      ["↓", { y: 1 }],
                      ["w−", { w: -1 }],
                      ["w+", { w: 1 }],
                      ["h−", { h: -1 }],
                      ["h+", { h: 1 }],
                    ] as const
                  ).map(([label, d]) => (
                    <button key={label} type="button" className={btn} onClick={() => setLayout((l) => nudge(l, w.id, d))}>
                      {label}
                    </button>
                  ))}
                  <button type="button" aria-label="Remove widget" className={cn(btn, "text-sell")} onClick={() => setLayout((l) => removeWidget(l, w.id))}>
                    ✕
                  </button>
                </span>
              )}
            </div>
            <div className="min-h-0 flex-1">{body(w, setLayout)}</div>
          </section>
        ))}
      </div>
      </div>
    </div>
  );
}
