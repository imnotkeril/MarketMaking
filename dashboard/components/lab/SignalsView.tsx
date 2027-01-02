/** `/lab?view=signals`: the published signal registry (`research_results` kind `signals`). Read only. */
"use client";

import { Badge } from "@/components/ui/Badge";
import { useSignalRegistry } from "@/lib/labApi";
import { plain, utcShort } from "@/lib/labFormat";
import type { LabSignal } from "@/types/lab";
import { Banner } from "./LabParts";

function Signal({ s }: { s: LabSignal }) {
  const facts: [string, string][] = [
    ["Code", plain(s.impl)],
    ["Inputs", `${plain(s.inputs.stream)} · depth ${plain(s.inputs.depth)} · ${plain(s.inputs.venues)}`],
    ["Sampling", `${s.sampling.kind} · assumed interval ${plain(s.sampling.assumed_interval)}`],
    ["Parameters", s.params.length === 0 ? "–" : s.params.map((p) => `${p.name} = ${plain(p.default)}`).join(", ")],
    ["Output", `${s.output.type}: ${plain(s.output.fields)} · ${plain(s.output.unit)} · range ${plain(s.output.range)}`],
    ["Warm-up", plain(s.warmup)],
    ["Known at", plain(s.known_at)],
    ["Deterministic", plain(s.deterministic)],
    ["Causality test", s.causality_test ?? `none: ${plain(s.no_test_reason)}`],
    ["Parity", plain(s.parity)],
    ["Read by", plain(s.consumers)],
    ["Evidence", plain(s.evidence)],
    ["Notes", plain(s.notes)],
  ];
  return (
    <li>
      <details>
        <summary className="flex cursor-pointer flex-wrap items-center gap-x-3 gap-y-1 px-2.5 py-1.5 hover:bg-bg-tertiary/50">
          <span className="font-data text-sm font-semibold text-info">{s.name}</span>
          <span className="font-data text-xs text-text-muted">v{s.version}</span>
          <Badge variant={s.stage.includes("live") ? "info" : "neutral"}>{s.stage}</Badge>
          <span className="font-data text-xs text-text-secondary">
            {s.sampling.kind} · {s.output.type}
          </span>
          <Badge variant={s.causality_test ? "buy" : "warn"}>{s.causality_test ? "causality test" : "no causality test"}</Badge>
        </summary>
        <dl className="grid gap-x-4 gap-y-1 border-t border-bg-border/60 bg-bg-primary/40 px-2.5 py-2 sm:grid-cols-[max-content_1fr]">
          {facts.map(([k, v]) => (
            <div key={k} className="contents">
              <dt className="font-data text-xs uppercase tracking-wider text-text-muted">{k}</dt>
              <dd className="min-w-0 break-words font-ui text-sm text-text-primary">{v}</dd>
            </div>
          ))}
        </dl>
      </details>
    </li>
  );
}

export function SignalsView() {
  const r = useSignalRegistry();
  const reg = r.data?.payload;
  const empty = r.status === 404 || (reg !== undefined && !reg.signals?.length);
  return (
    <>
      {r.loading && <p className="py-16 text-center font-ui text-sm text-text-secondary">Reading the signal registry from the bot API</p>}
      {r.error && r.status !== 404 && !r.loading && (
        <Banner tone="sell">
          <p>{r.error} Retrying every minute.</p>
          {reg && <p>The list below is the last good answer.</p>}
        </Banner>
      )}
      {empty && (
        <section className="rounded-sm border border-bg-border bg-bg-secondary px-4 py-6">
          <h2 className="font-ui text-lg font-semibold text-text-primary">No signal registry published yet</h2>
          <p className="mt-1 max-w-3xl font-ui text-sm text-text-secondary">The registry lists every signal of the code: where it lives, what it reads and whether a causality test covers it. To publish it, run:</p>
          <p className="mt-2 font-data text-sm font-semibold text-info">python -m lab signals --publish</p>
        </section>
      )}
      {reg && reg.signals?.length > 0 && (
        <>
          <p className="px-0.5 font-data text-xs text-text-muted">
            {reg.count} signals · {reg.unknown_fields} fields unknown · published {utcShort(r.data?.created_at)} UTC
          </p>
          <ul className="divide-y divide-bg-border/60 rounded-sm border border-bg-border bg-bg-secondary">
            {reg.signals.map((s) => (
              <Signal key={`${s.name}@${s.version}`} s={s} />
            ))}
          </ul>
        </>
      )}
    </>
  );
}
