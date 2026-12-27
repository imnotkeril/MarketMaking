/** All instances together: exposure and daily loss against the limits of the host, and its halts. */
"use client";

import { ProgressBar } from "@/components/ui/ProgressBar";
import { lossUsedPct, money, runningCount, sharePct, signedMoney } from "@/lib/stFormat";
import { fmtUtc } from "@/lib/format";
import { cn, pnlColor } from "@/lib/utils";
import type { StHost, StInstance } from "@/types";

function Figure({ label, children, note, pct }: { label: string; children: React.ReactNode; note: string; pct?: number | null }) {
  return (
    <div className="flex flex-col gap-1 min-w-0">
      <span className="font-ui text-sm text-text-secondary">{label}</span>
      <span className="font-data text-lg text-text-primary">{children}</span>
      {pct !== undefined && pct !== null && <ProgressBar pct={pct} />}
      <span className="font-data text-xs text-text-secondary">{note}</span>
    </div>
  );
}

export function HostPanel({ host, instances }: { host: StHost; instances: StInstance[] }) {
  const gross = sharePct(host.gross_usd, host.max_gross_usd);
  const loss = lossUsedPct(host.day_pnl, host.day_loss_limit);
  const running = runningCount(instances);
  const killed = instances.filter((i) => i.killed).length;
  return (
    <section className="panel h-auto" aria-label="All instances together">
      <div className="panel-header">
        <h2 className="panel-title">Host limits</h2>
      </div>
      {(host.killed || host.day_lock_reason !== null) && (
        <div className="mx-2 mb-1 flex flex-col gap-1 border-l-2 border-sell bg-sell/10 px-2 py-1.5 font-ui text-sm text-text-primary" role="alert">
          {host.killed && <p>All instances are killed{host.kill_reason ? `: ${host.kill_reason}` : ""}. Nothing opens until the kill is cleared.</p>}
          {host.day_lock_reason !== null && (
            <p>
              All instances are locked{host.day_lock_until ? ` until ${fmtUtc(host.day_lock_until)}` : ""}: {host.day_lock_reason}
            </p>
          )}
        </div>
      )}
      <div className="grid grid-cols-2 lg:grid-cols-4 gap-x-6 gap-y-3 p-2.5 pt-1.5">
        <Figure label="Exposure, resting orders included" pct={gross} note={`limit ${money(host.max_gross_usd, 0)}${gross === null ? "" : `, ${gross.toFixed(0)}% used`}`}>
          {money(host.gross_usd, 0)}
        </Figure>
        <Figure label="Day P&L" pct={loss} note={`loss limit ${money(host.day_loss_limit)}${loss === null ? "" : `, ${loss.toFixed(0)}% used`}`}>
          <span className={pnlColor(host.day_pnl)}>{signedMoney(host.day_pnl)}</span>
        </Figure>
        <Figure label="Equity at 00:00 UTC" note="base of the daily loss limit">
          {money(host.day_start_equity)}
        </Figure>
        <Figure label="Running instances" note={killed > 0 ? `${killed} killed` : "none killed"}>
          <span className={cn(running < instances.length && "text-warn")}>
            {running} of {instances.length}
          </span>
        </Figure>
      </div>
    </section>
  );
}
