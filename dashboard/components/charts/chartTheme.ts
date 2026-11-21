/**
 * Shared lightweight-charts dark theme options matching §12.1 palette.
 */
import type { DeepPartial, ChartOptions } from "lightweight-charts";
import { ColorType } from "lightweight-charts";

export const CHART_OPTIONS: DeepPartial<ChartOptions> = {
  layout: {
    background: { type: ColorType.Solid, color: "transparent" },
    textColor: "#7d8799",
    fontFamily: "'JetBrains Mono', ui-monospace, SFMono-Regular, Menlo, Consolas, monospace",
    fontSize: 10,
  },
  grid: {
    vertLines: { color: "#141b26" },
    horzLines: { color: "#141b26" },
  },
  rightPriceScale: {
    borderColor: "#1e2633",
  },
  timeScale: {
    borderColor: "#1e2633",
    timeVisible: true,
    secondsVisible: true,
  },
  crosshair: {
    vertLine: { color: "#5aa9ff", labelBackgroundColor: "#5aa9ff" },
    horzLine: { color: "#5aa9ff", labelBackgroundColor: "#5aa9ff" },
  },
};

export const COLORS = {
  buy: "#3ddc84",
  sell: "#ff5c5c",
  warn: "#fbbf24",
  info: "#5aa9ff",
  neutral: "#8b95a7",
  muted: "#5d6878",
};

/**
 * recharts ResponsiveContainer starts at -1x-1 and warns until its
 * ResizeObserver fires; start at 1x1 instead (no warning, same layout).
 */
export const RC_INIT = { width: 1, height: 1 };
