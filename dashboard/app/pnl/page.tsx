/**
 * PAGE 4: P&L Attribution (§9 Page 4).
 * Editable WidgetGrid (gridId "pnl"). Fee analysis, cumulative fees vs P&L,
 * spread-capture distribution, daily performance — plus the P&L waterfall.
 */
"use client";

import { WidgetGrid, type WidgetDef } from "@/components/layout/WidgetGrid";
import { FillsGate } from "@/components/ui/FillsGate";
import { PnlWaterfall } from "@/components/panels/analyticsPanels";
import { FeeAnalysis, CumulativeFees, SpreadCaptureDist, DailyPerformanceTable } from "@/components/panels/pnlAttributionPanels";

const WIDGETS: WidgetDef[] = [
  { key: "pnl-waterfall", title: "P&L Waterfall", node: <PnlWaterfall />, default: { i: "pnl-waterfall", x: 0, y: 0, w: 6, h: 6, minW: 3, minH: 4 } },
  { key: "fee-analysis", title: "Fee Analysis", node: <FillsGate><FeeAnalysis /></FillsGate>, default: { i: "fee-analysis", x: 6, y: 0, w: 6, h: 6, minW: 3, minH: 4 } },
  { key: "cumulative-fees", title: "Cumulative Fees vs P&L", node: <FillsGate><CumulativeFees /></FillsGate>, default: { i: "cumulative-fees", x: 0, y: 6, w: 6, h: 6, minW: 3, minH: 4 } },
  { key: "spread-capture-dist", title: "Spread Capture Distribution", node: <FillsGate><SpreadCaptureDist /></FillsGate>, default: { i: "spread-capture-dist", x: 6, y: 6, w: 6, h: 6, minW: 3, minH: 4 } },
  { key: "daily-performance", title: "Daily Performance", node: <DailyPerformanceTable />, default: { i: "daily-performance", x: 0, y: 12, w: 12, h: 6, minW: 4, minH: 4 } },
];

export default function PnlAttributionPage() {
  return <WidgetGrid gridId="pnl" widgets={WIDGETS} />;
}
