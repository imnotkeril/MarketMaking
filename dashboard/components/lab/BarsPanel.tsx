/** `/lab/[id]`, kind `bars`: gate, drawdown, profit factor, win rate, random entry and the hour / weekday buckets. None is a verdict input but the gate. */
import { Badge } from "@/components/ui/Badge";
import { bucketRows, count, fixed, num, signed, type BucketRow } from "@/lib/labFormat";
import { cn } from "@/lib/utils";
import type { LabMetrics } from "@/types/lab";
import { Panel } from "./LabParts";

function Item({ label, value, note }: { label: string; value: React.ReactNode; note?: string }) {
  return (
    <div className="min-w-0 rounded-sm border border-bg-border bg-bg-primary/50 px-2.5 py-1.5">
      <dt className="font-data text-xs uppercase tracking-wider text-text-muted">{label}</dt>
      <dd className="font-data text-sm text-text-primary">{value}</dd>
      {note && <dd className="font-ui text-xs text-text-muted">{note}</dd>}
    </div>
  );
}

function Buckets({ title, rows }: { title: string; rows: BucketRow[] }) {
  return (
    <div className="min-w-0">
      <h3 className="pb-1 font-ui text-xs font-semibold uppercase tracking-wide text-text-muted">{title}</h3>
      {rows.length === 0 ? (
        <p className="font-ui text-sm text-text-muted">No trades.</p>
      ) : (
        <table className="w-full font-data text-xs">
          <thead className="sr-only">
            <tr>
              <th>{title}</th>
              <th>Trades</th>
              <th>Mean net bps</th>
              <th>Bar</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.key}>
                <td className="w-12 py-px text-text-secondary">{r.label}</td>
                <td className="w-14 text-right text-text-muted">{count(r.trades)}</td>
                <td className={cn("w-20 pr-2 text-right", r.net_bps >= 0 ? "text-buy" : "text-sell")}>{signed(r.net_bps, 1)}</td>
                <td aria-hidden>
                  <div className={cn("h-2 rounded-sm", r.net_bps >= 0 ? "bg-buy/60" : "bg-sell/60")} style={{ width: `${r.share * 100}%` }} />
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

export function BarsPanel({ metrics: m }: { metrics: LabMetrics }) {
  const b = m.bars;
  const win = num(b?.win_rate);
  return (
    <Panel title="Bars results (out of sample)">
      <p className="mb-2 flex flex-wrap items-center gap-2 font-ui text-sm text-text-secondary">
        Gate (causality and known-answer trade): <Badge variant={m.gate === "passed" ? "buy" : "warn"}>{m.gate ?? "not recorded"}</Badge>
      </p>
      {!b ? (
        <p className="font-ui text-sm text-text-muted">The evaluation stored no bars numbers. Run `python -m lab eval` again.</p>
      ) : (
        <>
          <dl className="grid grid-cols-2 gap-2 md:grid-cols-3 xl:grid-cols-6">
            <Item label="Max drawdown bps" value={fixed(b.max_drawdown_bps, 1)} note="of the deposit" />
            <Item label="Profit factor" value={fixed(b.profit_factor, 2)} />
            <Item label="Win rate" value={win === null ? "–" : `${(win * 100).toFixed(1)} %`} />
            <Item label="Random entry bps" value={signed(b.random_entry_net_bps, 2)} note="same trades at random bars" />
            <Item label="Edge over random bps" value={signed(b.edge_over_random_bps, 2)} />
            <Item label="Sharpe annualised" value={fixed(m.sharpe_annual, 2)} />
          </dl>
          <p className="mt-2 font-ui text-xs text-text-muted">These numbers do not change the verdict. Buckets: mean net bps per trade by entry time, UTC.</p>
          <div className="mt-2 grid gap-4 md:grid-cols-2">
            <Buckets title="Hour" rows={bucketRows(b.by_hour, "hour")} />
            <Buckets title="Weekday" rows={bucketRows(b.by_weekday, "weekday")} />
          </div>
        </>
      )}
      {m.verdict_reasons && m.verdict_reasons.length > 0 && <p className="mt-2 font-ui text-sm text-text-secondary">Why not evidence: {m.verdict_reasons.join("; ")}.</p>}
    </Panel>
  );
}
