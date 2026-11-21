/**
 * FillsGate — explicit empty state for fill-derived analytics: until the bot has
 * at least one paper fill, a chart of zeros would look like data. Shows a
 * muted note over the panel body instead.
 */
"use client";

import { WaitingGate } from "@/components/ui/EmptyState";
import { useFillStore } from "@/stores/fillStore";

export function FillsGate({ children }: { children: React.ReactNode }) {
  const ready = useFillStore((s) => s.fills.length > 0);
  return (
    <WaitingGate ready={ready} label="No paper fills yet — this view fills in after the bot's first fill">
      {children}
    </WaitingGate>
  );
}
