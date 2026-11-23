/** Shared formatting + sample-size rules for empty/warm-up states (U-01). */

/** Minimum closed fills (with a realized P&L) before ratio KPIs are shown. */
export const MIN_FILLS_KPI = 20;
/** Minimum days of P&L history before a Sharpe ratio is meaningful. */
export const MIN_SHARPE_DAYS = 7;
/** Print chart / orderbook heatmap window that must fill before the view is complete (s). */
export const WARMUP_WINDOW_S = 180;

/** RFC3339 -> "2026-11-23 00:13:16 UTC". Falls back to the raw string. */
export function fmtUtc(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return `${d.toISOString().slice(0, 19).replace("T", " ")} UTC`;
}
