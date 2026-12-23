/** `/screener?view=pairs`: the latest pair scan (`GET /api/lab/scans`). It nominates pairs; read only. */
"use client";

import Link from "next/link";
import { useState } from "react";
import { Banner, Disclaimer } from "@/components/lab/LabParts";
import { SCAN_LIMIT, scanPath, useLabScan, useLatestScan } from "@/lib/labApi";
import { count, fixed, pValue, signed, utcDay, utcShort, windowText } from "@/lib/labFormat";
import { cn } from "@/lib/utils";

// Alignment is added per cell: `cn` only joins, so a base `text-right` would beat a later `text-left`.
const TH = "px-2 py-1.5 font-ui text-xs font-semibold uppercase tracking-wide text-text-muted whitespace-nowrap";
const TD = "px-2 py-1 font-data text-sm tabular-nums whitespace-nowrap";
const TH_NUM = cn(TH, "text-right");
const TD_NUM = cn(TD, "text-right");
const BTN = "rounded-sm border border-bg-border px-2 py-1 font-data text-xs text-text-secondary hover:bg-bg-tertiary disabled:opacity-40";

export function PairsView() {
  const latest = useLatestScan();
  const head = latest.data?.items[0];
  const [interval, setIntervalFilter] = useState("");
  const [offset, setOffset] = useState(0);
  const r = useLabScan(head ? scanPath(head.id, head.version, interval, offset) : null);
  const scan = r.data;
  const error = latest.error ?? r.error;
  const none = latest.data !== null && latest.data.total === 0;
  const loading = latest.loading || (head !== undefined && r.loading);
  const pick = (v: string) => {
    setIntervalFilter(v);
    setOffset(0);
  };
  // The interval buttons stay while another filter or page loads.
  const [intervals, setIntervals] = useState<string[]>([]);
  if (scan && scan.intervals.join() !== intervals.join()) setIntervals(scan.intervals);

  return (
    <div className="flex flex-col gap-2 p-2">
      <p role="note" className="border-l-2 border-warn bg-bg-secondary px-2.5 py-2 font-ui text-sm text-text-secondary">
        A scan only nominates pairs. It is not evidence that trading them earns anything: q is in-sample over the whole window. A pair still has to pass a walk-forward test.
      </p>

      {error && (
        <Banner tone={latest.status === 404 ? "warn" : "sell"}>
          <p>{latest.status === 404 ? "The running bot has no scan API yet (404). It is live after the next bot rebuild." : `${error} Retrying every minute.`}</p>
          {scan && <p>The table below is the last good answer.</p>}
        </Banner>
      )}

      {none && (
        <section className="rounded-sm border border-bg-border bg-bg-secondary px-4 py-6">
          <h2 className="font-ui text-lg font-semibold text-text-primary">No pair scan stored yet</h2>
          <p className="mt-1 max-w-3xl font-ui text-sm text-text-secondary">The lab tests every pair of its coin list for cointegration on stored bars. To store a scan, run:</p>
          <p className="mt-2 font-data text-sm font-semibold text-info">python -m lab scan</p>
        </section>
      )}

      {head && (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1 font-data text-xs text-text-secondary">
          <Link href={`/lab/${encodeURIComponent(head.id)}?v=${head.version}`} className="text-sm font-semibold text-info hover:underline">
            {head.id} v{head.version}
          </Link>
          {scan && (
            <>
              <span>family size {count(scan.family_size)} pairs per interval</span>
              <span>window {windowText(scan.window_start, scan.window_end)} (UTC)</span>
              <span>
                {count(scan.candidates)} candidates · {count(scan.failed)} not computed
              </span>
              <span title={`${utcShort(scan.evaluated_at)} UTC`}>scanned {utcDay(scan.evaluated_at)}</span>
            </>
          )}
          {intervals.length > 0 && (
            <span role="group" aria-label="Interval" className="flex gap-1">
              {["", ...intervals].map((v) => (
                <button key={v || "all"} type="button" aria-pressed={v === interval} onClick={() => pick(v)} className={cn(BTN, v === interval && "border-info text-text-primary")}>
                  {v || "all"}
                </button>
              ))}
            </span>
          )}
        </div>
      )}

      {loading && !error && <p className="py-16 text-center font-ui text-sm text-text-secondary">Reading the latest scan from the bot API</p>}

      {scan && scan.rows.items.length === 0 && <p className="py-8 text-center font-ui text-sm text-text-muted">The scan stored no pair for this filter.</p>}

      {scan && scan.rows.items.length > 0 && (
        <>
          <div className="overflow-x-auto rounded-sm border border-bg-border bg-bg-secondary">
            <table className="w-full min-w-[640px] border-collapse">
              <thead>
                <tr className="border-b border-bg-border">
                  <th className={cn(TH, "sticky left-0 bg-bg-secondary text-left")}>Pair</th>
                  <th className={TH_NUM}>Interval</th>
                  <th className={TH_NUM} title="Engle-Granger p-value on log closes">p</th>
                  <th className={TH_NUM} title="Benjamini-Hochberg q over every pair of the interval">q</th>
                  <th className={TH_NUM} title="Hedge ratio">Beta</th>
                  <th className={TH_NUM} title="Half-life of the spread, bars">Half-life</th>
                  <th className={TH_NUM} title="One round trip after fees, slippage and funding">Net edge bps</th>
                  <th className={TH_NUM}>Bars</th>
                </tr>
              </thead>
              <tbody>
                {scan.rows.items.map((x) => (
                  <tr key={`${x.pair}@${x.interval}`} title={x.error ?? undefined} className="border-b border-bg-border/60 last:border-0 hover:bg-bg-tertiary/50">
                    <td className={cn(TD, "sticky left-0 bg-bg-secondary text-left text-text-primary")}>
                      {x.pair}
                      {/* The sticky column must stay narrow: a long error wraps under the pair. */}
                      {x.status === "failed" && <span className="block w-40 whitespace-normal break-words text-xs text-warn sm:w-72">{x.error ?? "not computed"}</span>}
                    </td>
                    <td className={TD_NUM}>{x.interval}</td>
                    <td className={TD_NUM}>{pValue(x.p)}</td>
                    <td className={TD_NUM}>{pValue(x.q)}</td>
                    <td className={TD_NUM}>{fixed(x.beta, 3)}</td>
                    <td className={TD_NUM}>{fixed(x.half_life_bars, 1)}</td>
                    <td className={cn(TD_NUM, x.net_edge_bps === null ? "" : x.net_edge_bps > 0 ? "text-buy" : "text-sell")}>{signed(x.net_edge_bps, 1)}</td>
                    <td className={TD_NUM}>{count(x.n_bars)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <div className="flex flex-wrap items-center gap-2 font-data text-xs text-text-muted">
            <span>
              {count(scan.rows.offset + 1)}–{count(scan.rows.offset + scan.rows.items.length)} of {count(scan.rows.total)}, lowest q first
            </span>
            <button type="button" className={BTN} disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - SCAN_LIMIT))}>
              Previous
            </button>
            <button type="button" className={BTN} disabled={offset + SCAN_LIMIT >= scan.rows.total} onClick={() => setOffset(offset + SCAN_LIMIT)}>
              Next
            </button>
          </div>
        </>
      )}

      <Disclaimer />
    </div>
  );
}
