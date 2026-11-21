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
import { WaitingGate } from "@/components/ui/EmptyState";
import { useMarketStore } from "@/stores/marketStore";
import { useSignalStore } from "@/stores/signalStore";
import { usePnlStore } from "@/stores/pnlStore";
import { usePositionStore } from "@/stores/positionStore";
import { useRegimeStore } from "@/stores/regimeStore";
import { useQuoteStore } from "@/stores/quoteStore";
import { useFillStore } from "@/stores/fillStore";
import { useAlertStore } from "@/stores/alertStore";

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


type Ready = () => boolean;
const useReadyTick: Ready = () => useMarketStore((s) => s.lastTick !== null);
const useReadyBook: Ready = () => useMarketStore((s) => s.orderbook !== null);
const useReadyTape: Ready = () => useMarketStore((s) => s.tape.length > 0);
const useReadySignal: Ready = () => useSignalStore((s) => s.current !== null);
const useReadyPhase: Ready = () => useSignalStore((s) => s.phaseSpaceTrail.length > 0);
const useReadyPnl: Ready = () => usePnlStore((s) => s.current !== null);
const useReadyPos: Ready = () => usePositionStore((s) => s.current !== null);
const useReadyRegime: Ready = () => useRegimeStore((s) => s.current !== null);
const useReadyQuotes: Ready = () => useQuoteStore((s) => Object.keys(s.quotes ?? {}).length > 0);
const useReadyPerEx: Ready = () => useQuoteStore((s) => s.perExchange.length > 0);
const useReadyFills: Ready = () => useFillStore((s) => s.fills.length > 0);
const useReadyAlerts: Ready = () => useAlertStore((s) => s.alerts.length > 0);

/** Wraps a panel in a "Waiting for data..." gate driven by a store selector hook. */
function gated(useReady: Ready, node: React.ReactNode): React.ReactNode {
  function Gate() {
    return <WaitingGate ready={useReady()}>{node}</WaitingGate>;
  }
  return <Gate />;
}

// Default desktop (lg) geometry, following the reference: Print Chart full
// width on top (ref-1), then heatmap / indicators (cum delta, flow) / tape, then
// the ref-2 data blocks. Grid units: x/w in columns (0-11), y/h in rows.
const WIDGETS: WidgetDef[] = [
  // row 1 — trade flow
  { key: "print-chart", title: "Print Chart", node: gated(useReadyTick, <PrintChart />), default: { i: "print-chart", x: 0, y: 0, w: 12, h: 7, minW: 4, minH: 4 } },
  // row 2 — book / indicators / tape
  { key: "orderbook-heatmap", title: "Orderbook Heatmap", node: gated(useReadyBook, <OrderbookHeatmap />), default: { i: "orderbook-heatmap", x: 0, y: 7, w: 4, h: 7, minW: 3, minH: 4 } },
  { key: "indicators", title: "Indicators", node: <IndicatorsPanel />, default: { i: "indicators", x: 4, y: 7, w: 4, h: 7, minW: 3, minH: 5 } },
  { key: "tape", title: "Tape", node: gated(useReadyTape, <Tape />), default: { i: "tape", x: 8, y: 7, w: 4, h: 7, minW: 3, minH: 5 } },
  // row 3 — P&L / inventory / quotes (ref-2 top row)
  { key: "pnl", title: "P&L", node: gated(useReadyPnl, <PnLPanel />), default: { i: "pnl", x: 0, y: 14, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "inventory-risk", title: "Inventory & Risk", node: gated(useReadyPos, <InventoryRisk />), default: { i: "inventory-risk", x: 4, y: 14, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "live-quotes", title: "Live Quotes", node: gated(useReadyQuotes, <LiveQuotes />), default: { i: "live-quotes", x: 8, y: 14, w: 4, h: 6, minW: 3, minH: 4 } },
  // row 4 — phase space / aggregated book / decision signals
  { key: "phase-space", title: "Phase Space", node: gated(useReadyPhase, <PhaseSpace />), default: { i: "phase-space", x: 0, y: 20, w: 4, h: 7, minW: 3, minH: 4 } },
  { key: "orderbook-aggregated", title: "Orderbook Aggregated", node: gated(useReadyBook, <OrderbookAggregated />), default: { i: "orderbook-aggregated", x: 4, y: 20, w: 4, h: 7, minW: 3, minH: 4 } },
  { key: "signals", title: "MM Decision", node: gated(useReadySignal, <Signals />), default: { i: "signals", x: 8, y: 20, w: 4, h: 7, minW: 3, minH: 4 } },
  // row 5 — fills / regime / per-exchange / alerts
  { key: "fills-feed", title: "Fills Feed", node: gated(useReadyFills, <FillsFeed />), default: { i: "fills-feed", x: 0, y: 27, w: 3, h: 6, minW: 3, minH: 4 } },
  { key: "market-regime", title: "Market Regime", node: gated(useReadyRegime, <MarketRegime />), default: { i: "market-regime", x: 3, y: 27, w: 3, h: 6, minW: 3, minH: 4 } },
  { key: "per-exchange-stats", title: "Per-Exchange Stats", node: gated(useReadyPerEx, <PerExchangeStats />), default: { i: "per-exchange-stats", x: 6, y: 27, w: 3, h: 6, minW: 3, minH: 4 } },
  { key: "alert-log", title: "Alert Log", node: gated(useReadyAlerts, <AlertLog />), default: { i: "alert-log", x: 9, y: 27, w: 3, h: 6, minW: 2, minH: 4 } },
  // row 6 — candles
  { key: "price-chart", title: "Price Chart (TF)", node: <PriceChart />, default: { i: "price-chart", x: 0, y: 33, w: 12, h: 7, minW: 4, minH: 5 } },
];

/** Bump when the default geometry changes so saved v1 layouts don't hide it. */
const GRID_ID = "live-trading-v2";

export default function LiveTradingPage() {
  return <WidgetGrid gridId={GRID_ID} widgets={WIDGETS} />;
}
