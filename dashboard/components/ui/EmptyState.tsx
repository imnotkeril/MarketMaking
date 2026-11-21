/**
 * EmptyState — muted placeholder for panels whose store has no data yet.
 */
import { cn } from "@/lib/utils";

export function EmptyState({
  label = "Waiting for data…",
  className,
  overlay = false,
}: {
  label?: string;
  className?: string;
  /** absolutely centered over a chart container instead of in-flow */
  overlay?: boolean;
}) {
  return (
    <div
      className={cn(
        "flex items-center justify-center font-ui text-xs text-text-muted select-none pointer-events-none",
        overlay ? "absolute inset-0" : "h-full min-h-[3rem] w-full",
        className,
      )}
    >
      {label}
    </div>
  );
}

/**
 * Overlays a panel with the muted empty state until `ready` is true.
 * The panel header stays visible (overlay starts below it).
 */
export function WaitingGate({
  ready,
  children,
  label,
}: {
  ready: boolean;
  children: React.ReactNode;
  label?: string;
}) {
  return (
    <div className="relative h-full">
      {children}
      {!ready && (
        <div className="absolute inset-x-[1px] bottom-[1px] top-9 z-10 bg-bg-secondary/90 pointer-events-none">
          <EmptyState label={label} />
        </div>
      )}
    </div>
  );
}
