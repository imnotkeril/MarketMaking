/**
 * PAGE 9: Research (S4). Two views:
 * - Report: the static visual report of sprints S2-S4 (`public/reports/s4.html`).
 * - Live panels: latest results of the research tools (`research/**`) from
 *   `GET /api/research/{kind}`: signal IC heatmap plus one generic table per module.
 */
"use client";

import { useState } from "react";
import { WidgetGrid, type WidgetDef } from "@/components/layout/WidgetGrid";
import { GenericResearchPanel, SignalIcPanel } from "@/components/research/ResearchPanels";

const WIDGETS: WidgetDef[] = [
  { key: "signal-ic", title: "Signal IC (out of sample)", node: <SignalIcPanel />, default: { i: "signal-ic", x: 0, y: 0, w: 7, h: 12, minW: 4, minH: 6 } },
  {
    key: "honest-paper",
    title: "Honest vs optimistic paper",
    node: <GenericResearchPanel kind="honest_paper" hint="Run research/s4_honest_paper/publish.py" />,
    default: { i: "honest-paper", x: 7, y: 0, w: 5, h: 12, minW: 3, minH: 6 },
  },
  {
    key: "longtail",
    title: "Long-tail venue MM",
    node: <GenericResearchPanel kind="longtail" hint="No long-tail result yet (S4-L01)" />,
    default: { i: "longtail", x: 0, y: 12, w: 6, h: 10, minW: 3, minH: 5 },
  },
  {
    key: "arbitrage",
    title: "Arbitrage opportunities",
    node: <GenericResearchPanel kind="arbitrage" hint="No arbitrage result yet (S4-A01)" />,
    default: { i: "arbitrage", x: 6, y: 12, w: 6, h: 10, minW: 3, minH: 5 },
  },
  {
    key: "polymarket",
    title: "Polymarket paper MM",
    node: <GenericResearchPanel kind="polymarket" hint="No Polymarket result yet (S4-P01)" />,
    default: { i: "polymarket", x: 0, y: 22, w: 6, h: 10, minW: 3, minH: 5 },
  },
  {
    key: "dex",
    title: "DEX: Uniswap v3 LP + Hyperliquid MM",
    node: <GenericResearchPanel kind="dex" hint="No DEX result yet (S4-D01)" />,
    default: { i: "dex", x: 6, y: 22, w: 6, h: 10, minW: 3, minH: 5 },
  },
  {
    key: "fee-matrix",
    title: "MM fee-tier matrix",
    node: <GenericResearchPanel kind="fee_matrix" hint="Run research/f1_fee_matrix/report.py --publish" />,
    default: { i: "fee-matrix", x: 0, y: 32, w: 12, h: 14, minW: 4, minH: 6 },
  },
];

type View = "report" | "panels";
const TABS: { key: View; label: string }[] = [
  { key: "report", label: "Report S2–S4" },
  { key: "panels", label: "Live panels" },
];

export default function ResearchPage() {
  const [view, setView] = useState<View>("report");

  return (
    <div className="flex flex-col h-full">
      <div className="flex items-center gap-1 px-2 pt-2 shrink-0">
        {TABS.map((t) => (
          <button
            key={t.key}
            type="button"
            onClick={() => setView(t.key)}
            className={`font-data text-[11px] uppercase tracking-wider px-2.5 py-1 rounded-sm transition-colors ${
              view === t.key ? "bg-accent text-[#1a0d10] font-semibold" : "text-text-secondary hover:bg-bg-tertiary hover:text-text-primary"
            }`}
          >
            {t.label}
          </button>
        ))}
        {view === "report" && (
          <a
            href="/reports/s4.html"
            target="_blank"
            rel="noopener noreferrer"
            className="ml-auto font-data text-[11px] text-text-muted hover:text-text-primary px-2"
          >
            open in new tab ↗
          </a>
        )}
      </div>
      {view === "report" ? (
        <iframe title="Research report S2-S4" src="/reports/s4.html" className="flex-1 w-full border-0 mt-1" />
      ) : (
        <div className="flex-1 overflow-auto">
          <WidgetGrid gridId="research" widgets={WIDGETS} />
        </div>
      )}
    </div>
  );
}
