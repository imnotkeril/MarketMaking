/**
 * PAGE 12: Data (F1 platform data layer). The `platform` binary (:8085):
 * public market data of Binance USD-M / Bybit linear / OKX swap / Gate / MEXC
 * recorded into `pf_*`, the instrument catalog (liquidity class, record mode),
 * stream health, funding / OI, liquidations and the fee tiers.
 * Public data only: nothing is traded.
 */
"use client";

import { WidgetGrid, type WidgetDef } from "@/components/layout/WidgetGrid";
import { PfCatalogTable, PfFees, PfFundingTable, PfLiquidations, PfStreamMatrix, PfSummary } from "@/components/data/DataPanels";
import { usePfFeed } from "@/lib/pfApi";

const WIDGETS: WidgetDef[] = [
  { key: "pf-summary", title: "Summary", node: <PfSummary />, default: { i: "pf-summary", x: 0, y: 0, w: 12, h: 2, minW: 6, minH: 2 } },
  { key: "pf-streams", title: "Stream health", node: <PfStreamMatrix />, default: { i: "pf-streams", x: 0, y: 2, w: 7, h: 5, minW: 5, minH: 3 } },
  { key: "pf-liqs", title: "Liquidations", node: <PfLiquidations />, default: { i: "pf-liqs", x: 7, y: 2, w: 5, h: 5, minW: 3, minH: 3 } },
  { key: "pf-catalog", title: "Instrument catalog", node: <PfCatalogTable />, default: { i: "pf-catalog", x: 0, y: 7, w: 12, h: 9, minW: 6, minH: 4 } },
  { key: "pf-funding", title: "Funding / OI", node: <PfFundingTable />, default: { i: "pf-funding", x: 0, y: 16, w: 7, h: 7, minW: 4, minH: 3 } },
  { key: "pf-fees", title: "Fee tiers", node: <PfFees />, default: { i: "pf-fees", x: 7, y: 16, w: 5, h: 7, minW: 4, minH: 3 } },
];

export default function DataPage() {
  usePfFeed();
  return (
    <div className="h-full overflow-auto">
      <WidgetGrid gridId="data-v1" widgets={WIDGETS} />
    </div>
  );
}
