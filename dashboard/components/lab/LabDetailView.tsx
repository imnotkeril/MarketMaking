/** `/lab/[id]`: statement, result, power sentence, grid, exposure to rules 1-5, folds, OOS equity, trades sample. */
"use client";

import Link from "next/link";
import { Badge } from "@/components/ui/Badge";
import { useLabDetail } from "@/lib/labApi";
import {
  bpsCi,
  ciTone,
  count,
  fixed,
  num,
  parseExposure,
  parseGrid,
  periodSuffix,
  price,
  prob,
  signed,
  tradePrices,
  utcShort,
  windowText,
} from "@/lib/labFormat";
import { cn } from "@/lib/utils";
import type { LabHypothesisDetail, LabTrade } from "@/types/lab";
import { BarsPanel } from "./BarsPanel";
import { DrawdownChart, EquityChart } from "./EquityChart";
import { Banner, Disclaimer, Panel, PowerNote, TONE_TEXT, VerdictBadge } from "./LabParts";
import { IsOosPanel, MaeMfePanel, SetsPanel } from "./OosPanels";
import { ScanPanel } from "./ScanPanel";

const TH = "px-2 py-1 text-left font-ui text-xs font-semibold uppercase tracking-wide text-text-muted whitespace-nowrap";
const TD = "px-2 py-1 font-data text-sm text-text-primary whitespace-nowrap";

function Stat({ label, children, title }: { label: string; children: React.ReactNode; title?: string }) {
  return (
    <div title={title} className="flex min-w-0 flex-col gap-0.5 rounded-sm border border-bg-border bg-bg-primary/50 px-2.5 py-1.5">
      <span className="font-data text-[10px] uppercase tracking-wider text-text-muted">{label}</span>
      <span className="font-data text-sm text-text-primary">{children}</span>
    </div>
  );
}

function Json({ value }: { value: unknown }) {
  return <pre className="max-h-64 overflow-auto rounded-sm bg-bg-primary/60 p-2 font-data text-xs text-text-secondary">{JSON.stringify(value, null, 2)}</pre>;
}

function Result({ d }: { d: LabHypothesisDetail }) {
  const r = d.result;
  if (!r) {
    return (
      <Banner tone="info">
        <p>Not evaluated yet: this version has {d.hypothesis.runs} run{d.hypothesis.runs === 1 ? "" : "s"} and no result. Numbers appear after `python -m lab eval`.</p>
      </Banner>
    );
  }
  const m = r.metrics;
  const retail = bpsCi(m.net_bps_retail, m.net_bps_retail_ci);
  const chosen = bpsCi(m.net_bps_chosen, m.net_bps_chosen_ci);
  return (
    <>
      <PowerNote metrics={m} />
      <div className="grid grid-cols-2 gap-2 md:grid-cols-4 xl:grid-cols-6">
        <Stat label="OOS trades">{count(m.oos_trades)}</Stat>
        <Stat label="Net bps retail" title="Verdict tier, 95 % bootstrap CI">
          <span className={TONE_TEXT[ciTone(m.net_bps_retail, m.net_bps_retail_ci)]}>{retail.value}</span> <span className="text-text-muted">{retail.ci}</span>
        </Stat>
        <Stat label={`Net bps chosen${typeof m.fee_tier_chosen === "string" ? ` (${m.fee_tier_chosen})` : ""}`} title="Shown beside, never the verdict">
          <span className={TONE_TEXT[ciTone(m.net_bps_chosen, m.net_bps_chosen_ci)]}>{chosen.value}</span> <span className="text-text-muted">{chosen.ci}</span>
        </Stat>
        <Stat label={`Sharpe${periodSuffix(m.sharpe_period)}`} title="Per period of the series: /h hourly, /d daily">
          {fixed(m.sharpe, 2)}
        </Stat>
        <Stat label="DSR" title={`Deflated Sharpe, ${r.trials} trials`}>
          {prob(m.dsr)}
        </Stat>
        <Stat label="PBO">{prob(m.pbo)}</Stat>
        <Stat label="q (BH)">{prob(m.bh_q)}</Stat>
        <Stat label="Min. detectable bps">{fixed(m.mde_bps, 1)}</Stat>
        <Stat label="Forward since registration" title="Recorded after the hypothesis was registered">
          {num(m.forward_trades) === null ? "–" : `${count(m.forward_trades)} trades · ${signed(m.forward_net_bps, 1)} bps`}
        </Stat>
        <Stat label="Engine parity">{typeof m.engine_parity === "string" ? m.engine_parity : "–"}</Stat>
        <Stat label="Data window (UTC)">{windowText(m.data_from, m.data_to)}</Stat>
        <Stat label="Evaluated">{utcShort(r.evaluated_at)}</Stat>
      </div>
    </>
  );
}

