/**
 * Configuration View (§9 Page 8, read-only). Shows the bot's loaded config.yaml
 * (secrets live in env, not here) plus a live risk-usage card from the position
 * store so limits are seen against current utilization.
 */
"use client";

import { useBotConfigYaml, parseRiskLimits } from "@/lib/configApi";
import { usePnlStore } from "@/stores/pnlStore";
import { usePositionStore } from "@/stores/positionStore";
import { ProgressBar } from "@/components/ui/ProgressBar";
import { cn, fmtNum } from "@/lib/utils";

export function ConfigView() {
  const pos = usePositionStore((s) => s.current);
  const pnl = usePnlStore((s) => s.current);
  // JWT-protected /api/config of the selected pair's bot (cached, 401 => logout)
  const { yaml, error: err } = useBotConfigYaml();
  const limits = yaml ? parseRiskLimits(yaml) : null;
  const lossLimit = limits?.dailyLossLimitUsd ?? null;

  return (
    <div className="grid grid-cols-1 lg:grid-cols-3 gap-2 h-full p-2">
      <div className="lg:col-span-2 panel min-h-0">
        <div className="panel-header"><h3 className="panel-title">config.yaml</h3><span className="font-ui text-xs text-text-muted">read-only</span></div>
        <div className="panel-body p-0 overflow-auto">
          {err ? (
            <div className="p-4 text-text-muted font-ui text-sm">Config unavailable ({err})</div>
          ) : (
            <pre className="p-3 font-data text-xs leading-relaxed whitespace-pre">
              {(yaml ?? "Loading…").split("\n").map((line, i) => {
                const isSection = /^[a-zA-Z_]+:\s*$/.test(line);
                const kv = line.match(/^(\s*)([a-zA-Z0-9_]+):\s*(.+)$/);
                if (isSection) return <div key={i} className="text-accent font-semibold mt-2">{line}</div>;
                if (kv)
                  return (
                    <div key={i}>
                      <span className="text-text-muted">{kv[1]}{kv[2]}: </span>
                      <span className="text-text-primary">{kv[3]}</span>
                    </div>
                  );
                return <div key={i} className="text-text-muted">{line || " "}</div>;
              })}
            </pre>
          )}
        </div>
      </div>

      <div className="panel min-h-0">
        <div className="panel-header"><h3 className="panel-title">Live Risk Usage</h3></div>
        <div className="panel-body flex flex-col gap-3 p-3 font-data text-xs">
          {pos ? (
            <>
              <RiskRow label="Position Utilization" pct={pos.utilization_pct} detail={`${fmtNum(pos.net_eth, 3)} / ${fmtNum(pos.max_allowed_eth, 2)}`} />
              <div className="flex justify-between"><span className="text-text-secondary">Side</span><span className={cn(pos.side === "LONG" ? "text-buy" : pos.side === "SHORT" ? "text-sell" : "text-text-muted")}>{pos.side}</span></div>
              <div className="flex justify-between"><span className="text-text-secondary">Inventory Skew</span><span>{fmtNum(pos.inventory_skew_bps, 1)} bps</span></div>
              {lossLimit !== null && pnl && (
                <RiskRow
                  label="Daily Loss Limit"
                  pct={Math.max(0, (-pnl.net / lossLimit) * 100)}
                  detail={`net ${fmtNum(pnl.net, 2)} / -${fmtNum(lossLimit, 0)} USD`}
                />
              )}
              {limits?.maxDrawdownPct != null && (
                <div className="flex justify-between"><span className="text-text-secondary">Max Drawdown (limit)</span><span>{fmtNum(limits.maxDrawdownPct * 100, 0)}%</span></div>
              )}
            </>
          ) : (
            <span className="text-text-muted">Awaiting position data…</span>
          )}
        </div>
      </div>
    </div>
  );
}

function RiskRow({ label, pct, detail }: { label: string; pct: number; detail: string }) {
  const color = pct >= 80 ? "text-sell" : pct >= 50 ? "text-warn" : "text-buy";
  return (
    <div className="flex flex-col gap-1">
      <div className="flex justify-between">
        <span className="text-text-secondary">{label}</span>
        <span className={color}>{fmtNum(pct, 1)}%</span>
      </div>
      <ProgressBar pct={pct} />
      <span className="text-text-muted text-[10px]">{detail}</span>
    </div>
  );
}
