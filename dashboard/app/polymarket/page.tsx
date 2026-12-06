/**
 * PAGE 10: Polymarket (S5). The paper rewards maker run by `pm_bot` (:8082):
 * selected markets, the YES book with our quotes and the reward band,
 * inventory per outcome, fills, rewards vs trade P&L, risk / jump events and
 * the selector's scoring. Paper only: no wallet, keys or orders.
 */
"use client";

import { WidgetGrid, type WidgetDef } from "@/components/layout/WidgetGrid";
import {
  PmBook,
  PmCandidates,
  PmEvents,
  PmFills,
  PmInventory,
  PmMarkets,
  PmRewardsChart,
  PmSummary,
} from "@/components/polymarket/PmPanels";
import { usePmFeed } from "@/lib/pmApi";

const WIDGETS: WidgetDef[] = [
  { key: "pm-summary", title: "Summary", node: <PmSummary />, default: { i: "pm-summary", x: 0, y: 0, w: 12, h: 2, minW: 6, minH: 2 } },
  { key: "pm-markets", title: "Markets", node: <PmMarkets />, default: { i: "pm-markets", x: 0, y: 2, w: 8, h: 6, minW: 4, minH: 3 } },
  { key: "pm-book", title: "Book + our quotes", node: <PmBook />, default: { i: "pm-book", x: 8, y: 2, w: 4, h: 9, minW: 3, minH: 5 } },
  { key: "pm-rewards", title: "Rewards vs trade P&L", node: <PmRewardsChart />, default: { i: "pm-rewards", x: 0, y: 8, w: 8, h: 6, minW: 4, minH: 4 } },
  { key: "pm-inventory", title: "Inventory per outcome", node: <PmInventory />, default: { i: "pm-inventory", x: 8, y: 11, w: 4, h: 6, minW: 3, minH: 3 } },
  { key: "pm-fills", title: "Paper fills", node: <PmFills />, default: { i: "pm-fills", x: 0, y: 14, w: 4, h: 6, minW: 3, minH: 3 } },
  { key: "pm-events", title: "Risk / jump events", node: <PmEvents />, default: { i: "pm-events", x: 4, y: 14, w: 4, h: 6, minW: 3, minH: 3 } },
  { key: "pm-candidates", title: "Market selector", node: <PmCandidates />, default: { i: "pm-candidates", x: 8, y: 17, w: 4, h: 6, minW: 3, minH: 3 } },
];

export default function PolymarketPage() {
  usePmFeed();
  return (
    <div className="h-full overflow-auto">
      <WidgetGrid gridId="polymarket-v1" widgets={WIDGETS} />
    </div>
  );
}