function GridPanel({ grid }: { grid: unknown }) {
  const g = parseGrid(grid);
  if (g.axes.length === 0) return grid ? <Json value={grid} /> : <p className="font-ui text-sm text-text-muted">No grid registered.</p>;
  return (
    <div className="flex flex-col gap-2">
      <p className="font-ui text-sm text-text-secondary">{g.sets === null ? "Parameter sets" : `${g.sets} parameter sets`}, every combination of:</p>
      <dl className="grid gap-x-4 gap-y-1 sm:grid-cols-[max-content_1fr]">
        {g.axes.map((a) => (
          <div key={a.name} className="contents">
            <dt className="font-data text-sm text-info">{a.name}</dt>
            <dd className="font-data text-sm text-text-primary">
              {a.values.join(", ")}
              {a.src && <span className="ml-2 font-ui text-xs text-text-muted">{a.src}</span>}
            </dd>
          </div>
        ))}
      </dl>
    </div>
  );
}

function ExposurePanel({ exposure }: { exposure: unknown }) {
  const rows = parseExposure(exposure);
  if (rows.length === 0) return exposure ? <Json value={exposure} /> : <p className="font-ui text-sm text-text-muted">No exposure registered.</p>;
  return (
    <ul className="flex flex-col gap-2">
      {rows.map((r) => (
        <li key={r.key} className="flex flex-col gap-0.5 sm:flex-row sm:gap-3">
          <span className="flex shrink-0 items-center gap-2 sm:w-56">
            <span className="font-data text-sm text-text-primary">{r.rule === null ? r.name : `Rule ${r.rule}`}</span>
            {r.rule !== null && <span className="font-ui text-xs text-text-muted">{r.name}</span>}
            {r.exposed !== null && <Badge variant={r.exposed ? "warn" : "buy"}>{r.exposed ? "exposed" : "not exposed"}</Badge>}
          </span>
          <span className="font-ui text-sm text-text-secondary">{r.effect}</span>
        </li>
      ))}
    </ul>
  );
}

