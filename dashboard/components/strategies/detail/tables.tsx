/** Open orders, and the stored history of fills, orders and events, page by page. Times in UTC. */
"use client";

import { useState } from "react";
import { instancePath, useStRead } from "@/lib/stApi";
import { instrumentShort, money, price, quantity, utcShort } from "@/lib/stFormat";
import { cn } from "@/lib/utils";
import type { StEvent, StFill, StOrder, StPage } from "@/types";
import { plain } from "./model";
import { Choice, Note, Panel } from "./parts";

interface Column<T> {
  label: string;
  right?: boolean;
  /** Long text that may wrap. */
  wide?: boolean;
  cell: (row: T) => React.ReactNode;
}

function Table<T>({ columns, rows, rowId }: { columns: Column<T>[]; rows: T[]; rowId: (row: T) => string | number }) {
  return (
    <table className="w-full border-collapse font-data text-sm">
      <thead className="sticky top-0 z-10 bg-bg-secondary text-left font-ui text-xs text-text-secondary">
        <tr>
          {columns.map((c) => (
            <th key={c.label} scope="col" className={cn("px-2 py-1 font-normal", c.right && "text-right")}>
              {c.label}
            </th>
          ))}
        </tr>
      </thead>
      <tbody>
        {rows.map((r) => (
          <tr key={rowId(r)} className="border-t border-bg-border align-top hover:bg-bg-tertiary/40">
            {columns.map((c) => (
              <td key={c.label} className={cn("px-2 py-1", c.right && "text-right", c.wide ? "min-w-[200px] [overflow-wrap:anywhere]" : "whitespace-nowrap")}>
                {c.cell(r)}
              </td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function Side({ side }: { side: string }) {
  return <span className={side === "BUY" ? "text-buy" : "text-sell"}>{side.toLowerCase()}</span>;
}

/** With its venue: one pair on three venues must not look like one instrument. */
function Instrument({ id }: { id: string }) {
  const name = instrumentShort(id);
  return (
    <>
      {name}
      {name !== id && <span className="text-xs text-text-secondary"> {id.split(":")[0]}</span>}
    </>
  );
}

function orderPrice(o: StOrder): string {
  if (o.trigger !== null) return `stop ${price(o.trigger)}`;
  return o.price === null ? "market" : price(o.price);
}

const words = (code: string) => code.replace(/_/g, " ");

const STATUS_TONE: Record<string, string> = { filled: "text-buy", rejected: "text-sell", cancelled: "text-text-secondary" };

const ORDERS: Column<StOrder>[] = [
  { label: "Created", cell: (o) => utcShort(o.created_at) },
  { label: "Instrument", cell: (o) => <Instrument id={o.instrument} /> },
  { label: "Side", cell: (o) => <Side side={o.side} /> },
  {
    label: "Type",
    cell: (o) => (
      <>
        {words(o.kind)}
        <span className="text-xs text-text-secondary">
          {" "}
          {words(o.tif)}
          {o.reduce_only && ", reduce only"}
        </span>
      </>
    ),
  },
  { label: "Price", right: true, cell: orderPrice },
  { label: "Quantity", right: true, cell: (o) => quantity(o.qty) },
  { label: "Filled", right: true, cell: (o) => (o.filled === 0 ? <span className="text-text-secondary">0</span> : `${quantity(o.filled)}${o.avg_price === null ? "" : ` @ ${price(o.avg_price)}`}`) },
  {
    label: "Status",
    wide: true,
    cell: (o) => (
      <>
        <span className={STATUS_TONE[o.status] ?? "text-info"}>{words(o.status)}</span>
        {o.reason && <span className="text-text-secondary">, {o.reason}</span>}
      </>
    ),
  },
];

const FILLS: Column<StFill>[] = [
  { label: "Time", cell: (f) => utcShort(f.ts) },
  { label: "Instrument", cell: (f) => <Instrument id={f.instrument} /> },
  { label: "Side", cell: (f) => <Side side={f.side} /> },
  { label: "Price", right: true, cell: (f) => price(f.price) },
  { label: "Quantity", right: true, cell: (f) => quantity(f.qty) },
  { label: "Value", right: true, cell: (f) => money(f.price * f.qty) },
  { label: "Role", cell: (f) => f.role },
  { label: "Fee", right: true, cell: (f) => money(f.fee, 4) },
];

const EVENTS: Column<StEvent>[] = [
  { label: "Time", cell: (e) => utcShort(e.ts) },
  { label: "Start no.", right: true, cell: (e) => e.generation ?? "–" },
  { label: "Event", cell: (e) => words(e.kind) },
  { label: "Detail", wide: true, cell: (e) => <span className="text-text-secondary">{plain(e.detail)}</span> },
];

const BUTTON =
  "rounded-sm border border-bg-border px-2 py-0.5 font-ui text-sm text-text-primary transition-colors hover:bg-bg-tertiary disabled:opacity-40 disabled:hover:bg-transparent";

// ---------------------------------------------------------------- open orders

interface OpenOrdersProps {
  orders: StOrder[];
  /** What the host itself counts. */
  expected: number;
  /** How many of the newest orders were looked through. */
  searched: number;
  /** null: there is nothing further back to look at. */
  onMore: (() => void) | null;
  loading: boolean;
  error: string | null;
  className?: string;
}

/** The API has no list of open orders: they are picked from the newest stored ones. */
export function OpenOrders({ orders, expected, searched, onMore, loading, error, className }: OpenOrdersProps) {
  const missing = orders.length < expected;
  return (
    <Panel
      title="Open orders"
      className={className}
      bodyClass="max-h-[360px] !p-0"
      footer={
        <span className="flex flex-wrap items-center gap-x-4 gap-y-1">
          <span>
            {orders.length} shown, the host counts {expected}. Read every 5 seconds, so a fast strategy is a little ahead of this list.
          </span>
          {missing && onMore && !loading && (
            <button type="button" onClick={onMore} className={BUTTON}>
              Look back further than {searched} orders
            </button>
          )}
          {error && orders.length > 0 && <span className="text-warn">Not refreshed: {error}</span>}
        </span>
      }
    >
      {orders.length > 0 ? (
        <Table columns={ORDERS} rows={orders} rowId={(o) => o.client_id} />
      ) : (
        <Note tone={error ? "warn" : "neutral"}>{error ?? (loading ? "Loading the orders" : missing ? `None among the newest ${searched} orders.` : "No order rests now.")}</Note>
      )}
    </Panel>
  );
}

// ---------------------------------------------------------------- history

const PAGE = 50;
const REFRESH_MS = 10_000;

interface PagesProps<T> {
  id: string;
  kind: string;
  columns: Column<T>[];
  rowId: (row: T) => string | number;
  empty: string;
}

function Pages<T>({ id, kind, columns, rowId, empty }: PagesProps<T>) {
  /** Cursors of the pages behind the first one, as far as the owner went. */
  const [cursors, setCursors] = useState<string[]>([]);
  const first = cursors.length === 0;
  const path = `${instancePath(id)}/${kind}?limit=${PAGE}${first ? "" : `&cursor=${encodeURIComponent(cursors[cursors.length - 1])}`}`;
  // Older pages do not change.
  const { data, error, loading } = useStRead<StPage<T>>(path, first ? REFRESH_MS : 0);
  const next = data?.next ?? null;
  // A fixed height keeps the buttons in place while the owner turns pages.
  const short = first && data !== null && data.items.length < 15;
  return (
    <>
      <div className={cn("overflow-auto", !short && "h-[420px]")}>
        {data && data.items.length > 0 ? (
          <Table columns={columns} rows={data.items} rowId={rowId} />
        ) : (
          <Note tone={error ? "warn" : "neutral"}>{error ?? (loading ? "Loading" : empty)}</Note>
        )}
      </div>
      <div className="flex flex-wrap items-center gap-2 border-t border-bg-border px-2.5 py-1.5">
        <button type="button" className={BUTTON} disabled={first} onClick={() => setCursors([])}>
          Newest
        </button>
        <button type="button" className={BUTTON} disabled={first} onClick={() => setCursors((c) => c.slice(0, -1))}>
          Newer
        </button>
        <button type="button" className={BUTTON} disabled={next === null} onClick={() => next !== null && setCursors((c) => [...c, next])}>
          Older
        </button>
        <span className="font-data text-xs text-text-secondary">
          Page {cursors.length + 1}
          {data && next === null && ", the last one"}
          {first && ", refreshed every 10 seconds"}
        </span>
        {error && data && <span className="font-ui text-xs text-warn">Not refreshed: {error}</span>}
      </div>
    </>
  );
}

const KINDS = [
  { v: "fills", text: "Fills" },
  { v: "orders", text: "Orders" },
  { v: "events", text: "Events" },
] as const;
type Kind = (typeof KINDS)[number]["v"];

export function History({ id, className }: { id: string; className?: string }) {
  const [kind, setKind] = useState<Kind>("fills");
  return (
    <Panel title="History" className={className} bodyClass="!p-0" aside={<Choice label="Kind of history" value={kind} options={KINDS} onChange={setKind} />}>
      {kind === "fills" && <Pages<StFill> id={id} kind="fills" columns={FILLS} rowId={(f) => f.id} empty="No fills yet." />}
      {kind === "orders" && <Pages<StOrder> id={id} kind="orders" columns={ORDERS} rowId={(o) => o.client_id} empty="No orders yet." />}
      {kind === "events" && <Pages<StEvent> id={id} kind="events" columns={EVENTS} rowId={(e) => e.id} empty="No events yet." />}
    </Panel>
  );
}
