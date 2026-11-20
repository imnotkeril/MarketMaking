/**
 * Binance USDT-M Futures public API helpers (perps context the spot bot feed
 * doesn't carry: funding, basis, open interest, liquidations). Called directly
 * from the browser — these endpoints are public and CORS-enabled. The futures
 * symbol matches the spot symbol (e.g. BTCUSDT).
 */
const FAPI = "https://fapi.binance.com";
export const FSTREAM = "wss://fstream.binance.com/ws";

export interface PremiumIndex {
  markPrice: number;
  indexPrice: number;
  lastFundingRate: number;
  nextFundingTime: number;
  time: number;
}

export async function fetchPremiumIndex(symbol: string): Promise<PremiumIndex> {
  const resp = await fetch(`${FAPI}/fapi/v1/premiumIndex?symbol=${symbol}`);
  if (!resp.ok) throw new Error(`premiumIndex ${resp.status}`);
  const j = await resp.json();
  return {
    markPrice: parseFloat(j.markPrice),
    indexPrice: parseFloat(j.indexPrice),
    lastFundingRate: parseFloat(j.lastFundingRate),
    nextFundingTime: j.nextFundingTime,
    time: j.time,
  };
}

export async function fetchFuturesLast(symbol: string): Promise<number> {
  const resp = await fetch(`${FAPI}/fapi/v1/ticker/price?symbol=${symbol}`);
  if (!resp.ok) throw new Error(`ticker ${resp.status}`);
  const j = await resp.json();
  return parseFloat(j.price);
}

export interface OiPoint {
  time: number; // seconds
  oiValue: number; // USD notional
}

export async function fetchOpenInterestHist(symbol: string, period = "5m", limit = 200): Promise<OiPoint[]> {
  const resp = await fetch(`${FAPI}/futures/data/openInterestHist?symbol=${symbol}&period=${period}&limit=${limit}`);
  if (!resp.ok) throw new Error(`openInterestHist ${resp.status}`);
  const raw = (await resp.json()) as { sumOpenInterestValue: string; timestamp: number }[];
  return raw.map((r) => ({ time: Math.floor(r.timestamp / 1000), oiValue: parseFloat(r.sumOpenInterestValue) }));
}

export interface LsPoint {
  time: number; // seconds
  longShortRatio: number;
  longAccount: number;
  shortAccount: number;
}

export async function fetchLongShortRatio(symbol: string, period = "5m", limit = 200): Promise<LsPoint[]> {
  const resp = await fetch(`${FAPI}/futures/data/globalLongShortAccountRatio?symbol=${symbol}&period=${period}&limit=${limit}`);
  if (!resp.ok) throw new Error(`longShortRatio ${resp.status}`);
  const raw = (await resp.json()) as { longShortRatio: string; longAccount: string; shortAccount: string; timestamp: number }[];
  return raw.map((r) => ({
    time: Math.floor(r.timestamp / 1000),
    longShortRatio: parseFloat(r.longShortRatio),
    longAccount: parseFloat(r.longAccount),
    shortAccount: parseFloat(r.shortAccount),
  }));
}

/** A liquidation (forceOrder) event. `side` is the side of the liquidation order
 * (SELL = a long got liquidated, BUY = a short got liquidated). */
export interface Liquidation {
  time: number; // seconds
  side: "BUY" | "SELL";
  price: number;
  qty: number;
  notional: number;
}

export function parseForceOrder(msg: { o?: { S: string; p: string; q: string; ap?: string; T: number } }): Liquidation | null {
  const o = msg.o;
  if (!o) return null;
  const price = parseFloat(o.ap || o.p);
  const qty = parseFloat(o.q);
  if (!Number.isFinite(price) || !Number.isFinite(qty)) return null;
  return { time: Math.floor(o.T / 1000), side: o.S as "BUY" | "SELL", price, qty, notional: price * qty };
}
