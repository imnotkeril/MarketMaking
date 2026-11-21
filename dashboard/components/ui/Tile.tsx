/**
 * Ref-2 primitives: a bordered stat tile (label on top, value below) and a
 * segmented block bar (▮▮▮▯▯) used for utilisation / probabilities.
 */
import { cn } from "@/lib/utils";

export function Tile({
  label,
  children,
  className,
}: {
  label: React.ReactNode;
  children: React.ReactNode;
  className?: string;
}) {
  return (
    <div
      className={cn(
        "flex flex-col items-center justify-center gap-0.5 rounded-sm border border-bg-border bg-bg-primary/50 px-2 py-1.5 text-center min-w-0",
        className,
      )}
    >
      <span className="font-data text-[10px] uppercase tracking-wider text-text-muted leading-tight">{label}</span>
      {children}
    </div>
  );
}

export function SegBar({
  pct,
  blocks = 12,
  color,
  className,
}: {
  pct: number;
  blocks?: number;
  /** tailwind bg class for filled blocks */
  color: string;
  className?: string;
}) {
  const filled = Math.round((Math.min(100, Math.max(0, pct)) / 100) * blocks);
  return (
    <span className={cn("flex gap-[2px]", className)} aria-hidden="true">
      {Array.from({ length: blocks }).map((_, i) => (
        <span key={i} className={cn("h-2.5 flex-1 rounded-[1px]", i < filled ? color : "bg-bg-tertiary")} />
      ))}
    </span>
  );
}

/** green < warn <= yellow < danger <= red */
export function usageColor(pct: number, warn = 50, danger = 80): { text: string; bg: string } {
  if (pct >= danger) return { text: "text-sell", bg: "bg-sell" };
  if (pct >= warn) return { text: "text-warn", bg: "bg-warn" };
  return { text: "text-buy", bg: "bg-buy" };
}
