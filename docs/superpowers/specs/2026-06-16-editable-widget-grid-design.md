# Editable Widget Grid Engine — Design

**Date:** 2026-06-16
**Status:** Approved (pending spec review)
**Scope:** Dashboard (`dashboard/`) — Next.js 14 + zustand + react-grid-layout v2

## Goal

Let the user freely manage dashboard widgets: drag, resize, arrange, add,
remove, lock the layout, and have the arrangement persist across reloads.
Build it as a **reusable grid engine** so any page can opt in by passing a
widget array — future pages (2–5, 7) get editing for free.

## Current State

- Drag / resize / arrange **already work** on the Live Trading page
  (`app/page.tsx`) via `react-grid-layout` v2 (`ResponsiveGridLayout`, drag
  handle = `.panel-header`).
- **Missing:** persistence (reload resets layout), add/remove widgets (all 15
  always rendered), lock toggle, reset.
- 15 widgets live on Live Trading; key list is the existing `PANEL_COMPONENTS`.

## What We Build Now

1. A reusable `<WidgetGrid>` component encapsulating RGL + a toolbar.
2. A `layoutStore` (zustand + `persist`) keyed by `gridId`.
3. Toolbar: lock toggle, add-widget checkbox menu, reset.
4. Per-panel ✕ to hide a widget (visible only when unlocked).
5. Refactor `app/page.tsx` to a thin widget-array + `<WidgetGrid>`.

## Out of Scope (explicit)

- Building dashboard pages 2, 3, 4, 5, 7 (still `ComingSoon`).
- Migrating the Health page (6) to the grid (engine will support it; wiring is
  a later one-liner).
- Chart consolidation (separate sprint — see Backlog).

## Architecture

### Component: `components/layout/WidgetGrid.tsx`

Generic, reusable. Owns the RGL instance and the toolbar.

```ts
type WidgetDef = {
  key: string;                 // stable id, e.g. "print-chart"
  title: string;               // label in add-widget menu
  node: React.ReactNode;       // the panel component
  default: LayoutItem;         // default x,y,w,h,minW,minH (lg grid)
};

interface WidgetGridProps {
  gridId: string;              // persistence namespace, e.g. "live-trading"
  widgets: WidgetDef[];
  cols?: { lg: number; md: number; sm: number };       // default 12/12/6
  rowHeight?: number;          // default 56
  breakpoints?: { lg: number; md: number; sm: number };
}
```

Responsibilities:
- Read `{ layouts, hidden, locked }` for `gridId` from `layoutStore`; if absent,
  initialize from `widgets[].default` (build `lg`/`md`/`sm` layouts; `sm` =
  single-column stack, matching the current `SM_LAYOUT` derivation).
- Render only widgets whose `key` is **not** in `hidden`.
- `<ResponsiveGridLayout>` props:
  - `isDraggable={!locked}` `isResizable={!locked}`
  - `dragConfig={{ handle: ".panel-header" }}`
  - `onLayoutChange={(_, all) => setLayouts(gridId, all)}`
  - `width` via existing `useContainerWidth`.
- When a hidden widget is re-added and no saved geometry exists for its key,
  inject its `default` LayoutItem so RGL places it correctly (never 0×0).
- Render `<DashboardToolbar>` above the grid.

### Toolbar (inside WidgetGrid, or `components/layout/DashboardToolbar.tsx`)

Thin bar above the grid, page-local:
- **🔒 / 🔓 Lock** — toggles `locked`. When locked: drag/resize off, per-panel
  ✕ hidden, add-menu still usable for re-showing? → **No**: locking disables all
  edit affordances (lock = "frozen"). Add menu + reset are disabled (greyed)
  while locked. Unlock to edit.
- **+ Add widget** — dropdown checkbox list of all `widgets` (checked = visible,
  unchecked = hidden). Toggling calls `toggleWidget(gridId, key)`.
- **Reset** — confirm via existing `ConfirmModal`, then `reset(gridId)`.

### Per-panel ✕

