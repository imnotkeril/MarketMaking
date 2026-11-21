/**
 * marketStore — tick + orderbook + tape state.
 * High-frequency (tick 250ms, orderbook 100ms) — updated via the
 * ref-buffer + rAF batching pattern in useWebSocket (ARCHITECTURE §5.3).
 * `tick.trades` here is the concatenation of every tick received since the
 * previous frame (newest tick first), so no trades are lost.
 */
import { create } from "zustand";
import type { AggregatedOrderbook, TickData, Trade } from "@/types";

const TAPE_MAX = 200;

interface MarketState {
  lastTick: TickData | null;
  orderbook: AggregatedOrderbook | null;
  tape: Trade[];
  pushTick: (tick: TickData) => void;
  pushOrderbook: (ob: AggregatedOrderbook) => void;
}

export const useMarketStore = create<MarketState>((set, get) => ({
  lastTick: null,
  orderbook: null,
  tape: [],
  pushTick: (tick) => {
    const tape = tick.trades.length ? [...tick.trades, ...get().tape].slice(0, TAPE_MAX) : get().tape;
    set({ lastTick: tick, tape });
  },
  pushOrderbook: (ob) => set({ orderbook: ob }),
}));
