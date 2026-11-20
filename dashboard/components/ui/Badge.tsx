/**
 * Badge — small uppercase status/severity tag.
 * Variants map to the design system semantics (§12.1):
 * - "large" (yellow border) and "xlarge" (!!  red, bold) per Panel 1.5/1.3
 * - "stale" yellow blink per Panel 1.1/1.8
 * - severity variants for Alert Log (1.15)
 */
import { cn } from "@/lib/utils";

export type BadgeVariant =
  | "buy"
  | "sell"
  | "warn"
  | "info"
  | "neutral"
  | "large"
  | "xlarge"
  | "stale"
  | "ranging"
  | "trending"
  | "chaotic";

const VARIANT_CLASSES: Record<BadgeVariant, string> = {
  buy: "border-buy/50 text-buy bg-buy/10",
  sell: "border-sell/50 text-sell bg-sell/10",
  warn: "border-warn/50 text-warn bg-warn/10",
  info: "border-info/50 text-info bg-info/10",
  neutral: "border-bg-border text-text-secondary bg-bg-tertiary",
  large: "border-warn text-warn bg-warn/10",
  xlarge: "border-sell text-sell bg-sell/10 font-bold",
  stale: "border-warn text-warn bg-warn/10 animate-blink-slow",
  ranging: "border-regime-ranging/50 text-regime-ranging bg-regime-ranging/10",
  trending: "border-regime-trending/50 text-regime-trending bg-regime-trending/10",
  chaotic: "border-regime-chaotic/50 text-regime-chaotic bg-regime-chaotic/10",
};

interface BadgeProps {
  children: React.ReactNode;
  variant?: BadgeVariant;
  className?: string;
}

export function Badge({ children, variant = "neutral", className }: BadgeProps) {
  return (
    <span
      className={cn(
        "inline-flex items-center px-1.5 py-0.5 rounded-sm border font-data text-xs uppercase tracking-wide leading-none",
        VARIANT_CLASSES[variant],
        className,
      )}
    >
      {children}
    </span>
  );
}
