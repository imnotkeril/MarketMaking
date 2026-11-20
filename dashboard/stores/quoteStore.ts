/**
 * quoteStore — Live Quotes (Panel 1.8) + Per-Exchange Stats (Panel 1.13).
 * §11.1 lists 8 stores; quotes/per-exchange are grouped here as the
 * 8th domain store (quote_tx channel, §3 channel map).
 * On-change / 1s cadence — direct `set()`.
 */
import { create } from "zustand";
import type { PerExchangeStat, Quote, Venue } from "@/types";

interface QuoteStoreState {
  quotes: Partial<Record<Venue, Quote>>;
  perExchange: PerExchangeStat[];
  pushQuote: (q: Quote) => void;
  pushPerExchange: (stats: PerExchangeStat[]) => void;
}

export const useQuoteStore = create<QuoteStoreState>((set, get) => ({
  quotes: {},
  perExchange: [],
  pushQuote: (q) => set({ quotes: { ...get().quotes, [q.venue]: q } }),
  pushPerExchange: (stats) => set({ perExchange: stats }),
}));