function FoldsPanel({ folds }: { folds: LabHypothesisDetail["folds"] }) {
  if (folds.length === 0) return <p className="font-ui text-sm text-text-muted">No runs yet.</p>;
  return (
    <div className="overflow-x-auto">
      <table className="w-full border-collapse">
        <thead>
          <tr className="border-b border-bg-border">
            <th className={TH}>Fold</th>
            <th className={TH}>Window (UTC)</th>
            <th className={cn(TH, "text-right")}>Runs</th>
            <th className={cn(TH, "text-right")}>OK</th>
            <th className={cn(TH, "text-right")}>Param sets</th>
          </tr>
        </thead>
        <tbody>
          {folds.map((f, i) => (
            <tr key={i} className="border-b border-bg-border/60 last:border-0">
              <td className={TD}>{f.fold === null ? "–" : f.fold}</td>
              <td className={TD}>{windowText(f.window_start, f.window_end)}</td>
              <td className={cn(TD, "text-right")}>{f.runs}</td>
              <td className={cn(TD, "text-right", f.ok_runs < f.runs && "text-warn")}>{f.ok_runs}</td>
              <td className={cn(TD, "text-right")}>{f.params}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function TradesPanel({ trades }: { trades: LabTrade[] }) {
  const shown = trades.slice(0, 50);
  const prices = shown.map(tradePrices);
  // A `bars` sample of several-leg trades has no one price: no columns of dashes.
  const priced = prices.some((p) => p.entry !== null || p.exit !== null);
  return (
    <div className="overflow-x-auto">
      <table className="w-full min-w-[640px] border-collapse">
        <thead>
          <tr className="border-b border-bg-border">
            <th className={TH}>Entry (UTC)</th>
            <th className={TH}>Symbol</th>
            <th className={TH}>Side</th>
            {priced && <th className={cn(TH, "text-right")}>Entry</th>}
            {priced && <th className={cn(TH, "text-right")}>Exit</th>}
            <th className={cn(TH, "text-right")}>Net bps</th>
            <th className={TH}>Exit reason</th>
            <th className={cn(TH, "text-right")}>Fold</th>
          </tr>
        </thead>
        <tbody>
          {shown.map((t, i) => (
            <tr key={i} className="border-b border-bg-border/60 last:border-0">
              <td className={TD}>{utcShort(t.entry_ts)}</td>
              <td className={TD}>{t.symbol ?? "–"}</td>
              <td className={cn(TD, t.side === "buy" ? "text-buy" : t.side === "sell" ? "text-sell" : "")}>{t.side ?? "–"}</td>
              {priced && <td className={cn(TD, "text-right")}>{price(prices[i].entry)}</td>}
              {priced && <td className={cn(TD, "text-right")}>{price(prices[i].exit)}</td>}
              <td className={cn(TD, "text-right", num(t.net_bps) === null ? "" : (t.net_bps as number) >= 0 ? "text-buy" : "text-sell")}>{signed(t.net_bps, 2)}</td>
              <td className={TD}>{t.exit_reason ?? "–"}</td>
              <td className={cn(TD, "text-right")}>{t.fold ?? "–"}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {trades.length > shown.length && <p className="px-2 pt-1 font-ui text-xs text-text-muted">First {shown.length} of {trades.length} sampled trades.</p>}
    </div>
  );
}

function Body({ d }: { d: LabHypothesisDetail }) {
  const h = d.hypothesis;
  // A scan nominates pairs only: the out-of-sample panels would be empty or misleading.
  const scan = h.kind === "scan";
  return (
    <>
      <Panel title="Statement">
        <p className="max-w-4xl whitespace-pre-line font-ui text-sm text-text-primary">{h.statement.trim()}</p>
        <p className="mt-2 max-w-4xl font-ui text-sm text-text-secondary">
          <span className="font-semibold text-text-primary">Objective: </span>
          {h.objective.trim()}
        </p>
        <p className="mt-2 font-data text-xs text-text-muted">
          family {h.family} · kind {h.kind ?? "–"} · registered {utcShort(h.created_at)} UTC · spec {h.spec_hash.slice(0, 12)} · trials {h.trials.hypothesis} this version / {h.trials.family}{" "}
          family / {h.trials.global} global
        </p>
      </Panel>

      {scan && d.result ? <ScanPanel result={d.result} /> : <Result d={d} />}

      {h.kind === "bars" && d.result && <BarsPanel metrics={d.result.metrics} />}

      {!scan && (
        <Panel title={h.kind === "bars" ? "Out-of-sample equity (cumulative net bps of deposit, marked to market)" : "Out-of-sample equity (cumulative net bps, retail tier)"}>
          {d.oos_equity && d.oos_equity.length > 0 ? (
            <div className="flex flex-col gap-3">
              <EquityChart points={d.oos_equity} />
              <DrawdownChart points={d.oos_equity} />
            </div>
          ) : (
            <p className="py-8 text-center font-ui text-sm text-text-muted">{d.result ? "The evaluation stored no equity curve." : "No out-of-sample result yet."}</p>
          )}
        </Panel>
      )}

      {!scan && d.result && (
        <>
          <IsOosPanel metrics={d.result.metrics} />
          <SetsPanel metrics={d.result.metrics} />
          <MaeMfePanel metrics={d.result.metrics} />
        </>
      )}

      <div className="grid gap-2 xl:grid-cols-2">
        <Panel title="Parameter grid">
          <GridPanel grid={d.grid} />
        </Panel>
        <Panel title="Exposure to rules 1-5">
          <ExposurePanel exposure={d.exposure} />
        </Panel>
      </div>

      {!scan && (
        <>
          <Panel title={`Folds (${d.folds.length}) · runs ${d.runs.total}`}>
            <FoldsPanel folds={d.folds} />
          </Panel>

          <Panel title="Sample of out-of-sample trades">
            {d.sample_trades && d.sample_trades.length > 0 ? (
              <TradesPanel trades={d.sample_trades} />
            ) : (
              <p className="py-4 text-center font-ui text-sm text-text-muted">{d.result ? "The evaluation stored no trade sample." : "No out-of-sample result yet."}</p>
            )}
          </Panel>
        </>
      )}
    </>
  );
}

export function LabDetailView({ id, version }: { id: string; version?: number }) {
  const r = useLabDetail(id, version);
  const d = r.data;
  const gone = r.status === 404 && d === null;

  return (
    <div className="h-full overflow-auto p-2 flex flex-col gap-2">
      <header className="flex flex-wrap items-center gap-x-3 gap-y-2 px-0.5">
        <Link href="/lab" className="font-ui text-sm text-info hover:underline">
          ← Lab
        </Link>
        <h1 className="font-ui text-lg font-semibold text-text-primary">
          {id}
          {d && <span className="ml-1 text-text-secondary">v{d.hypothesis.version}</span>}
        </h1>
        {d && <VerdictBadge verdict={d.hypothesis.verdict} />}
        <Badge variant="info">Research</Badge>
        {d && d.versions.length > 1 && (
          <span className="flex items-center gap-1 font-data text-xs text-text-muted">
            versions
            {d.versions.map((v) => (
              <Link
                key={v}
                href={`/lab/${encodeURIComponent(id)}?v=${v}`}
                className={cn("rounded-sm border px-1.5 py-0.5", v === d.hypothesis.version ? "border-info text-info" : "border-bg-border hover:bg-bg-tertiary")}
              >
                v{v}
              </Link>
            ))}
          </span>
        )}
      </header>

      {r.loading && <p className="py-16 text-center font-ui text-sm text-text-secondary">Reading {id} from the bot API</p>}

      {gone && (
        <Banner tone="warn">
          <p>{r.error}</p>
          <p className="text-text-secondary">
            Nothing is registered under this id on the running database. <Link href="/lab" className="text-info hover:underline">Back to the board</Link>.
          </p>
        </Banner>
      )}

      {r.error && !gone && !r.loading && (
        <Banner tone="sell">
          <p>{r.error}</p>
          {d && <p>The page below is the last good answer and may be out of date.</p>}
        </Banner>
      )}

      {d && <Body d={d} />}

      <Disclaimer />
    </div>
  );
}
