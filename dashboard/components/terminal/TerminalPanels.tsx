/**
 * Terminal panels (F2-04): control strip (symbol, PIN unlock, size presets,
 * ladder step, last message), account + position, tape, orders / executions /
 * fills. PAPER ONLY: every button goes to the `terminal` paper engine.
 */
"use client";

import { useEffect, useState } from "react";
import { ConfirmModal } from "@/components/ui/ConfirmModal";
import {
  cancelAll,
  cancelOrder,
  closePosition,
  decimalsOf,
  lockTrading,
  moveStop,
  placeOrder,
  presetQty,
  reversePosition,
  unlock,
  useTmStore,
} from "@/lib/tmApi";
import { previewStop, type StopPreview } from "@/lib/tmStop";
import { orderText, ticketOrder, TICKET_TYPES, type TicketType } from "@/lib/tmTicket";
import { cn, pnlColor } from "@/lib/utils";
import { DEFAULT_HOTKEYS, HOTKEY_ACTIONS, sanitizeHotkeys, bindableKey, type HotkeyAction } from "@/lib/workspace";

/** Ladder steps the server aggregates the deep book at (F2-06). */
const STEPS = [1, 5, 10, 50];

function hhmmss(ms: number): string {
  return new Date(ms).toISOString().slice(11, 19);
}

function money(v: number | null | undefined, d = 2): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "–";
  return v.toLocaleString("en-US", { minimumFractionDigits: d, maximumFractionDigits: d });
}

export function stepUp(dir: 1 | -1): void {
  const { stepMult, setStepMult } = useTmStore.getState();
  const i = STEPS.indexOf(stepMult);
  const next = STEPS[Math.min(STEPS.length - 1, Math.max(0, (i < 0 ? 0 : i) + dir))];
  setStepMult(next);
}

const STOP_FROM: Record<StopPreview["from"], string> = { calc: "calculator", position: "stop of the open position", auto: "default distance" };

/** The protecting stop the server will set after an order at the market (TERM-01). */
function NextStop() {
  const symbol = useTmStore((s) => s.symbol);
  const inst = useTmStore((s) => s.instruments.find((i) => i.symbol === s.symbol));
  const calc = useTmStore((s) => s.sizeOverride);
  const position = useTmStore((s) => s.account?.positions.find((p) => p.symbol === s.symbol) ?? null);
  const bid = useTmStore((s) => s.book?.bids[0]?.[0] ?? null);
  const ask = useTmStore((s) => s.book?.asks[0]?.[0] ?? null);
  const pct = inst?.default_stop_pct;
  if (!inst || pct == null) return null;
  const at = (side: "BUY" | "SELL") => previewStop(side, { symbol, calc, position, bid, ask, pct, tick: inst.tick });
  const show = (label: string, p: StopPreview | null, tone: string) =>
    p && (
      <span className={tone} title={`${label}: ${STOP_FROM[p.from]}`}>
        {label} {p.price}
        {p.from === "calc" ? " calc" : ""}
      </span>
    );
  return (
    <span
      className="flex items-center gap-1.5 font-data"
      title={`Every position has a stop. Without a stop from the calculator the server sets one ${(pct * 100).toFixed(2)} % away.`}
    >
      <span className="font-ui text-text-muted">Stop {(pct * 100).toFixed(2)}%</span>
      {show("buy", at("BUY"), "text-buy")}
      {show("sell", at("SELL"), "text-sell")}
    </span>
  );
}

