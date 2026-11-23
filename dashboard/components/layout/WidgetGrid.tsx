/**
 * WidgetGrid — reusable editable dashboard grid engine.
 *
 * Any page passes a `gridId` (persistence namespace) and a `widgets` array;
 * it gets drag, resize, arrange, add/remove, lock, and reload-persistence for
 * free. Wraps react-grid-layout v2 (ResponsiveGridLayout) and a small toolbar.
 * Widgets are added/removed only via the toolbar's checkbox menu (no per-panel
 * close button).
 *
 * Geometry, hidden set, and lock state live in `layoutStore` keyed by gridId.
 * Hidden widgets are removed from the DOM but their geometry is preserved (see
 * `mergeHidden`) so re-adding restores their previous position. New widget keys
 * with no saved geometry fall back to their `default` LayoutItem (see
 * `ensureItems`) so nothing renders at 0×0.
 */
"use client";

import "react-grid-layout/css/styles.css";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  ResponsiveGridLayout,
  type Layout,
  type LayoutItem,
  type ResponsiveLayouts,
} from "react-grid-layout";
import { useLayoutStore, type GridState } from "@/stores/layoutStore";
import { cn } from "@/lib/utils";

export interface WidgetDef {
  key: string;
  title: string;
  node: React.ReactNode;
  /** Default lg-grid geometry; also the re-add / fallback position. */
  default: LayoutItem;
}

interface WidgetGridProps {
  gridId: string;
  widgets: WidgetDef[];
  /** Extra controls rendered at the start of the toolbar (e.g. a layout preset switch). */
  toolbarExtra?: React.ReactNode;
}

const COLS = { lg: 12, md: 12, sm: 6 };
const BREAKPOINTS = { lg: 1200, md: 996, sm: 0 };
const ROW_HEIGHT = 56;

/** Build default lg/md/sm layouts from each widget's `default` geometry. */
function buildDefaults(widgets: WidgetDef[]): ResponsiveLayouts {
  const lg = widgets.map((w) => ({ ...w.default }));
  const md = widgets.map((w) => ({ ...w.default }));
  const sm = widgets.map((w, i) => ({ ...w.default, x: 0, y: i * 6, w: 6 }));
  return { lg: lg as Layout, md: md as Layout, sm: sm as Layout };
}

/** Guarantee every widget has an item in each breakpoint (fallback to default). */
function ensureItems(
  layouts: ResponsiveLayouts,
  widgets: WidgetDef[],
  defaults: ResponsiveLayouts,
): ResponsiveLayouts {
  const out: ResponsiveLayouts = {};
  for (const bp of Object.keys(defaults)) {
    const saved = (layouts[bp] as Layout | undefined) ?? [];
    const present = new Set(saved.map((it) => it.i));
    const missing = (defaults[bp] as Layout).filter(
      (it) => !present.has(it.i) && widgets.some((w) => w.key === it.i),
    );
    out[bp] = [...saved, ...missing] as Layout;
  }
  return out;
}

/** Re-attach geometry of hidden widgets RGL drops from `onLayoutChange`. */
function mergeHidden(
  next: ResponsiveLayouts,
  prev: ResponsiveLayouts,
  hidden: string[],
): ResponsiveLayouts {
  if (hidden.length === 0) return next;
  const out: ResponsiveLayouts = {};
  for (const bp of Object.keys(next)) {
    const nextItems = (next[bp] as Layout) ?? [];
    const presentInNext = new Set(nextItems.map((it) => it.i));
    const keep = ((prev[bp] as Layout | undefined) ?? []).filter(
      (it) => hidden.includes(it.i) && !presentInNext.has(it.i),
    );
    out[bp] = [...nextItems, ...keep] as Layout;
  }
  return out;
}

