/** Time <-> x of a candle chart, from its last bar (TERM-02 layers). */
import type { IChartApi, Logical, UTCTimestamp } from "lightweight-charts";
import type { TimeAxis } from "@/lib/drawings";

export function chartAxis(chart: IChartApi | null, lastBarMs: number | null, stepMs: number): TimeAxis | null {
  if (!chart || lastBarMs === null) return null;
  const scale = chart.timeScale();
  const x = scale.timeToCoordinate(Math.floor(lastBarMs / 1000) as UTCTimestamp);
  const a = scale.logicalToCoordinate(0 as Logical);
  const b = scale.logicalToCoordinate(1 as Logical);
  if (x === null || a === null || b === null || !(b > a)) return null;
  return { t: lastBarMs, x, step: stepMs, spacing: b - a };
}