/** Top strip: symbol, unlock, presets, next stop, step, message. */
export function ControlStrip() {
  const instruments = useTmStore((s) => s.instruments);
  const symbol = useTmStore((s) => s.symbol);
  const setSymbol = useTmStore((s) => s.setSymbol);
  const trade = useTmStore((s) => s.trade);
  const presets = useTmStore((s) => s.presets);
  const preset = useTmStore((s) => s.preset);
  const setPreset = useTmStore((s) => s.setPreset);
  const setPresets = useTmStore((s) => s.setPresets);
  const override = useTmStore((s) => (s.sizeOverride?.symbol === s.symbol ? s.sizeOverride : null));
  const stepMult = useTmStore((s) => s.stepMult);
  const message = useTmStore((s) => s.message);
  const connected = useTmStore((s) => s.connected);
  const book = useTmStore((s) => s.book);
  const [draft, setDraft] = useState(symbol);
  // follow symbol changes made elsewhere (linked widget, loaded layout), else a blur re-picks the stale draft
  useEffect(() => setDraft(symbol), [symbol]);
  const [unlockOpen, setUnlockOpen] = useState(false);
  const [editing, setEditing] = useState(false);
  const inst = instruments.find((i) => i.symbol === symbol);
  const ref = book?.asks[0]?.[0] ?? book?.bids[0]?.[0] ?? 0;

  const pick = (v: string) => {
    const s = v.trim().toUpperCase();
    if (instruments.some((i) => i.symbol === s)) setSymbol(s);
  };

  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-1 px-3 py-1.5 border-b border-bg-border bg-bg-secondary font-ui text-sm">
      <span className={cn("h-2 w-2 rounded-full", connected ? "bg-buy" : "bg-sell")} title={connected ? "feed connected" : "feed disconnected"} />
      <label className="flex items-center gap-1">
        <span className="text-text-muted">Symbol</span>
        <input
          list="tm-symbols"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onBlur={() => pick(draft)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              pick(draft);
              (e.target as HTMLInputElement).blur();
            }
          }}
          className="w-28 bg-bg-primary border border-bg-border rounded px-1.5 py-0.5 font-data text-text-primary uppercase"
          aria-label="Symbol"
        />
        <datalist id="tm-symbols">
          {instruments.map((i) => (
            <option key={i.symbol} value={i.symbol} />
          ))}
        </datalist>
      </label>
      {inst && (
        <span className="text-text-muted font-data">
          tick {inst.tick} · lot {inst.lot} · max {inst.max_leverage}x
        </span>
      )}
      <span className="flex items-center gap-1">
        <span className="text-text-muted">Size USDT</span>
        {presets.map((p, i) =>
          editing ? (
            <input
              key={i}
              type="number"
              defaultValue={p}
              min={1}
              onBlur={(e) => {
                const v = Number(e.target.value);
                if (v > 0) setPresets(presets.map((x, j) => (j === i ? v : x)));
              }}
              className="w-16 bg-bg-primary border border-bg-border rounded px-1 py-0.5 font-data"
              aria-label={`Preset ${i + 1}`}
            />
          ) : (
            <button
              key={i}
              type="button"
              onClick={() => setPreset(i)}
              className={cn(
                "px-1.5 py-0.5 rounded border font-data",
                i === preset && !override ? "border-info text-info bg-info/10" : "border-bg-border text-text-secondary hover:text-text-primary",
              )}
              title={`Key ${i + 1}`}
            >
              <span className="text-text-muted">{i + 1}</span> {p >= 1000 ? `${p / 1000}k` : p}
            </button>
          ),
        )}
        <button type="button" onClick={() => setEditing(!editing)} className="px-1 text-text-muted hover:text-text-primary" title="Edit presets">
          {editing ? "done" : "edit"}
        </button>
        <span className="text-text-muted font-data">= {presetQty(ref) ?? "–"} {inst?.base ?? ""}</span>
        {override && (
          <button
            type="button"
            title="Size and stop from the position calculator; click or press 1-5 to go back to presets"
            onClick={() => useTmStore.setState({ sizeOverride: null })}
            className="rounded border border-info px-1 font-data text-info"
          >
            calc ✕
          </button>
        )}
      </span>
      <NextStop />
      <span className="flex items-center gap-1">
        <span className="text-text-muted">Step</span>
        <button type="button" onClick={() => stepUp(-1)} className="px-1.5 border border-bg-border rounded" aria-label="Smaller step">
          −
        </button>
        <span className="font-data w-8 text-center">{stepMult}x</span>
        <button type="button" onClick={() => stepUp(1)} className="px-1.5 border border-bg-border rounded" aria-label="Bigger step">
          +
        </button>
      </span>
      <span className="ml-auto flex items-center gap-2">
        {message && (
          <span className={cn("font-data max-w-[640px] break-words", message.tone === "ok" ? "text-buy" : "text-sell")} role="status">
            {message.text}
          </span>
        )}
        {trade ? (
          <>
            <span className="text-buy">Paper trading unlocked · until {new Date(trade.expiresAt).toLocaleTimeString()}</span>
            <button type="button" onClick={lockTrading} className="px-2 py-0.5 rounded border border-bg-border text-text-secondary hover:text-text-primary">
              Lock
            </button>
          </>
        ) : (
          <button type="button" onClick={() => setUnlockOpen(true)} className="px-2 py-0.5 rounded border border-warn text-warn hover:bg-warn/10">
            Unlock paper trading (PIN)
          </button>
        )}
      </span>
      <ConfirmModal
        open={unlockOpen}
        title="Unlock paper trading"
        description="Enables order entry in this tab for 4 hours. Paper only: orders go to the simulated engine, never to an exchange."
        confirmLabel="Unlock"
        onConfirm={unlock}
        onClose={() => setUnlockOpen(false)}
      />
    </div>
  );
}

