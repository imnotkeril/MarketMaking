/**
 * StatusDot — small colored status indicator.
 * green = OK/RUNNING, yellow = DEGRADED/PAUSED, red = DOWN/KILLED.
 */
import { cn } from "@/lib/utils";

export type StatusKind = "ok" | "warn" | "down" | "neutral";

const COLORS: Record<StatusKind, string> = {
  ok: "bg-buy shadow-[0_0_6px_rgba(61,220,132,0.7)]",
  warn: "bg-warn shadow-[0_0_6px_rgba(255,204,0,0.7)]",
  down: "bg-sell shadow-[0_0_6px_rgba(255,92,92,0.7)]",
  neutral: "bg-neutral",
};

interface StatusDotProps {
  status: StatusKind;
  pulse?: boolean;
  className?: string;
  label?: string;
}

export function StatusDot({ status, pulse, className, label }: StatusDotProps) {
  return (
    <span className={cn("inline-flex items-center gap-1.5", className)}>
      <span
        className={cn(
          "inline-block w-2 h-2 rounded-full shrink-0",
          COLORS[status],
          pulse && status !== "neutral" && "animate-pulse-fast",
        )}
        aria-hidden="true"
      />
      {label && <span className="font-ui text-xs uppercase tracking-wide">{label}</span>}
    </span>
  );
}
