/**
 * PAGE 15: Lab (F4-08). Leaderboard of the research lab's hypotheses from the bot's
 * read-only `/api/lab/*` (F4-07). Research only: nothing here places an order.
 */
import { LabView } from "@/components/lab/LabView";

export default function LabPage({ searchParams }: { searchParams: { view?: string } }) {
  return <LabView view={searchParams.view} />;
}