/** Account, daily window, position and position actions. */
export function AccountPanel() {
  const account = useTmStore((s) => s.account);
  const symbol = useTmStore((s) => s.symbol);
  const market = useTmStore((s) => s.market);
  const instruments = useTmStore((s) => s.instruments);
  const inst = instruments.find((i) => i.symbol === symbol);
  const d = inst ? decimalsOf(inst.tick) : 2;
  if (!account) return <div className="p-3 text-text-muted text-xs">Connecting to the terminal…</div>;
  const pos = account.positions.find((p) => p.symbol === symbol) ?? null;
  const used = account.daily_loss_limit > 0 ? Math.max(0, -account.daily_pnl) / account.daily_loss_limit : 0;
  const others = account.positions.filter((p) => p.symbol !== symbol);

  return (
    <div className="flex shrink-0 flex-col gap-2 p-2 text-sm font-ui">
      {(account.lock || account.killed) && (
        <div className="rounded border border-sell bg-sell/10 px-2 py-1.5 text-sell" role="alert">
          <div className="font-semibold">Trading locked{account.lock ? ` until ${new Date(account.lock.until).toISOString().slice(0, 16).replace("T", " ")} UTC` : " (kill switch)"}</div>
          {account.lock && <div className="text-text-secondary">{account.lock.reason}. Only orders that reduce the position are accepted.</div>}
        </div>
      )}
      <div className="grid grid-cols-[repeat(auto-fit,minmax(110px,1fr))] gap-2">
        <Stat label="Equity" value={money(account.equity)} />
        <Stat label="Balance" value={money(account.balance)} />
        <Stat label="Unrealized" value={money(account.unrealized)} tone={pnlColor(account.unrealized)} />
      </div>
      <div>
        <div className="flex justify-between">
          <span className="text-text-muted">Day {account.day} P&L (fees incl.)</span>
          <span className={cn("font-data", pnlColor(account.daily_pnl))}>
            {account.daily_pnl >= 0 ? "+" : ""}
            {money(account.daily_pnl)} / −{money(account.daily_loss_limit, 0)}
          </span>
        </div>
        <div className="h-1.5 mt-1 rounded bg-bg-tertiary overflow-hidden" title={`${(used * 100).toFixed(0)}% of the daily loss limit used`}>
          <div className={cn("h-full", used >= 0.8 ? "bg-sell" : used >= 0.5 ? "bg-warn" : "bg-buy")} style={{ width: `${Math.min(100, used * 100)}%` }} />
        </div>
      </div>
      <div className="rounded border border-bg-border p-2">
        <div className="flex items-center justify-between mb-1">
          <span className="text-text-muted">Position {symbol}</span>
          {market?.mark != null && <span className="text-text-muted font-data">mark {market.mark.toFixed(d)}</span>}
        </div>
        {pos ? (
          <div className="grid grid-cols-[repeat(auto-fit,minmax(120px,1fr))] gap-x-2 gap-y-0.5 font-data">
            <span className={pos.qty > 0 ? "text-buy" : "text-sell"}>{pos.qty > 0 ? "LONG" : "SHORT"} {Math.abs(pos.qty)}</span>
            <span>@ {pos.avg_entry.toFixed(d)}</span>
            <span className={pnlColor(pos.unrealized)}>{pos.unrealized >= 0 ? "+" : ""}{money(pos.unrealized)}</span>
            <span className="text-text-muted">notional {money(pos.notional, 0)}</span>
            <span className="text-text-muted">fees {money(pos.fees)}</span>
            <span className="text-text-muted">funding {money(pos.funding)}</span>
          </div>
        ) : (
          <div className="text-text-muted">Flat</div>
        )}
        {pos && <PositionStop key={symbol} stop={pos.stop} note={pos.stop_note} long={pos.qty > 0} tick={inst?.tick} d={d} />}
        <div className="mt-2 flex flex-wrap gap-1.5">
          <Action label="Close (D)" onClick={() => void closePosition()} disabled={!pos} />
          <Action label="Reverse (R)" onClick={() => void reversePosition()} disabled={!pos} />
          <Action label="Cancel all (Space)" title="The protecting stop of an open position stays" onClick={() => void cancelAll(symbol)} />
        </div>
      </div>
      <Ticket key={`ticket-${symbol}`} tick={inst?.tick} />
      {others.length > 0 && (
        <div className="text-text-muted">
          Other positions:{" "}
          {others.map((p) => (
            <span key={p.symbol} className="font-data mr-2">
              {p.symbol} {p.qty} <span className={pnlColor(p.unrealized)}>{money(p.unrealized)}</span>
            </span>
          ))}
        </div>
      )}
      <div className="text-text-muted font-data">
        {market?.funding_rate != null && <>funding {(market.funding_rate * 100).toFixed(4)}% · </>}
        {market?.oi != null && <>OI {money(market.oi, 0)} {inst?.base} · </>}
        fee tier {account.fee_tier}
      </div>
    </div>
  );
}

