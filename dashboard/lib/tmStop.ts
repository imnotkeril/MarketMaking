/**
 * TERM-01: the protecting stop the server will set for the next order, as the
 * ticket shows it. The server decides (`platform/account/stops.rs`); this only
 * mirrors its default for the preview. Pure, tested by `tmStop.test.mjs`.
 */

export type StopSide = "BUY" | "SELL";

/** Size, side and stop taken from the position calculator. */
export interface CalcTicket {
  symbol: string;
  qty: string;
  side: StopSide;
  stop: string;
}

const decimals = (tick: string) => (tick.includes(".") ? tick.split(".")[1].replace(/0+$/, "").length : 0);

/** `price` on the nearest tick. */
export function toTick(price: number, tick: string): string {
  const t = Number(tick);
  return t > 0 ? (Math.round(price / t) * t).toFixed(decimals(tick)) : String(price);
}

/** Default stop at `pct` from `from`: a long rounds down, a short up. */
export function defaultStop(side: StopSide, from: number, pct: number, tick: string): string | null {
  const t = Number(tick);
  if (!(t > 0) || !(from > 0)) return null;
  const n = side === "BUY" ? Math.floor((from * (1 - pct)) / t + 1e-9) : Math.ceil((from * (1 + pct)) / t - 1e-9);
  return (Math.max(1, n) * t).toFixed(decimals(tick));
}

/** Stop an order of `side` carries: the calculator's, for its symbol and side only. */
export function stopOfOrder(calc: CalcTicket | null, symbol: string, side: StopSide): string | undefined {
  return calc && calc.symbol === symbol && calc.side === side ? calc.stop : undefined;
}

export interface StopPreview {
  price: string;
  /** Set by the calculator, already there for the open position, or the default distance. */
  from: "calc" | "position" | "auto";
}

/** Stop after a market order of `side` now; null when the order only reduces the position or no price is known. */
export function previewStop(
  side: StopSide,
  p: {
    symbol: string;
    calc: CalcTicket | null;
    position: { qty: number; stop: number | null } | null;
    bid: number | null;
    ask: number | null;
    pct: number;
    tick: string;
  },
): StopPreview | null {
  const own = p.position ? (p.position.qty > 0 ? "BUY" : "SELL") : null;
  if (own !== null && own !== side) return null;
  const calc = stopOfOrder(p.calc, p.symbol, side);
  if (calc !== undefined) return { price: calc, from: "calc" };
  if (own !== null && p.position?.stop != null) return { price: toTick(p.position.stop, p.tick), from: "position" };
  // Measured from the quote the position would be closed at.
  const quote = side === "BUY" ? p.bid : p.ask;
  const price = quote === null ? null : defaultStop(side, quote, p.pct, p.tick);
  return price === null ? null : { price, from: "auto" };
}
