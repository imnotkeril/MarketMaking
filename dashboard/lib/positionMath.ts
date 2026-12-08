/**
 * Position sizing (F2-13): deposit, risk %, entry, stop, optional take-profit
 * -> size on the lot grid, loss at the stop and gain at the target after taker
 * fees on both legs (entry and exit as market orders: the conservative case),
 * reward / risk, leverage needed. Direction follows the stop: below entry = long.
 * Pure, no imports: tested by `node dashboard/lib/positionMath.test.mjs`.
 */

export interface CalcInput {
  deposit: number;
  /** Percent of the deposit lost at the stop, fees included. */
  riskPct: number;
  entry: number;
  sl: number;
  tp?: number | null;
  /** Taker fee as a fraction (0.0005 = 5 bps). */
  takerFee: number;
  /** Lot step in contracts (decimal string). */
  lot: string;
  /** Coins per contract. */
  contractSize: number;
  maxLeverage: number;
}

export interface CalcResult {
  side: "BUY" | "SELL";
  /** Contracts on the lot grid (decimal string) and as a number. */
  qty: string;
  contracts: number;
  coin: number;
  /** USDT notional at entry. */
  notional: number;
  /** Budget: deposit x risk %. */
  risk: number;
  /** Loss at the stop incl. both taker fees (positive). */
  lossAtSl: number;
  /** Gain at the target net of both taker fees; null without a target. */
  gainAtTp: number | null;
  rr: number | null;
  leverage: number;
  leverageOk: boolean;
}

export type CalcError = "inputs" | "stop" | "target" | "size";

const decimals = (step: string) => (step.includes(".") ? step.split(".")[1].replace(/0+$/, "").length : 0);

/** `v` rounded down to the `step` grid, as a decimal string. */
export function floorTo(v: number, step: string): string {
  const s = Number(step);
  if (!(s > 0) || !Number.isFinite(v) || v <= 0) return "0";
  return (Math.floor(v / s + 1e-9) * s).toFixed(decimals(step));
}

/** Sizes a trade; an error code when the inputs do not make a trade. */
export function sizePosition(i: CalcInput): CalcResult | CalcError {
  const pos = [i.deposit, i.riskPct, i.entry, i.sl, i.contractSize].every((v) => Number.isFinite(v) && v > 0);
  if (!pos || !(i.takerFee >= 0) || !(Number(i.lot) > 0)) return "inputs";
  if (i.sl === i.entry) return "stop";
  const long = i.sl < i.entry;
  const tp = i.tp ?? null;
  if (tp !== null && (!(tp > 0) || (long ? tp <= i.entry : tp >= i.entry))) return "target";
  const risk = (i.deposit * i.riskPct) / 100;
  const lossPerCoin = Math.abs(i.entry - i.sl) + i.takerFee * (i.entry + i.sl);
  const qty = floorTo(risk / lossPerCoin / i.contractSize, i.lot);
  const contracts = Number(qty);
  if (!(contracts > 0)) return "size";
  const coin = contracts * i.contractSize;
  const lossAtSl = coin * lossPerCoin;
  const gainAtTp = tp === null ? null : coin * (Math.abs(tp - i.entry) - i.takerFee * (i.entry + tp));
  const notional = coin * i.entry;
  const leverage = notional / i.deposit;
  return {
    side: long ? "BUY" : "SELL",
    qty,
    contracts,
    coin,
    notional,
    risk,
    lossAtSl,
    gainAtTp,
    rr: gainAtTp === null ? null : gainAtTp / lossAtSl,
    leverage,
    leverageOk: leverage <= i.maxLeverage,
  };
}
