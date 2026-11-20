/**
 * Sparkline — tiny inline SVG line chart for Panel 1.11 microstructure signals.
 * Lightweight, no chart-lib dependency for this small a glyph.
 */
import { cn } from "@/lib/utils";

interface SparklineProps {
  data: number[];
  domain?: [number, number];
  color?: string; // tailwind text-* color class, stroke uses currentColor
  className?: string;
  width?: number;
  height?: number;
}

export function Sparkline({ data, domain, color = "text-info", className, width = 120, height = 28 }: SparklineProps) {
  if (data.length < 2) {
    return <svg width={width} height={height} className={cn(color, className)} aria-hidden="true" />;
  }

  const [lo, hi] = domain ?? [Math.min(...data), Math.max(...data)];
  const range = hi - lo || 1;

  const points = data
    .map((v, i) => {
      const x = (i / (data.length - 1)) * width;
      const y = height - ((v - lo) / range) * height;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");

  const zeroY = height - ((0 - lo) / range) * height;
  const showZeroLine = lo < 0 && hi > 0;

  return (
    <svg width={width} height={height} viewBox={`0 0 ${width} ${height}`} className={cn(color, className)} preserveAspectRatio="none">
      {showZeroLine && (
        <line x1={0} x2={width} y1={zeroY} y2={zeroY} stroke="#2a2a2a" strokeWidth={1} strokeDasharray="2,2" />
      )}
      <polyline points={points} fill="none" stroke="currentColor" strokeWidth={1.5} strokeLinejoin="round" strokeLinecap="round" />
    </svg>
  );
}
