/**
 * KpiCard — labeled numeric metric block used across Page 1/6 panels.
 */
import { cn } from "@/lib/utils";

interface KpiCardProps {
  label: string;
  value: string;
  sub?: string;
  valueClassName?: string;
  className?: string;
}

export function KpiCard({ label, value, sub, valueClassName, className }: KpiCardProps) {
  return (
    <div className={cn("flex flex-col gap-0.5", className)}>
      <span className="font-ui text-xs uppercase tracking-wide text-text-muted">{label}</span>
      <span className={cn("font-data text-lg leading-tight", valueClassName ?? "text-text-primary")}>{value}</span>
      {sub && <span className="font-data text-xs text-text-secondary">{sub}</span>}
    </div>
  );
}
