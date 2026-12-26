/**
 * PAGE 11: Screener (S6). Where market making is worth it: per coin on Gate.io,
 * MEXC and Binance (baseline), ranked by the measured net per fill of a
 * simulated passive touch quote (edge + markout - maker fee), with filters,
 * a per-coin drill-down, new listings and venue medians. Data: the `screener`
 * backend (:8084), public market data only.
 */
"use client";

import { ViewTabs } from "@/components/lab/LabParts";
import { WidgetGrid, type WidgetDef } from "@/components/layout/WidgetGrid";
import { PairsView } from "@/components/screener/PairsView";
import { ScrCoinDrill, ScrListings, ScrRanking, ScrStatusPanel, ScrVenueSummary } from "@/components/screener/ScrPanels";
import { useScrFeed } from "@/lib/scrApi";

const WIDGETS: WidgetDef[] = [
  { key: "scr-status", title: "Screener", node: <ScrStatusPanel />, default: { i: "scr-status", x: 0, y: 0, w: 8, h: 3, minW: 6, minH: 2 } },
  { key: "scr-venues", title: "Venues", node: <ScrVenueSummary />, default: { i: "scr-venues", x: 8, y: 0, w: 4, h: 3, minW: 3, minH: 2 } },
  { key: "scr-ranking", title: "Where MM is worth it", node: <ScrRanking />, default: { i: "scr-ranking", x: 0, y: 3, w: 8, h: 12, minW: 6, minH: 5 } },
  { key: "scr-coin", title: "Coin drill-down", node: <ScrCoinDrill />, default: { i: "scr-coin", x: 8, y: 3, w: 4, h: 7, minW: 3, minH: 4 } },
  { key: "scr-listings", title: "New listings", node: <ScrListings />, default: { i: "scr-listings", x: 8, y: 10, w: 4, h: 5, minW: 3, minH: 3 } },
];

const TABS = [
  { key: "mm", href: "/screener", text: "MM coins" },
  { key: "pairs", href: "/screener?view=pairs", text: "Pairs" },
];

function MmCoins() {
  useScrFeed();
  return <WidgetGrid gridId="screener-v1" widgets={WIDGETS} />;
}

export default function ScreenerPage({ searchParams }: { searchParams: { view?: string } }) {
  const view = searchParams.view === "pairs" ? "pairs" : "mm";
  return (
    <div className="h-full overflow-auto">
      <div className="px-2 pt-2">
        <ViewTabs label="Screener views" tabs={TABS} active={view} />
      </div>
      {view === "pairs" ? <PairsView /> : <MmCoins />}
    </div>
  );
}
