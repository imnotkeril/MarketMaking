/** The leaderboard table: one row per evaluated hypothesis version, sorted by verdict then DSR. */
import Link from "next/link";
import { Badge } from "@/components/ui/Badge";
import { bpsCi, ciTone, count, engineParityTone, fixed, periodSuffix, prob, signed, sortBoard, utcDay, utcShort, windowText } from "@/lib/labFormat";
import { cn } from "@/lib/utils";
import type { LabBoardRow } from "@/types/lab";
import { TONE_TEXT, VerdictBadge } from "./LabParts";

const TH = "px-1.5 py-1.5 text-left font-ui text-xs font-semibold uppercase tracking-wide text-text-muted leading-tight";
const TD = "px-1.5 py-1.5 font-data text-sm text-text-primary whitespace-nowrap align-top";
const NUM = "text-right tabular-nums";

export const detailHref = (id: string, version?: number) => `/lab/${encodeURIComponent(id)}${version === undefined ? "" : `?v=${version}`}`;

function NetBps({ v, ci }: { v: unknown; ci: unknown }) {
  const { value, ci: range } = bpsCi(v, ci);
  return (
    <span className="inline-flex flex-col items-end leading-tight">
      <span className={TONE_TEXT[ciTone(v, ci)]}>{value}</span>
      {range && <span className="text-xs text-text-muted">{range}</span>}
    </span>
  );
}

function Parity({ v }: { v: unknown }) {
  if (v === "passed" || v === "failed" || v === "pending") return <Badge variant={engineParityTone(v)}>{v}</Badge>;
  return <span className="text-text-muted">–</span>;
}

export function Leaderboard({ rows, fresh }: { rows: LabBoardRow[]; fresh: boolean }) {
  const sorted = sortBoard(rows);
  return (
    <div className={cn("overflow-x-auto rounded-sm border border-bg-border bg-bg-secondary", !fresh && "opacity-60")}>
      <table className="w-full min-w-[1240px] border-collapse">
        <thead>
          <tr className="border-b border-bg-border">
            <th className={cn(TH, "sticky left-0 z-10 bg-bg-secondary")}>Hypothesis</th>
            <th className={TH}>Verdict</th>
            <th className={TH}>Kind</th>
            <th className={TH}>Data window (UTC)</th>
            <th className={cn(TH, "text-right")} title="Parameter sets ever run: this family / all families">
              Trials fam / glob
            </th>
            <th className={cn(TH, "text-right")}>OOS trades</th>
            <th className={cn(TH, "text-right")} title="Net bps per trade at the retail fee tier (the verdict tier), 95 % bootstrap CI">
              Net bps retail
            </th>
            <th className={cn(TH, "text-right")} title="The same at the chosen fee tier; never the verdict">
              Net bps chosen
            </th>
            <th className={cn(TH, "text-right")} title="Sharpe per period of the series: /h hourly, /d daily">
              Sharpe
            </th>
            <th className={cn(TH, "text-right")} title="Deflated Sharpe with the family trial count">
              DSR
            </th>
            <th className={cn(TH, "text-right")} title="Probability of backtest overfitting">
              PBO
            </th>
            <th className={cn(TH, "text-right")} title="Benjamini-Hochberg q across the board">
              q
            </th>
            <th className={cn(TH, "text-right")} title="Smallest effect the sample could detect (80 % power, 5 % level)">
              Min. detectable bps
            </th>
            <th className={cn(TH, "text-right")} title="Trades and net bps recorded after registration only">
              Forward
            </th>
            <th className={TH}>Engine parity</th>
            <th className={TH}>Evaluated</th>
          </tr>
        </thead>
        <tbody>
          {sorted.map((r) => {
            const m = r.metrics ?? {};
            const fwd = typeof m.forward_trades === "number" ? m.forward_trades : null;
            return (
              <tr key={`${r.id}@${r.version}`} className="border-b border-bg-border/60 last:border-0 hover:bg-bg-tertiary/50">
                <td className={cn(TD, "sticky left-0 z-10 bg-bg-secondary max-w-[15rem] whitespace-normal")}>
                  <Link href={detailHref(r.id, r.version)} className="font-semibold text-info hover:underline">
                    {r.id} v{r.version}
                  </Link>
                  <span className="ml-2 text-xs text-text-muted">{r.family}</span>
                  <p className="mt-0.5 line-clamp-2 font-ui text-xs text-text-secondary">{firstLine(r.statement)}</p>
                </td>
                <td className={TD}>
                  <VerdictBadge verdict={r.verdict} />
                </td>
                <td className={TD}>{r.kind ?? "–"}</td>
                <td className={TD}>{windowText(m.data_from, m.data_to)}</td>
                <td className={cn(TD, NUM)} title={`${r.trials.hypothesis} of this version; ${r.trials_at_eval} when evaluated`}>
                  {count(r.trials.family)} / {count(r.trials.global)}
                </td>
                <td className={cn(TD, NUM)}>{count(m.oos_trades)}</td>
                <td className={cn(TD, NUM)}>
                  <NetBps v={m.net_bps_retail} ci={m.net_bps_retail_ci} />
                </td>
                <td className={cn(TD, NUM)}>
                  <NetBps v={m.net_bps_chosen} ci={m.net_bps_chosen_ci} />
                  {typeof m.fee_tier_chosen === "string" && <span className="block text-xs text-text-muted">{m.fee_tier_chosen}</span>}
                </td>
                <td className={cn(TD, NUM)}>
                  {fixed(m.sharpe, 2)}
                  {typeof m.sharpe === "number" && <span className="text-xs text-text-muted">{periodSuffix(m.sharpe_period)}</span>}
                </td>
                <td className={cn(TD, NUM)}>{prob(m.dsr)}</td>
                <td className={cn(TD, NUM)}>{prob(m.pbo)}</td>
                <td className={cn(TD, NUM)}>{prob(m.bh_q)}</td>
                <td className={cn(TD, NUM)}>{fixed(m.mde_bps, 1)}</td>
                <td className={cn(TD, NUM)}>
                  {fwd === null ? "–" : `${count(fwd)} · ${signed(m.forward_net_bps, 1)}`}
                </td>
                <td className={TD}>
                  <Parity v={m.engine_parity} />
                </td>
                <td className={TD} title={`${utcShort(r.evaluated_at)} UTC`}>{utcDay(r.evaluated_at)}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

/** The statement's first line: its title. */
export function firstLine(text: string): string {
  return text.trim().split("\n")[0] ?? "";
}
