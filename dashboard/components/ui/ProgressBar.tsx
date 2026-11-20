/**
 * ProgressBar — horizontal block-style usage bar.
 * Color thresholds per §9.1/§9 Panel 1.7: green <50%, yellow 50-80%, red >80%.
 */
import { cn } from "@/lib/utils";

interface ProgressBarProps {
  pct: number; // 0-100 (values >100 are clamped for the bar fill, but color reacts to raw pct)
  className?: string;
  thresholds?: { warn: number; danger: number };
}

export function ProgressBar({ pct, className, thresholds = { warn: 50, danger: 80 } }: ProgressBarProps) {
  const clamped = Math.min(100, Math.max(0, pct));
  const color =
    pct > thresholds.danger ? "bg-sell" : pct > thresholds.warn ? "bg-warn" : "bg-buy";

  return (
    <div
      className={cn("h-1.5 w-full bg-bg-tertiary rounded-sm overflow-hidden", className)}
      role="progressbar"
      aria-valuenow={Math.round(pct)}
      aria-valuemin={0}
      aria-valuemax={100}
    >
      <div className={cn("h-full transition-[width] duration-300", color)} style={{ width: `${clamped}%` }} />
    </div>
  );
}
