/**
 * Multi-pair backend registry. Each pair is served by its own bot instance on
 * its own port (see docker-compose `bot` / `bot-btc`). The dashboard switches
 * the active WS/API target by selecting a pair.
 *
 * Configured at BUILD time via NEXT_PUBLIC_PAIRS (JSON array). Falls back to the
 * local two-instance setup. The browser runs on the host, so URLs use the
 * host-mapped ports.
 */
export interface Pair {
  /** Canonical BASE/QUOTE, e.g. "ETH/USDT". */
  symbol: string;
  /** REST base, e.g. "http://localhost:8080". */
  api: string;
  /** WebSocket endpoint, e.g. "ws://localhost:8080/ws". */
  ws: string;
}

const DEFAULT_PAIRS: Pair[] = [
  { symbol: "ETH/USDT", api: "http://localhost:8080", ws: "ws://localhost:8080/ws" },
  { symbol: "BTC/USDT", api: "http://localhost:8081", ws: "ws://localhost:8081/ws" },
];

function parsePairs(): Pair[] {
  const raw = process.env.NEXT_PUBLIC_PAIRS;
  if (!raw) return DEFAULT_PAIRS;
  try {
    const parsed = JSON.parse(raw) as Pair[];
    if (Array.isArray(parsed) && parsed.length > 0 && parsed.every((p) => p.symbol && p.api && p.ws)) {
      return parsed;
    }
  } catch {
    // fall through to default
  }
  return DEFAULT_PAIRS;
}

export const PAIRS: Pair[] = parsePairs();
