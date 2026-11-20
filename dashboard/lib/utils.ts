/** Tiny className combiner — avoids pulling in `clsx` for one helper. */
export function cn(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(" ");
}

/** Format a number with a fixed number of decimals, using a non-breaking minus for alignment. */
export function fmtNum(value: number, decimals = 2): string {
  return value.toFixed(decimals);
}

/** Format a USD amount with sign and $ prefix, e.g. +$110.52 / -$23.17. */
export function fmtUsd(value: number, decimals = 2): string {
  const sign = value > 0 ? "+" : value < 0 ? "-" : "";
  return `${sign}$${Math.abs(value).toFixed(decimals)}`;
}

/** Format basis points, e.g. +18 bps / -10.6 bps. */
export function fmtBps(value: number, decimals = 1): string {
  const sign = value > 0 ? "+" : "";
  return `${sign}${value.toFixed(decimals)} bps`;
}

/** Color class for a P&L-like number: green if >0, red if <0, neutral otherwise. */
export function pnlColor(value: number): string {
  if (value > 0) return "text-buy";
  if (value < 0) return "text-sell";
  return "text-text-secondary";
}

/** Format seconds as Xh Ym (uptime display). */
export function fmtUptime(totalSeconds: number): string {
  const h = Math.floor(totalSeconds / 3600);
  const m = Math.floor((totalSeconds % 3600) / 60);
  return `${h}h ${m}m`;
}

/** Format an ISO timestamp as HH:MM:SS (local). */
export function fmtTime(iso: string): string {
  const d = new Date(iso);
  return d.toLocaleTimeString("en-US", { hour12: false });
}
