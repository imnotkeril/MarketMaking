/**
 * Shared lightweight-charts dark theme options matching §12.1 palette.
 */
import type { DeepPartial, ChartOptions } from "lightweight-charts";
import { ColorType } from "lightweight-charts";

export const CHART_OPTIONS: DeepPartial<ChartOptions> = {
  layout: {
    background: { type: ColorType.Solid, color: "transparent" },
    textColor: "#aaaaaa",
    fontFamily: "var(--font-jetbrains-mono), JetBrains Mono, monospace",
    fontSize: 10,
  },
  grid: {
    vertLines: { color: "#1a1a1a" },
    horzLines: { color: "#1a1a1a" },
  },
  rightPriceScale: {
    borderColor: "#2a2a2a",
  },
  timeScale: {
    borderColor: "#2a2a2a",
    timeVisible: true,
    secondsVisible: true,
  },
  crosshair: {
    vertLine: { color: "#4488ff", labelBackgroundColor: "#4488ff" },
    horzLine: { color: "#4488ff", labelBackgroundColor: "#4488ff" },
  },
};

export const COLORS = {
  buy: "#00ff88",
  sell: "#ff4444",
  warn: "#ffcc00",
  info: "#4488ff",
  neutral: "#888888",
  muted: "#555555",
};
