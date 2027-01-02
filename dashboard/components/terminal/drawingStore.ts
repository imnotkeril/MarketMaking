/** TERM-02 drawings of all charts: one list per symbol, mirrored to localStorage (lib/drawings). */
"use client";

import { create } from "zustand";
import { MAX_PER_SYMBOL, parseDrawings, serializeDrawings, type Drawing, type DrawingMap } from "@/lib/drawings";

const KEY = "mm_tm_drawings";

function read(): DrawingMap {
  try {
    return parseDrawings(window.localStorage.getItem(KEY));
  } catch {
    return {};
  }
}

function write(map: DrawingMap): void {
  try {
    window.localStorage.setItem(KEY, serializeDrawings(map));
  } catch {
    /* storage full or unavailable: the drawings live until the reload */
  }
}

interface DrawingStore {
  map: DrawingMap;
  selected: { symbol: string; id: string } | null;
  select: (symbol: string, id: string | null) => void;
  /** Adds or replaces by id; `persist` false while a drag is running. */
  put: (symbol: string, d: Drawing, persist: boolean) => void;
  /** Writes what is held (end of a drag). */
  save: () => void;
  remove: (symbol: string, id: string) => void;
  clear: (symbol: string) => void;
}

export const useDrawingStore = create<DrawingStore>((set, get) => ({
  map: {},
  selected: null,
  select: (symbol, id) => {
    const cur = get().selected;
    if (id === null ? cur !== null : cur?.id !== id || cur.symbol !== symbol) set({ selected: id === null ? null : { symbol, id } });
  },
  put: (symbol, d, persist) => {
    const list = get().map[symbol] ?? [];
    const next = list.some((x) => x.id === d.id) ? list.map((x) => (x.id === d.id ? d : x)) : [...list, d].slice(-MAX_PER_SYMBOL);
    const map = { ...get().map, [symbol]: next };
    set({ map });
    if (persist) write(map);
  },
  save: () => write(get().map),
  remove: (symbol, id) => {
    const map = { ...get().map, [symbol]: (get().map[symbol] ?? []).filter((d) => d.id !== id) };
    set({ map, selected: null });
    write(map);
  },
  clear: (symbol) => {
    const map = { ...get().map, [symbol]: [] };
    set({ map, selected: null });
    write(map);
  },
}));

let loaded = false;

/** Reads the stored drawings once (client only) and follows other tabs. */
export function loadDrawings(): void {
  if (loaded) return;
  loaded = true;
  useDrawingStore.setState({ map: read() });
  window.addEventListener("storage", (e) => {
    if (e.key === KEY) useDrawingStore.setState({ map: parseDrawings(e.newValue), selected: null });
  });
}
