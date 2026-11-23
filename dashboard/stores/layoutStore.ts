/**
 * layoutStore — persisted, per-page dashboard grid state for the reusable
 * <WidgetGrid> engine. Each page namespaces its state under a `gridId`, so
 * Live Trading, Health, etc. keep independent layouts.
 *
 * Persisted to localStorage (`mm-dashboard-grids-v3`) via zustand `persist`.
 * `skipHydration` is set so the store first renders identical to the server
 * (empty → component falls back to defaults), then <WidgetGrid> calls
 * `persist.rehydrate()` on mount to swap in saved state without a hydration
 * mismatch.
 */
import { create } from "zustand";
import { persist, createJSONStorage } from "zustand/middleware";
import type { ResponsiveLayouts } from "react-grid-layout";

export interface GridState {
  /** RGL geometry per breakpoint (lg/md/sm). */
  layouts: ResponsiveLayouts;
  /** Widget keys currently hidden (removed from the grid). */
  hidden: string[];
  /** When true the grid is frozen: no drag/resize/add/remove. */
  locked: boolean;
}

interface LayoutStore {
  grids: Record<string, GridState>;
  /** Selected named layout preset per page (e.g. live: "trading" | "debug"). */
  presets: Record<string, string>;
  setPreset: (pageId: string, preset: string) => void;
  /** Create the grid entry from defaults if it doesn't exist yet. No-op otherwise. */
  ensureGrid: (gridId: string, init: GridState) => void;
  setLayouts: (gridId: string, layouts: ResponsiveLayouts) => void;
  toggleWidget: (gridId: string, key: string) => void;
  toggleLock: (gridId: string) => void;
  /** Drop the entry so <WidgetGrid> re-initializes from widget defaults. */
  reset: (gridId: string) => void;
}

export const useLayoutStore = create<LayoutStore>()(
  persist(
    (set, get) => ({
      grids: {},
      presets: {},

      setPreset: (pageId, preset) => set((s) => ({ presets: { ...s.presets, [pageId]: preset } })),

      ensureGrid: (gridId, init) => {
        if (get().grids[gridId]) return;
        set((s) => ({ grids: { ...s.grids, [gridId]: init } }));
      },

      setLayouts: (gridId, layouts) =>
        set((s) => {
          const g = s.grids[gridId];
          if (!g) return s;
          return { grids: { ...s.grids, [gridId]: { ...g, layouts } } };
        }),

      toggleWidget: (gridId, key) =>
        set((s) => {
          const g = s.grids[gridId];
          if (!g) return s;
          const hidden = g.hidden.includes(key)
            ? g.hidden.filter((k) => k !== key)
            : [...g.hidden, key];
          return { grids: { ...s.grids, [gridId]: { ...g, hidden } } };
        }),

      toggleLock: (gridId) =>
        set((s) => {
          const g = s.grids[gridId];
          if (!g) return s;
          return { grids: { ...s.grids, [gridId]: { ...g, locked: !g.locked } } };
        }),

      reset: (gridId) =>
        set((s) => {
          const next = { ...s.grids };
          delete next[gridId];
          return { grids: next };
        }),
    }),
    {
      name: "mm-dashboard-grids-v3",
      version: 4, // bump to drop older saved layouts once (new default layout)
      migrate: () => ({ grids: {}, presets: {} }),
      storage: createJSONStorage(() => localStorage),
      skipHydration: true,
    },
  ),
);
