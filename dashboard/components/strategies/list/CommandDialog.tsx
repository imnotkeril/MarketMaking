/**
 * Confirmation of one command to the strategy host: says what it does, asks for
 * the PIN where the API wants one, and stays open with the reason when the host
 * refuses. The native <dialog> keeps the focus inside and gives it back.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { sendCommand } from "@/lib/stApi";
import { ACTION_LABEL, needsPin } from "@/lib/stFormat";
import { cn } from "@/lib/utils";
import type { StAction, StCommandResult } from "@/types";

export interface Command {
  action: StAction;
  /** null = every instance */
  id: string | null;
}

const EFFECT: Partial<Record<StAction, string>> = {
  kill: "Cancels its orders. Its position is closed or kept, as on_kill of its config says. It opens nothing until you clear the kill with the PIN.",
  kill_all: "Halts every instance: cancels all orders and closes or keeps each position, as on_kill of its config says. Nothing opens until you clear the kill with the PIN.",
  stop: "Ends the instance and keeps its open position. The position is not valued until the instance runs again, and that takes the next start of the strategy host.",
  start: "Marks the instance to run. If it is not running now, it comes back only with the next start of the strategy host; this page cannot restart the host.",
  clear_kill: "The instance may open positions again. If it is not running now, it comes back only with the next start of the strategy host.",
  clear_kill_all: "Lifts the kill of all instances: they may open positions again. Instances killed one by one stay killed.",
};

const FIELD = "bg-bg-tertiary border border-bg-border rounded-sm px-2 py-1.5 font-data text-base text-text-primary focus:outline-none focus:border-info";

export function CommandDialog({ command, onDone, onClose }: { command: Command; onDone: (r: StCommandResult) => void; onClose: () => void }) {
  const { action, id } = command;
  const pinned = needsPin(action);
  const danger = action === "kill" || action === "kill_all";
  const ref = useRef<HTMLDialogElement>(null);
  const [text, setText] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const el = ref.current;
    el?.showModal();
    return () => el?.close();
  }, []);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (busy) return;
    if (pinned && text === "") {
      setError("PIN required");
      return;
    }
    setBusy(true);
    setError(null);
    const reason = text.trim();
    const answer = await sendCommand(action, id, pinned ? { pin: text } : danger && reason ? { reason } : {});
    if (answer.ok) {
      onDone(answer.result);
      return;
    }
    if (pinned) setText("");
    setError(answer.message);
    setBusy(false);
  };

  const label = ACTION_LABEL[action];
  return (
    <dialog
      ref={ref}
      aria-labelledby="st-command-title"
      aria-describedby="st-command-effect"
      onCancel={(e) => {
        // Escape: the answer of a command on its way must not get lost.
        e.preventDefault();
        if (!busy) onClose();
      }}
      className="m-auto w-[400px] max-w-[calc(100vw-2rem)] p-0 bg-transparent backdrop:bg-black/70"
    >
      <form onSubmit={submit} className="panel h-auto shadow-2xl">
        <div className="panel-header">
          <h2 id="st-command-title" className={cn("font-data font-semibold text-sm", danger ? "text-sell" : "text-text-primary")}>
            {label}
            {id !== null && ` ${id}`}?
          </h2>
        </div>
        <div className="panel-body flex flex-col gap-3">
          <p id="st-command-effect" className="font-ui text-sm text-text-secondary">
            {EFFECT[action]}
          </p>
          {(pinned || danger) && (
            <label className="flex flex-col gap-1">
              <span className="font-ui text-sm text-text-secondary">{pinned ? "PIN" : "Reason (optional)"}</span>
              <input
                autoFocus
                type={pinned ? "password" : "text"}
                inputMode={pinned ? "numeric" : undefined}
                autoComplete="off"
                maxLength={200}
                value={text}
                onChange={(e) => setText(e.target.value)}
                aria-invalid={error !== null}
                className={FIELD}
              />
            </label>
          )}
          {error && (
            <p className="font-ui text-sm text-sell" role="alert">
              {error}
            </p>
          )}
        </div>
        <div className="panel-footer flex justify-end gap-2 !py-2">
          <button
            type="button"
            onClick={onClose}
            disabled={busy}
            className="font-ui text-sm px-3 py-1.5 rounded-sm border border-bg-border text-text-secondary hover:bg-bg-tertiary transition-colors disabled:opacity-50"
          >
            Cancel
          </button>
          <button
            type="submit"
            disabled={busy}
            className={cn(
              "font-ui text-sm font-semibold px-3 py-1.5 rounded-sm border transition-colors disabled:opacity-50",
              danger ? "bg-sell/20 text-sell border-sell hover:bg-sell/30" : "bg-warn/20 text-warn border-warn hover:bg-warn/30",
            )}
          >
            {busy ? "Sending..." : label}
          </button>
        </div>
      </form>
    </dialog>
  );
}