const FIELD = "w-full min-w-0 rounded border border-bg-border bg-bg-primary px-1.5 py-0.5 text-right font-data text-text-primary";

/** Orders with typed prices (TERM-03): limit, fill-or-kill, stop-limit. Size and stop as for a click in the ladder. */
function Ticket({ tick }: { tick?: string }) {
  const [type, setType] = useState<TicketType>("limit");
  const [price, setPrice] = useState("");
  const [trigger, setTrigger] = useState("");
  const [reduceOnly, setReduceOnly] = useState(false);
  const order = ticketOrder(type, price, trigger);
  const missing = typeof order === "string" ? order : null;
  const send = (side: "BUY" | "SELL") => {
    if (typeof order !== "string") void placeOrder({ side, reduceOnly, ...order });
  };
  return (
    <div className="flex flex-col gap-1.5 rounded border border-bg-border p-2">
      <div className="flex flex-wrap items-center gap-1" role="group" aria-label="Order type">
        {TICKET_TYPES.map(([t, label, hint]) => (
          <button
            key={t}
            type="button"
            title={hint}
            aria-pressed={t === type}
            onClick={() => setType(t)}
            className={cn("rounded px-2 py-0.5", t === type ? "bg-bg-tertiary text-text-primary" : "text-text-muted hover:text-text-primary")}
          >
            {label}
          </button>
        ))}
        <label className="ml-auto flex items-center gap-1 text-text-muted" title="Only reduces the position">
          <input type="checkbox" checked={reduceOnly} onChange={(e) => setReduceOnly(e.target.checked)} />
          reduce only
        </label>
      </div>
      <div className="grid grid-cols-[repeat(auto-fit,minmax(110px,1fr))] gap-1.5">
        {type === "stop_limit" && (
          <label className="flex items-center gap-1.5 text-text-muted">
            Trigger
            <input type="number" min={0} step={tick ?? "any"} value={trigger} onChange={(e) => setTrigger(e.target.value)} className={FIELD} />
          </label>
        )}
        <label className="flex items-center gap-1.5 text-text-muted">
          Limit
          <input type="number" min={0} step={tick ?? "any"} value={price} onChange={(e) => setPrice(e.target.value)} className={FIELD} />
        </label>
      </div>
      <div className="flex gap-1.5">
        {(["BUY", "SELL"] as const).map((side) => (
          <button
            key={side}
            type="button"
            disabled={missing !== null}
            title={missing ?? undefined}
            onClick={() => send(side)}
            className={cn(
              "flex-1 rounded border px-3 py-1 disabled:cursor-not-allowed disabled:opacity-40",
              side === "BUY" ? "border-buy text-buy hover:bg-buy/10" : "border-sell text-sell hover:bg-sell/10",
            )}
          >
            {side === "BUY" ? "Buy" : "Sell"}
          </button>
        ))}
      </div>
    </div>
  );
}

