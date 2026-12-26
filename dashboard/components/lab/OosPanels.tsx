/** `/lab/[id]`: in-sample beside out-of-sample, every parameter set on the test blocks, MAE / MFE. All information only. */
import { Badge } from "@/components/ui/Badge";
import { bpsCi, count, fixed, noRatioReason, plain, signed, windowText } from "@/lib/labFormat";
import { cn } from "@/lib/utils";
import type { LabDistribution, LabMetrics } from "@/types/lab";
import { Panel } from "./LabParts";

// Alignment is added per cell: `cn` only joins.
const TH = "px-2 py-1 font-ui text-xs font-semibold uppercase tracking-wide text-text-muted whitespace-nowrap";
const TD = "px-2 py-1 font-data text-sm tabular-nums text-text-primary whitespace-nowrap";
const OLD = "Evaluated before this number existed: run `python -m lab eval` again.";

const tone = (v: number | null | undefined) => (typeof v !== "number" ? "" : v > 0 ? "text-buy" : v < 0 ? "text-sell" : "");

function Empty({ children }: { children: string }) {
  return <p className="font-ui text-sm text-text-muted">{children}</p>;
}

function Head({ cols, left = 1 }: { cols: string[]; left?: number }) {
  return (
    <thead>
      <tr className="border-b border-bg-border">
        {cols.map((c, i) => (
          <th key={c} className={cn(TH, i < left ? "text-left" : "text-right")}>
            {c}
          </th>
        ))}
      </tr>
    </thead>
  );
}

function Ratio({ row }: { row: Parameters<typeof noRatioReason>[0] }) {
  const why = noRatioReason(row);
  if (why === null) return <>{fixed(row.oos_is_ratio, 2)}</>;
  return (
    <>
      – <span className="inline-block max-w-[7rem] whitespace-normal text-left align-middle font-ui text-xs text-text-muted">{why}</span>
    </>
  );
}

export function IsOosPanel({ metrics: m }: { metrics: LabMetrics }) {
  const all = m.is_oos;
  return (
    <Panel title="In sample beside out of sample">
      {!all ? (
        <Empty>{OLD}</Empty>
      ) : !m.folds?.length ? (
        <Empty>This result has no walk-forward fold, so there is nothing to compare.</Empty>
      ) : (
        <>
          <p className="pb-2 font-ui text-xs text-text-muted">Mean net bps per trade of the chosen set, on its train part and on the test part after it. No verdict input.</p>
          <div className="overflow-x-auto">
            <table className="w-full min-w-[640px] border-collapse">
              <Head cols={["Fold", "Test window (UTC)", "IS mean bps", "IS trades", "OOS mean bps", "OOS trades", "OOS / IS"]} left={2} />
              <tbody>
                {m.folds.map((f) => (
                  <tr key={f.fold} className="border-b border-bg-border/60">
                    <td className={cn(TD, "text-left")}>{f.fold}</td>
                    <td className={cn(TD, "text-left")}>{windowText(f.test_from, f.test_to)}</td>
                    <td className={cn(TD, "text-right", tone(f.is_mean_bps))}>{signed(f.is_mean_bps, 2)}</td>
                    <td className={cn(TD, "text-right")}>{count(f.is_trades)}</td>
                    <td className={cn(TD, "text-right", tone(f.oos_mean_bps))}>{signed(f.oos_mean_bps, 2)}</td>
                    <td className={cn(TD, "text-right")}>{count(f.oos_trades)}</td>
                    <td className={cn(TD, "text-right")}>
                      <Ratio row={f} />
                    </td>
                  </tr>
                ))}
                <tr className="font-semibold">
                  <td className={cn(TD, "text-left")} colSpan={2}>
                    All folds ({count(all.folds)} with both parts)
                  </td>
                  <td className={cn(TD, "text-right", tone(all.is_mean_bps))}>{signed(all.is_mean_bps, 2)}</td>
                  <td className={TD} />
                  <td className={cn(TD, "text-right", tone(all.oos_mean_bps))}>{signed(all.oos_mean_bps, 2)}</td>
                  <td className={cn(TD, "text-right")}>{count(all.oos_trades)}</td>
                  <td className={cn(TD, "text-right")}>
                    <Ratio row={all} />
                  </td>
                </tr>
              </tbody>
            </table>
          </div>
        </>
      )}
    </Panel>
  );
}

