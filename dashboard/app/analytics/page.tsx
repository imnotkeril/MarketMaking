/**
 * PAGE 2: Strategy Analytics (§9 Page 2).
 * Editable WidgetGrid of analytics panels computed from the live fill + P&L
 * stores. Same engine as Live Trading, namespaced under gridId "analytics".
 */
"use client";

import { WidgetGrid, type WidgetDef } from "@/components/layout/WidgetGrid";
import { FillsGate } from "@/components/ui/FillsGate";
import {
  KpiCards,
  PnlByHour,
  WinRateBySize,
  VenuePerformance,
  FillClustering,
  RollingSharpe,
  PnlWaterfall,
  FillActivityHeatmap,
} from "@/components/panels/analyticsPanels";

const WIDGETS: WidgetDef[] = [
  { key: "kpi", title: "KPI Cards", node: <KpiCards />, default: { i: "kpi", x: 0, y: 0, w: 12, h: 4, minW: 6, minH: 3 } },
  { key: "pnl-by-hour", title: "P&L by Hour", node: <FillsGate><PnlByHour /></FillsGate>, default: { i: "pnl-by-hour", x: 0, y: 4, w: 6, h: 6, minW: 3, minH: 4 } },
  { key: "rolling-sharpe", title: "Rolling Sharpe", node: <FillsGate><RollingSharpe /></FillsGate>, default: { i: "rolling-sharpe", x: 6, y: 4, w: 6, h: 6, minW: 3, minH: 4 } },
  { key: "win-rate-size", title: "Win Rate by Size", node: <FillsGate><WinRateBySize /></FillsGate>, default: { i: "win-rate-size", x: 0, y: 10, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "venue-perf", title: "Venue Performance", node: <FillsGate><VenuePerformance /></FillsGate>, default: { i: "venue-perf", x: 4, y: 10, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "fill-clustering", title: "Fill Clustering", node: <FillsGate><FillClustering /></FillsGate>, default: { i: "fill-clustering", x: 8, y: 10, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "pnl-waterfall", title: "P&L Waterfall", node: <PnlWaterfall />, default: { i: "pnl-waterfall", x: 0, y: 16, w: 6, h: 6, minW: 3, minH: 4 } },
  { key: "fill-heatmap", title: "Fill Activity Heatmap", node: <FillsGate><FillActivityHeatmap /></FillsGate>, default: { i: "fill-heatmap", x: 6, y: 16, w: 6, h: 6, minW: 3, minH: 4 } },
];

export default function AnalyticsPage() {
  return <WidgetGrid gridId="analytics" widgets={WIDGETS} />;
}
