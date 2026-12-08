/**
 * PAGE 11: Arbitrage (S6-ARB). The live monitor run by `arb_bot` (:8083):
 * cross-exchange gaps (heatmap + routes) after both retail takers and a
 * latency haircut, triangular cycles on Binance, perp funding / basis / carry,
 * the opportunity feed and the paper would-trade log with outcomes.
 * Paper / public data only: nothing is traded.
 */
"use client";

import { WidgetGrid, type WidgetDef } from "@/components/layout/WidgetGrid";
import {
  ArbBasisChart,
  ArbBooks,
  ArbFundingChart,
  ArbFundingTable,
  ArbHeatmap,
  ArbOppFeed,
  ArbRoutes,
  ArbSummary,
  ArbTrades,
} from "@/components/arbitrage/ArbPanels";
import { useArbFeed } from "@/lib/arbApi";

const WIDGETS: WidgetDef[] = [
  { key: "arb-summary", title: "Summary", node: <ArbSummary />, default: { i: "arb-summary", x: 0, y: 0, w: 12, h: 2, minW: 6, minH: 2 } },
  { key: "arb-heatmap", title: "Gap heatmap", node: <ArbHeatmap />, default: { i: "arb-heatmap", x: 0, y: 2, w: 8, h: 5, minW: 4, minH: 4 } },
  { key: "arb-books", title: "Books", node: <ArbBooks />, default: { i: "arb-books", x: 8, y: 2, w: 4, h: 5, minW: 3, minH: 3 } },
  { key: "arb-routes", title: "Cross-exchange routes", node: <ArbRoutes kind="cross" />, default: { i: "arb-routes", x: 0, y: 7, w: 12, h: 8, minW: 6, minH: 4 } },
  { key: "arb-tri", title: "Triangular cycles", node: <ArbRoutes kind="tri" />, default: { i: "arb-tri", x: 0, y: 15, w: 6, h: 3, minW: 4, minH: 3 } },
  { key: "arb-opps", title: "Opportunity feed", node: <ArbOppFeed />, default: { i: "arb-opps", x: 6, y: 15, w: 6, h: 7, minW: 3, minH: 3 } },
  { key: "arb-trades", title: "Would-trade log", node: <ArbTrades />, default: { i: "arb-trades", x: 0, y: 18, w: 6, h: 8, minW: 4, minH: 3 } },
  { key: "arb-funding", title: "Funding / basis / carry", node: <ArbFundingTable />, default: { i: "arb-funding", x: 6, y: 22, w: 6, h: 6, minW: 4, minH: 3 } },
  { key: "arb-funding-chart", title: "Funding history", node: <ArbFundingChart />, default: { i: "arb-funding-chart", x: 0, y: 26, w: 6, h: 6, minW: 3, minH: 4 } },
  { key: "arb-basis", title: "Basis", node: <ArbBasisChart />, default: { i: "arb-basis", x: 6, y: 28, w: 6, h: 6, minW: 3, minH: 4 } },
];

export default function ArbitragePage() {
  useArbFeed();
  return (
    <div className="h-full overflow-auto">
      <WidgetGrid gridId="arbitrage-v1" widgets={WIDGETS} />
    </div>
  );
}
