/**
 * F2-14 daily discipline strip: day P&L on equity (fees and funding included)
 * against the loss limit (bar of % used) and the optional profit lock, plus the
 * day's closed round trips from the server (`/api/tm/day_stats`): trades, win
 * rate, net after fees, fees, max drawdown of the closed-trade curve.
 */
"use client";

import { useEffect, useState } from "react";
import { loadDayStats, useTmStore } from "@/lib/tmApi";
import { cn, pnlColor } from "@/lib/utils";
import type { TmDayStats } from "@/types";

const REFRESH_MS = 15_000;

const usd = (v: number) => `${v >= 0 ? "+" : "−"}${Math.abs(v).toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;

/** Share of the daily loss limit used: 0 at or above flat, 1 at the limit. */
export function limitUsed(dailyPnl: number, limit: number): number {
  if (!(limit > 0) || dailyPnl >= 0) return 0;
  return Math.min(1, -dailyPnl / limit);
}

export function DayStats() {
  const account = useTmStore((s) => s.account);
  const nFills = useTmStore((s) => s.fills.length);
  const [st, setSt] = useState<TmDayStats | null>(null);

  useEffect(() => {
    let alive = true;
    const load = () => void loadDayStats().then((d) => alive && d && setSt(d));
    load();
    const t = window.setInterval(load, REFRESH_MS);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [nFills]);

  if (!account) return null;
  const used = limitUsed(account.daily_pnl, account.daily_loss_limit);
  const tone = used >= 0.8 ? "bg-sell" : used >= 0.5 ? "bg-warn" : "bg-buy";
  return (
    <div className="flex flex-wrap items-center gap-x-5 gap-y-0.5 border-b border-bg-border px-3 py-1 font-data text-sm" data-testid="day-stats">
      <span className="font-ui text-xs uppercase tracking-wide text-text-muted">Day {account.day}</span>
      <span>
        P&L <span className={pnlColor(account.daily_pnl)}>{usd(account.daily_pnl)}</span>
        <span className="text-text-muted"> incl. fees</span>
      </span>
      <span className="flex items-center gap-1" title={`Loss lock at −${account.daily_loss_limit.toFixed(2)}`}>
        <span className="text-text-muted">limit</span>
        <span className="relative inline-block h-1.5 w-28 overflow-hidden rounded bg-bg-tertiary ring-1 ring-bg-border">
          <span className={cn("absolute inset-y-0 left-0", tone)} style={{ width: `${used * 100}%` }} />
        </span>
        <span className={used >= 0.8 ? "text-sell" : ""}>{(used * 100).toFixed(0)}% of −{account.daily_loss_limit.toFixed(0)}</span>
      </span>
      {account.daily_profit_lock !== null && (
        <span className="text-text-muted">
          profit lock +{account.daily_profit_lock.toFixed(0)}
        </span>
      )}
      <span>
        <span className="text-text-muted">trades</span> {st?.trades ?? "–"}
      </span>
      <span>
        <span className="text-text-muted">win</span> {st?.win_rate === null || st === null ? "–" : `${(st.win_rate * 100).toFixed(0)}% (${st.wins}/${st.trades})`}
      </span>
      <span>
        <span className="text-text-muted">closed net</span> <span className={pnlColor(st?.net ?? 0)}>{st ? usd(st.net) : "–"}</span>
      </span>
      <span>
        <span className="text-text-muted">fees</span> {st ? st.fees.toFixed(2) : "–"}
      </span>
      <span>
        <span className="text-text-muted">max DD</span> {st ? st.max_dd.toFixed(2) : "–"}
      </span>
    </div>
  );
}