function Stat({ label, value, tone }: { label: string; value: string; tone?: string }) {
  return (
    <div className="rounded bg-bg-tertiary px-2 py-1">
      <div className="text-text-muted text-xs">{label}</div>
      <div className={cn("truncate font-data text-base", tone ?? "text-text-primary")}>{value}</div>
    </div>
  );
}

/** Protecting stop of the position: its price, an alert about it, and a field to move it. */
function PositionStop({ stop, note, long, tick, d }: { stop: number | null; note: string | null; long: boolean; tick?: string; d: number }) {
  const [draft, setDraft] = useState("");
  const price = Number(draft);
  const send = () => {
    if (price > 0) void moveStop(price).then((ok) => ok && setDraft(""));
  };
  return (
    <div className="mt-1 flex flex-col gap-1">
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <span className="text-text-muted">Stop</span>
        <span className={cn("font-data", stop == null ? "text-sell" : "text-warn")}>{stop == null ? "none yet" : stop.toFixed(d)}</span>
        <input
          type="number"
          step={tick ?? "any"}
          value={draft}
          placeholder={long ? "below price" : "above price"}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && send()}
          className="w-28 rounded border border-bg-border bg-bg-primary px-1.5 py-0.5 text-right font-data text-text-primary"
          aria-label="New stop price"
        />
        <button
          type="button"
          onClick={send}
          disabled={!(price > 0)}
          className="rounded border border-bg-border px-2 py-0.5 text-text-secondary hover:text-text-primary disabled:cursor-not-allowed disabled:opacity-40"
        >
          Move
        </button>
      </div>
      {note && (
        <div className="rounded border border-warn bg-warn/10 px-2 py-1 text-warn" role="alert">
          {note}
        </div>
      )}
    </div>
  );
}

function Action({ label, onClick, disabled, title }: { label: string; onClick: () => void; disabled?: boolean; title?: string }) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      title={title}
      className="min-w-[96px] flex-1 rounded border border-bg-border px-3 py-1 text-text-secondary hover:bg-bg-tertiary hover:text-text-primary disabled:cursor-not-allowed disabled:opacity-40"
    >
      {label}
    </button>
  );
}

