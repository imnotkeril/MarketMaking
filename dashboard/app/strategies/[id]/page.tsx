/**
 * PAGE 14b: one strategy instance (F3-24): equity with drawdown, P&L split, price
 * with the fills, markouts, orders, events, parameters and the strategy's own
 * state. Paper only.
 */
"use client";

import { InstanceView } from "@/components/strategies/detail/InstanceView";

/** Not decodable: show it as it is, the host will not know it. */
function decoded(id: string): string {
  try {
    return decodeURIComponent(id);
  } catch {
    return id;
  }
}

export default function InstancePage({ params }: { params: { id: string } }) {
  const id = decoded(params.id);
  return <InstanceView key={id} id={id} />;
}
