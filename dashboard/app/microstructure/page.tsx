/**
 * PAGE 3: Microstructure Analysis (§9 Page 3).
 * Editable WidgetGrid (gridId "microstructure"). OFI/delta/regime/ACF computed
 * from live stores; cross-venue divergence from public spot tickers.
 */
"use client";

import { WidgetGrid, type WidgetDef } from "@/components/layout/WidgetGrid";
import { FillsGate } from "@/components/ui/FillsGate";
import {
  OfiAnalysis,
  CumDeltaExtended,
  RegimeTransition,
  TradeAutocorrelation,
  CrossVenueDivergence,
  AdverseSelection,
} from "@/components/panels/microstructurePanels";
import { MarkoutCurve, AdverseShareKpi } from "@/components/microstructure/MarkoutPanels";

const WIDGETS: WidgetDef[] = [
  { key: "ofi-analysis", title: "OFI Analysis", node: <OfiAnalysis />, default: { i: "ofi-analysis", x: 0, y: 0, w: 6, h: 6, minW: 3, minH: 4 } },
  { key: "cum-delta-ext", title: "Cumulative Delta Extended", node: <CumDeltaExtended />, default: { i: "cum-delta-ext", x: 6, y: 0, w: 6, h: 6, minW: 3, minH: 4 } },
  { key: "regime-transition", title: "Regime Transitions", node: <RegimeTransition />, default: { i: "regime-transition", x: 0, y: 6, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "trade-acf", title: "Trade Autocorrelation", node: <TradeAutocorrelation />, default: { i: "trade-acf", x: 4, y: 6, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "adverse-selection", title: "Adverse Selection", node: <FillsGate><AdverseSelection /></FillsGate>, default: { i: "adverse-selection", x: 8, y: 6, w: 4, h: 6, minW: 3, minH: 4 } },
  { key: "cross-venue", title: "Cross-Venue Divergence", node: <CrossVenueDivergence />, default: { i: "cross-venue", x: 0, y: 12, w: 6, h: 6, minW: 3, minH: 4 } },
  { key: "markout-curve", title: "Markout Curve", node: <MarkoutCurve />, default: { i: "markout-curve", x: 6, y: 12, w: 6, h: 6, minW: 3, minH: 4 } },
  { key: "adverse-share", title: "Adverse Share vs Goal", node: <AdverseShareKpi />, default: { i: "adverse-share", x: 0, y: 18, w: 4, h: 5, minW: 2, minH: 3 } },
];

export default function MicrostructurePage() {
  return <WidgetGrid gridId="microstructure" widgets={WIDGETS} />;
}
