/** `/lab/[id]`, kind `scan`: what the scan covered. A scan has no out-of-sample result, equity or trades, so none is drawn. */
import Link from "next/link";
import { count, utcShort, windowText } from "@/lib/labFormat";
import type { LabResult } from "@/types/lab";
import { Panel } from "./LabParts";

export function ScanPanel({ result }: { result: LabResult }) {
  const m = result.metrics;
  const facts: [string, string][] = [
    ["Pairs tried", count(m.candidates)],
    ["Not computed", count(m.failed)],
    ["Family size per interval", count(m.family_size)],
    ["Data window (UTC)", windowText(m.window?.[0], m.window?.[1])],
    ["Scanned (UTC)", utcShort(result.evaluated_at)],
  ];
  return (
    <Panel title="Pair scan">
      <p className="max-w-4xl font-ui text-sm text-text-secondary">
        A scan only nominates pairs. By design it has no out-of-sample result, equity curve or trades, and its verdict is always “no evidence”. A nominated pair still has to pass a
        walk-forward test.
      </p>
      <dl className="mt-2 grid grid-cols-2 gap-2 md:grid-cols-3 xl:grid-cols-5">
        {facts.map(([k, v]) => (
          <div key={k} className="min-w-0 rounded-sm border border-bg-border bg-bg-primary/50 px-2.5 py-1.5">
            <dt className="font-data text-xs uppercase tracking-wider text-text-muted">{k}</dt>
            <dd className="font-data text-sm text-text-primary">{v}</dd>
          </div>
        ))}
      </dl>
      <p className="mt-2 font-ui text-sm">
        <Link href="/screener?view=pairs" className="text-info hover:underline">
          Pairs of the latest scan →
        </Link>
      </p>
    </Panel>
  );
}
