/**
 * TERM-03: what the order ticket and the order lists of the terminal show for
 * fill-or-kill and stop-limit orders. Pure, tested by `tmTicket.test.mjs`.
 */

export type TicketType = "limit" | "fok" | "stop_limit";

export const TICKET_TYPES: [TicketType, string, string][] = [
  ["limit", "Limit", "Rests in the book at its price"],
  ["fok", "FOK", "Fill or kill: fills completely on arrival within its price, else it is cancelled without a fill"],
  ["stop_limit", "Stop-limit", "Waits until the trigger trades, then it is a limit order at its price"],
];

interface OrderLike {
  kind: string;
  price: number | null;
  trigger: number | null;
  /** Missing from a terminal server older than the page. */
  triggered?: boolean;
  protective?: boolean;
  tif?: string;
}

/** `true` while the order waits for its trigger and is not in the book. */
export function isWaiting(o: OrderLike): boolean {
  return o.kind === "stop_market" || (o.kind === "stop_limit" && !o.triggered);
}

/** The price at which something happens to the order next: its trigger, then its limit. */
export function levelOf(o: OrderLike): number | null {
  return isWaiting(o) ? o.trigger : o.price;
}

/** Kind and prices of an open order in one line. */
export function orderText(o: OrderLike): string {
  const fok = o.tif === "fok" ? " FOK" : "";
  switch (o.kind) {
    case "stop_market":
      return `${o.protective ? "SL" : "stop"} ${o.trigger}`;
    case "stop_limit":
      return o.triggered ? `@ ${o.price}${fok} (stop ${o.trigger} hit)` : `stop ${o.trigger} → @ ${o.price}${fok}`;
    case "limit":
      return `@ ${o.price}${fok}`;
    default:
      return "market";
  }
}

/** The order a ticket stands for, or what is missing. The server checks the rest. */
export function ticketOrder(
  type: TicketType,
  price: string,
  trigger: string,
): { kind: "limit" | "stop_limit"; tif: "gtc" | "fok"; price: number; trigger?: number } | string {
  const p = Number(price);
  if (!(p > 0) || !Number.isFinite(p)) return "Enter a limit price";
  if (type !== "stop_limit") return { kind: "limit", tif: type === "fok" ? "fok" : "gtc", price: p };
  const t = Number(trigger);
  if (!(t > 0) || !Number.isFinite(t)) return "Enter a trigger price";
  return { kind: "stop_limit", tif: "gtc", price: p, trigger: t };
}
