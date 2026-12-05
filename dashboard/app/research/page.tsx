/**
 * PAGE 9: Research (S4). Latest results of the research tools
 * (`research/**`): signal IC heatmap plus one generic table panel per module.
 */
"use client";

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
];

export default function ResearchPage() {
  return <WidgetGrid gridId="research" widgets={WIDGETS} />;
}