A small ✕ button in `.panel-header` (right side). Calls
`toggleWidget(gridId, key)` to hide. Rendered only when `!locked`. Each panel
already exposes `.panel-header`; the ✕ is injected by `WidgetGrid` as a header
overlay (so individual panel components don't each need editing) — wrap each
child in a lightweight `WidgetFrame` that renders the ✕ positioned over the
panel header corner.

### Store: `stores/layoutStore.ts`

```ts
type GridState = {
  layouts: ResponsiveLayouts;  // RGL per-breakpoint geometry
  hidden: string[];            // hidden widget keys
  locked: boolean;
};

interface LayoutStore {
  grids: Record<string, GridState>;
  setLayouts: (gridId: string, layouts: ResponsiveLayouts) => void;
  toggleWidget: (gridId: string, key: string) => void;
  toggleLock: (gridId: string) => void;
  reset: (gridId: string) => void;            // clears grid entry → re-init from defaults
  ensureGrid: (gridId: string, init: GridState) => void;  // lazy init on mount
}
```

- Built with zustand `persist` middleware, localStorage key
  `mm-dashboard-grids-v1`.
- `reset(gridId)` removes the grid entry; `WidgetGrid` re-initializes from
  `widgets[].default` on next render.
- Use `skipHydration: true` + manual `rehydrate()` in a `useEffect` on the
  client to avoid SSR/client hydration mismatch (RGL + persisted geometry must
  not render server-side with stale defaults). Until rehydrated, render from
  defaults; swap to persisted state after mount.

### Page: `app/page.tsx`

Becomes thin:
```ts
const WIDGETS: WidgetDef[] = [
  { key: "print-chart", title: "Print Chart", node: <PrintChart/>,
    default: { i: "print-chart", x: 0, y: 0, w: 8, h: 7, minW: 4, minH: 4 } },
  // …15 entries, geometry copied verbatim from the current LG_LAYOUT…
];

export default function LiveTradingPage() {
  return <WidgetGrid gridId="live-trading" widgets={WIDGETS} />;
}
```

## Data Flow

```
user drags/resizes → RGL onLayoutChange → setLayouts(gridId, all) → persist
user toggles menu checkbox / panel ✕ → toggleWidget(gridId, key) → persist
user clicks lock → toggleLock(gridId) → isDraggable/isResizable flip
user clicks reset → ConfirmModal → reset(gridId) → re-init from defaults
reload → persist rehydrate (client) → WidgetGrid renders saved state
```

## Edge Cases & Error Handling

- **Hydration mismatch:** `skipHydration` + post-mount rehydrate (above).
- **Re-added widget without saved geometry:** fall back to `default` LayoutItem.
- **New widget key shipped in a future build, absent from saved layout:** treated
  as "not hidden" + uses its `default` → appears automatically; no migration.
- **Corrupt/old persisted blob:** wrap rehydrate in try/catch; on parse error
  fall back to defaults (and clear the bad key).
- **All widgets hidden:** grid renders empty; add-menu still reachable from
  toolbar to restore. Show a subtle "No widgets — add some" hint.
- **localStorage unavailable (private mode):** persist no-ops; layout works
  in-session, just doesn't survive reload. Acceptable.

## Testing

- Store unit tests: `toggleWidget` adds/removes key; `toggleLock` flips;
  `reset` clears entry; `setLayouts` writes per gridId without cross-talk.
- Manual/QA: drag → reload → arrangement persists; hide via ✕ and via menu →
  both update menu state; lock → drag handles inert; reset → defaults restored;
  two `gridId`s don't share state.

## Backlog (later sprints, NOT now)

1. **Chart consolidation** — dashboard currently mixes 4 charting systems:
   lightweight-charts (Print Chart, P&L, Cumulative Delta), recharts (Trade
   Histogram, Phase Space 2D), d3+canvas (Orderbook Heatmap), plain SVG/HTML
   (tables/feeds), custom Sparkline (Signals). Plan: standardize 2D financial
   viz on **lightweight-charts**, migrate the 2 recharts panels, drop recharts.
   Keep canvas+d3-scale for the heatmap (correct approach; needs visual tuning).
2. **3D Phase Space fix** — current `components/charts/PhaseSpace3D.tsx`
   (react-three-fiber) is visually broken ("everything is misaligned"). User
   wants the *correct* way to render a 3D phase-space scatter: proper axis
   scaling/normalization, camera/projection, gridded reference planes, point
   trail. Research correct implementation before rewriting. three.js stays
   (only consumer is this panel).
3. **Health page (6)** → wrap its panels in `<WidgetGrid gridId="health">`.
```