export function WidgetGrid({ gridId, widgets, toolbarExtra }: WidgetGridProps) {
  // Measure the real container (own observer: always tracks the actual width).
  const containerRef = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const update = () => setWidth(Math.floor(el.getBoundingClientRect().width));
    update();
    const ro = new ResizeObserver(update);
    ro.observe(el);
    window.addEventListener("resize", update);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", update);
    };
  }, []);
  const [hydrated, setHydrated] = useState(false);

  const defaults = useMemo(() => buildDefaults(widgets), [widgets]);

  const grid = useLayoutStore((s) => s.grids[gridId]);
  const ensureGrid = useLayoutStore((s) => s.ensureGrid);
  const setLayouts = useLayoutStore((s) => s.setLayouts);
  const toggleWidget = useLayoutStore((s) => s.toggleWidget);
  const toggleLock = useLayoutStore((s) => s.toggleLock);
  const reset = useLayoutStore((s) => s.reset);

  // Swap persisted state in after mount (skipHydration avoids SSR mismatch).
  useEffect(() => {
    void useLayoutStore.persist.rehydrate();
    setHydrated(true);
  }, []);

  // Initialize this grid's entry from defaults once (no-op if persisted).
  useEffect(() => {
    if (!hydrated) return;
    ensureGrid(gridId, { layouts: defaults, hidden: [], locked: false });
  }, [hydrated, gridId, ensureGrid, defaults]);

  // Until the entry exists, render from defaults (matches the server render).
  const state: GridState = grid ?? { layouts: defaults, hidden: [], locked: false };
  const { layouts, hidden, locked } = state;

  const effLayouts = useMemo(
    () => ensureItems(layouts, widgets, defaults),
    [layouts, widgets, defaults],
  );

  const visible = widgets.filter((w) => !hidden.includes(w.key));

  const onLayoutChange = (_current: Layout, all: ResponsiveLayouts) => {
    setLayouts(gridId, mergeHidden(all, layouts, hidden));
  };

  return (
    <div className="p-2">
      <Toolbar
        extra={toolbarExtra}
        widgets={widgets}
        hidden={hidden}
        locked={locked}
        onToggleWidget={(k) => toggleWidget(gridId, k)}
        onToggleLock={() => toggleLock(gridId)}
        onReset={() => reset(gridId)}
      />

      <div ref={containerRef} className="w-full">
      {width === 0 ? null : visible.length === 0 ? (
        <div className="flex h-40 items-center justify-center rounded-sm border border-dashed border-bg-border text-text-muted font-ui text-sm">
          No widgets — add some from the toolbar.
        </div>
      ) : (
        <ResponsiveGridLayout
          width={width}
          layouts={effLayouts}
          breakpoints={BREAKPOINTS}
          cols={COLS}
          rowHeight={ROW_HEIGHT}
          margin={[8, 8]}
          containerPadding={[0, 0]}
          dragConfig={{ enabled: !locked, handle: ".panel-header" }}
          resizeConfig={{ enabled: !locked }}
          onLayoutChange={onLayoutChange}
        >
          {visible.map((w) => (
            <div key={w.key}>{w.node}</div>
          ))}
        </ResponsiveGridLayout>
      )}
      </div>
    </div>
  );
}

const BTN =
  "font-ui text-xs uppercase tracking-wide px-2.5 py-1 rounded-sm border transition-colors disabled:opacity-40 disabled:cursor-not-allowed";

function Toolbar({
  extra,
  widgets,
  hidden,
  locked,
  onToggleWidget,
  onToggleLock,
  onReset,
}: {
  extra?: React.ReactNode;
  widgets: WidgetDef[];
  hidden: string[];
  locked: boolean;
  onToggleWidget: (key: string) => void;
  onToggleLock: () => void;
  onReset: () => void;
}) {
  const [menuOpen, setMenuOpen] = useState(false);
  const [confirmReset, setConfirmReset] = useState(false);
  const visibleCount = widgets.length - hidden.length;

  // Lock forces both popovers closed.
  useEffect(() => {
    if (locked) {
      setMenuOpen(false);
      setConfirmReset(false);
    }
  }, [locked]);

  return (
    <div className="relative mb-2 flex flex-wrap items-center gap-2">
      {extra}
      {/* Lock toggle */}
      <button
        onClick={onToggleLock}
        title={locked ? "Unlock layout (enable editing)" : "Lock layout (freeze)"}
        className={cn(
          BTN,
          locked
            ? "border-warn text-warn bg-warn/10"
            : "border-bg-border text-text-secondary hover:text-text-primary",
        )}
      >
        {locked ? "🔒 Locked" : "🔓 Edit"}
      </button>

      {/* Add / remove widgets */}
      <button
        onClick={() => {
          setMenuOpen((o) => !o);
          setConfirmReset(false);
        }}
        disabled={locked}
        className={cn(BTN, "border-bg-border text-text-secondary hover:text-text-primary")}
      >
        + Widgets ({visibleCount}/{widgets.length})
      </button>

      {/* Reset */}
      {confirmReset ? (
        <div className="flex items-center gap-1.5">
          <span className="font-ui text-xs text-text-secondary">Reset layout?</span>
          <button
            onClick={() => {
              onReset();
              setConfirmReset(false);
            }}
            className={cn(BTN, "border-sell text-sell bg-sell/10 hover:bg-sell/20")}
          >
            Yes
          </button>
          <button
            onClick={() => setConfirmReset(false)}
            className={cn(BTN, "border-bg-border text-text-secondary hover:text-text-primary")}
          >
            No
          </button>
        </div>
      ) : (
        <button
          onClick={() => {
            setConfirmReset(true);
            setMenuOpen(false);
          }}
          disabled={locked}
          className={cn(BTN, "border-bg-border text-text-secondary hover:text-text-primary")}
        >
          Reset
        </button>
      )}

      {/* Add-widget dropdown */}
      {menuOpen && !locked && (
        <>
          {/* click-away backdrop */}
          <div className="fixed inset-0 z-30" onClick={() => setMenuOpen(false)} />
          <div className="absolute left-0 top-full z-40 mt-1 max-h-80 w-60 overflow-auto rounded-sm border border-bg-border bg-bg-secondary p-1 shadow-2xl">
            {widgets.map((w) => {
              const shown = !hidden.includes(w.key);
              return (
                <label
                  key={w.key}
                  className="flex cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 font-ui text-xs text-text-secondary hover:bg-bg-tertiary"
                >
                  <input
                    type="checkbox"
                    checked={shown}
                    onChange={() => onToggleWidget(w.key)}
                    className="accent-accent"
                  />
                  <span className={cn(shown && "text-text-primary")}>{w.title}</span>
                </label>
              );
            })}
          </div>
        </>
      )}
    </div>
  );
}
