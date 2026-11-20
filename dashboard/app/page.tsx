/**
 * PAGE 1: Live Trading (§9 Page 1).
 * Reusable <WidgetGrid> engine (drag/resize/add/remove/lock/persist). This file
 * declares the grid's widget set: full charts (Print/Price/Heatmap/Phase) and
 * data panels (P&L, Inventory, Quotes, Regime, Per-Exchange, Fills, Alerts,
 * MM Decision). All line/histogram INDICATORS (cumulative delta, OI, CVD multi,
 * funding, liquidations, anomaly dots, …) live inside the single "Indicators"
 * widget with its own toggle menu (see IndicatorsPanel) rather than as separate
 * grid widgets.
 */
"use client";

import { WidgetGrid, type WidgetDef } from "@/components/layout/WidgetGrid";

import { PrintChart } from "@/components/panels/PrintChart";
import { OrderbookHeatmap } from "@/components/panels/OrderbookHeatmap";
import { Tape } from "@/components/panels/Tape";
import { PnLPanel } from "@/components/panels/PnLPanel";
import { InventoryRisk } from "@/components/panels/InventoryRisk";
import { LiveQuotes } from "@/components/panels/LiveQuotes";
import { PhaseSpace } from "@/components/panels/PhaseSpace";
import { MarketRegime } from "@/components/panels/MarketRegime";
import { Signals } from "@/components/panels/Signals";
import { PriceChart } from "@/components/panels/PriceChart";
import { IndicatorsPanel } from "@/components/panels/IndicatorsPanel";
import { OrderbookAggregated } from "@/components/panels/OrderbookAggregated";
import { PerExchangeStats } from "@/components/panels/PerExchangeStats";
import { FillsFeed } from "@/components/panels/FillsFeed";
import { AlertLog } from "@/components/panels/AlertLog";

// Default desktop (lg) geometry. Grid units: x/w in columns (0-11), y/h in rows.
const WIDGETS: WidgetDef[] = [
  // --- Charts ---
  { key: "print-chart", title: "Print Chart", node: <PrintChart />, default: { i: "print-chart", x: 0, y: 0, w: 8, h: 7, minW: 4, minH: 4 } },
  { key: "orderbook-heatmap", title: "Orderbook Heatmap", node: <OrderbookHeatmap />, default: { i: "orderbook-heatmap", x: 8, y: 0, w: 4, h: 7, minW: 3, minH: 4 } },
  { key: "price-chart", title: "Price Chart (TF)", node: <PriceChart />, default: { i: "price-chart", x: 0, y: 7, w: 8, h: 7, minW: 4, minH: 5 } },
  { key: "phase-space", title: "Phase Space", node: <PhaseSpace />, default: { i: "phase-space", x: 0, y: 14, w: 4, h: 7, minW: 3, minH: 4 } },

  // --- Indicators (all lines/histograms live here, own toggle menu) ---
  { key: "indicators", title: "Indicators", node: <IndicatorsPanel />, default: { i: "indicators", x: 8, y: 7, w: 4, h: 14, minW: 3, minH: 6 } },

  // --- Data panels ---
  { key: "tape", title: "Tape", node: <Tape />, default: { i: "tape", x: 4, y: 14, w: 4, h: 7, minW: 3, minH: 6 } },
  { key: "signals", title: "MM Decision", node: <Signals />, default: { i: "signals", x: 0, y: 21, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "pnl", title: "P&L", node: <PnLPanel />, default: { i: "pnl", x: 4, y: 21, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "inventory-risk", title: "Inventory & Risk", node: <InventoryRisk />, default: { i: "inventory-risk", x: 8, y: 21, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "live-quotes", title: "Live Quotes", node: <LiveQuotes />, default: { i: "live-quotes", x: 0, y: 27, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "orderbook-aggregated", title: "Orderbook Aggregated", node: <OrderbookAggregated />, default: { i: "orderbook-aggregated", x: 4, y: 27, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "market-regime", title: "Market Regime", node: <MarketRegime />, default: { i: "market-regime", x: 8, y: 27, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "per-exchange-stats", title: "Per-Exchange Stats", node: <PerExchangeStats />, default: { i: "per-exchange-stats", x: 0, y: 33, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "fills-feed", title: "Fills Feed", node: <FillsFeed />, default: { i: "fills-feed", x: 4, y: 33, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "alert-log", title: "Alert Log", node: <AlertLog />, default: { i: "alert-log", x: 8, y: 33, w: 4, h: 6, minW: 3, minH: 4 } },
];

export default function LiveTradingPage() {
  return <WidgetGrid gridId="live-trading" widgets={WIDGETS} />;
}