/** Time and sales of the selected symbol. */
/** Open orders, execution log, fills (24 h). */
export function OrdersPanel() {
  const account = useTmStore((s) => s.account);
  const execs = useTmStore((s) => s.execs);
  const fills = useTmStore((s) => s.fills);
  const [tab, setTab] = useState<"open" | "log" | "fills">("open");
  const open = account?.open_orders ?? [];
  return (
    <div className="flex h-full min-h-0 flex-1 flex-col text-sm">
      <div className="flex shrink-0 flex-wrap gap-1 border-b border-bg-border px-2 py-1 font-ui">
        {(
          [
            ["open", `Open (${open.length})`],
            ["log", "Executions"],
            ["fills", `Fills 24h (${fills.length})`],
          ] as const
        ).map(([k, label]) => (
          <button key={k} type="button" onClick={() => setTab(k)} className={cn("px-2 py-0.5 rounded", tab === k ? "bg-bg-tertiary text-text-primary" : "text-text-muted")}>
            {label}
          </button>
        ))}
      </div>
      <div className="flex-1 overflow-auto font-data">
        {tab === "open" &&
          (open.length ? (
            <table className="w-full">
              <tbody>
                {open.map((o) => (
                  <tr key={o.client_id} className="border-b border-bg-border">
                    <td className={cn("px-1.5", o.side === "BUY" ? "text-buy" : "text-sell")}>{o.side}</td>
                    <td className="px-1.5">{o.symbol}</td>
                    <td className="px-1.5">
                      {orderText(o)}
                      {o.stop != null && <span className="text-text-muted"> SL {o.stop}</span>}
                    </td>
                    <td className="px-1.5 text-right">
                      {o.filled}/{o.qty}
                    </td>
                    <td className="px-1.5 text-text-muted">{o.reduce_only ? "RO " : ""}{o.status}</td>
                    <td className="px-1.5 text-text-muted" title="displayed size ahead of us">
                      {o.queue_ahead != null ? `q ${o.queue_ahead}` : ""}
                    </td>
                    <td className="px-1.5 text-right">
                      {o.protective ? (
                        <span className="text-text-muted" title="Protects the open position: move it in the position panel, or close the position">
                          held
                        </span>
                      ) : (
                        <button type="button" onClick={() => void cancelOrder(o.client_id)} className="text-text-muted hover:text-sell" aria-label="Cancel order">
                          ✕
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          ) : (
            <div className="p-2 text-text-muted">No open orders</div>
          ))}
        {tab === "log" &&
          (execs.length ? (
            execs.map((e, i) => (
              <div key={`${e.ts}-${e.client_id}-${i}`} className="px-2 py-0.5 border-b border-bg-border">
                <span className="text-text-muted">{hhmmss(e.ts)}</span>{" "}
                <span className={e.side === "BUY" ? "text-buy" : "text-sell"}>{e.side}</span> {e.symbol}{" "}
                <span className={cn(e.kind === "reject" && "text-sell", e.kind === "fill" && "text-info")}>{e.kind}</span>
                {e.kind === "fill" && (
                  <>
                    {" "}
                    {e.qty} @ {e.price} {e.role} fee {e.fee?.toFixed(4)}
                  </>
                )}
                {e.reason && <span className="text-text-muted"> · {e.reason}</span>}
              </div>
            ))
          ) : (
            <div className="p-2 text-text-muted">No executions in this session</div>
          ))}
        {tab === "fills" &&
          (fills.length ? (
            <table className="w-full">
              <tbody>
                {fills.map((f, i) => (
                  <tr key={`${f.ts}-${i}`} className="border-b border-bg-border">
                    <td className="px-1.5 text-text-muted">{hhmmss(f.ts)}</td>
                    <td className={cn("px-1.5", f.side === "BUY" ? "text-buy" : "text-sell")}>{f.side}</td>
                    <td className="px-1.5">{f.symbol}</td>
                    <td className="px-1.5 text-right">{f.qty}</td>
                    <td className="px-1.5 text-right">{f.price}</td>
                    <td className="px-1.5 text-text-muted">{f.role}</td>
                    <td className="px-1.5 text-right text-text-muted">{f.fee.toFixed(4)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          ) : (
            <div className="p-2 text-text-muted">No fills in 24 h</div>
          ))}
      </div>
    </div>
  );
}

const keyLabel = (k: string) => (k === " " ? "Space" : k === "" ? "–" : k.toUpperCase());

/** Hotkey map (F2-12): legend, click a key then press the new one; saved with the symbol settings. */
export function HotkeyHelp() {
  const hotkeys = useTmStore((s) => s.hotkeys);
  const setHotkeys = useTmStore((s) => s.setHotkeys);
  const [wait, setWait] = useState<HotkeyAction | null>(null);
  const capture = (e: React.KeyboardEvent, a: HotkeyAction) => {
    e.preventDefault();
    e.stopPropagation();
    if (e.key === "Escape") return setWait(null);
    const k = e.key.toLowerCase();
    if (!bindableKey(k) || e.ctrlKey || e.metaKey || e.altKey) return;
    // a key moved here is taken off the action that had it
    const next = { ...hotkeys };
    for (const [b] of HOTKEY_ACTIONS) if (next[b] === k) next[b] = "";
    next[a] = k;
    setHotkeys(sanitizeHotkeys(next));
    setWait(null);
  };
  return (
    <div className="h-full overflow-auto px-2 py-1 font-data text-xs leading-5 text-text-muted">
      <div className="flex flex-wrap gap-x-3">
        {HOTKEY_ACTIONS.map(([a, label]) => (
          <span key={a} className="whitespace-nowrap">
            <button
              type="button"
              title="Click, then press the new key (Esc: keep)"
              onClick={() => setWait(a)}
              onKeyDown={(e) => wait === a && capture(e, a)}
              onBlur={() => wait === a && setWait(null)}
              className={cn("min-w-[2.2em] rounded border px-1", wait === a ? "border-accent text-text-primary" : "border-bg-border text-text-primary")}
            >
              {wait === a ? "…" : keyLabel(hotkeys[a])}
            </button>{" "}
            {label}
          </span>
        ))}
      </div>
      <div>
        1-5 size · click: L buy / R sell limit, shift = stop, orders column = cancel ·{" "}
        <button type="button" className="underline hover:text-text-primary" onClick={() => setHotkeys(DEFAULT_HOTKEYS)}>
          CScalp defaults
        </button>
      </div>
    </div>
  );
}