/** Grid order, as stored: no sorting by result and no control for it, because picking a row would be choosing on test data. */
export function SetsPanel({ metrics: m }: { metrics: LabMetrics }) {
  const rows = m.oos_by_set;
  return (
    <Panel title="All parameter sets, out of sample">
      {!rows ? (
        <Empty>{OLD}</Empty>
      ) : rows.length === 0 ? (
        <Empty>This result stored no parameter set.</Empty>
      ) : (
        <>
          {m.oos_by_set_note && (
            <p role="note" className="mb-2 border-l-2 border-warn bg-bg-primary/50 px-2.5 py-1.5 font-ui text-sm text-text-secondary">
              {m.oos_by_set_note}
            </p>
          )}
          <div className="overflow-x-auto">
            <table className="w-full min-w-[640px] border-collapse">
              <Head cols={["Parameters", "Trades", "Net bps", "95 % interval", "Blocks", "Times chosen"]} />
              <tbody>
                {rows.map((r) => {
                  const net = bpsCi(r.net_bps, r.net_bps_ci);
                  const params = Object.entries(r.params ?? {}).map(([k, v]) => `${k} = ${plain(v)}`);
                  return (
                    <tr key={r.set} className={cn("border-b border-bg-border/60 last:border-0", r.folds_chosen > 0 && "bg-bg-tertiary/40")}>
                      <td className={cn(TD, "text-left")}>{params.join(", ") || `set ${r.set}`}</td>
                      <td className={cn(TD, "text-right")}>{count(r.trades)}</td>
                      <td className={cn(TD, "text-right", tone(r.net_bps))}>{net.value}</td>
                      <td className={cn(TD, "text-right text-text-muted")}>{net.ci}</td>
                      <td className={cn(TD, "text-right")}>{count(r.blocks)}</td>
                      <td className={cn(TD, "text-right")}>
                        {r.folds_chosen > 0 ? <Badge variant="info">chosen ×{r.folds_chosen}</Badge> : "0"}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </>
      )}
    </Panel>
  );
}

const QUANTILES: [keyof LabDistribution, string][] = [
  ["mean", "Mean"],
  ["min", "Min"],
  ["p10", "P10"],
  ["p25", "P25"],
  ["p50", "Median"],
  ["p75", "P75"],
  ["p90", "P90"],
  ["max", "Max"],
];

export function MaeMfePanel({ metrics: m }: { metrics: LabMetrics }) {
  const x = m.mae_mfe;
  const rows: [string, LabDistribution][] = [];
  if (x?.mae_bps) rows.push(["MAE (worst open)", x.mae_bps]);
  if (x?.mfe_bps) rows.push(["MFE (best open)", x.mfe_bps]);
  return (
    <Panel title="MAE / MFE of out-of-sample trades, bps">
      {rows.length === 0 ? (
        <Empty>{x === undefined ? OLD : "The runs behind this result stored no excursions."}</Empty>
      ) : (
        <>
          {x?.note && <p className="pb-2 font-ui text-xs text-text-muted">{x.note}</p>}
          <div className="overflow-x-auto">
            <table className="w-full min-w-[640px] border-collapse">
              <Head cols={["", "Trades", ...QUANTILES.map((q) => q[1])]} />
              <tbody>
                {rows.map(([label, d]) => (
                  <tr key={label} className="border-b border-bg-border/60 last:border-0">
                    <td className={cn(TD, "text-left")}>{label}</td>
                    <td className={cn(TD, "text-right")}>{count(d.n)}</td>
                    {QUANTILES.map(([k]) => (
                      <td key={k} className={cn(TD, "text-right")}>
                        {signed(d[k], 1)}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
    </Panel>
  );
}
