/**
 * ConfirmModal — PIN-gated confirmation for PAUSE/UNPAUSE/KILL (SPEC §3, §9.1).
 * JWT auth is required to reach the endpoint; PIN is the second factor
 * for these mutating actions only (ADR-008).
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { cn } from "@/lib/utils";

interface ConfirmModalProps {
  open: boolean;
  title: string;
  description: string;
  confirmLabel: string;
  danger?: boolean;
  onConfirm: (pin: string) => Promise<{ ok: boolean; message?: string }> | { ok: boolean; message?: string };
  onClose: () => void;
}

export function ConfirmModal({ open, title, description, confirmLabel, danger, onConfirm, onClose }: ConfirmModalProps) {
  const [pin, setPin] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  // Portal host: a direct child of <body>, so every other body child can be made inert.
  const [host, setHost] = useState<HTMLElement | null>(null);

  useEffect(() => {
    if (!open) return;
    setPin("");
    setError(null);
    setSubmitting(false);

    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const el = document.createElement("div");
    document.body.appendChild(el);
    // Background inert: not focusable, not clickable, hidden from assistive tech.
    const made: HTMLElement[] = [];
    for (const child of Array.from(document.body.children)) {
      if (child !== el && child instanceof HTMLElement && !child.hasAttribute("inert")) {
        child.setAttribute("inert", "");
        made.push(child);
      }
    }
    setHost(el);

    return () => {
      for (const c of made) c.removeAttribute("inert");
      setHost(null);
      el.remove();
      // Return focus to the control that opened the dialog.
      if (opener && opener.isConnected) opener.focus();
    };
  }, [open]);

  // Initial focus: the PIN input, as soon as the portal content is mounted.
  useEffect(() => {
    if (host) inputRef.current?.focus();
  }, [host]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);

  // Focus trap: Tab / Shift+Tab cycle inside the dialog.
  const handleTrap = (e: React.KeyboardEvent) => {
    if (e.key !== "Tab") return;
    const nodes = dialogRef.current?.querySelectorAll<HTMLElement>(
      'button:not([disabled]), input:not([disabled]), [href], select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
    );
    if (!nodes || nodes.length === 0) return;
    const first = nodes[0];
    const last = nodes[nodes.length - 1];
    const active = document.activeElement;
    if (e.shiftKey && (active === first || !dialogRef.current?.contains(active))) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && (active === last || !dialogRef.current?.contains(active))) {
      e.preventDefault();
      first.focus();
    }
  };

  if (!open || !host) return null;

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (pin.length === 0) {
      setError("PIN required");
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      const result = await onConfirm(pin);
      if (!result.ok) {
        setError(result.message ?? "Incorrect PIN");
        setSubmitting(false);
        return;
      }
      onClose();
    } catch {
      setError("Request failed");
      setSubmitting(false);
    }
  };

  return createPortal(
    <div
      ref={dialogRef}
      onKeyDown={handleTrap}
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 backdrop-blur-sm"
      role="dialog"
      aria-modal="true"
      aria-labelledby="confirm-modal-title"
    >
      <form
        onSubmit={handleSubmit}
        className="w-[360px] panel border-bg-border shadow-2xl"
      >
        <div className="panel-header">
          <h2 id="confirm-modal-title" className={cn("font-data font-semibold text-sm uppercase tracking-wider", danger ? "text-sell" : "text-text-primary")}>
            {title}
          </h2>
        </div>
        <div className="panel-body flex flex-col gap-3">
          <p className="font-ui text-sm text-text-secondary">{description}</p>
          <label className="flex flex-col gap-1">
            <span className="font-ui text-xs uppercase tracking-wide text-text-muted">Enter PIN</span>
            <input
              ref={inputRef}
              type="password"
              inputMode="numeric"
              autoComplete="off"
              value={pin}
              onChange={(e) => setPin(e.target.value)}
              className="bg-bg-tertiary border border-bg-border rounded-sm px-2 py-1.5 font-data text-base text-text-primary tracking-widest focus:outline-none focus:border-info"
              aria-invalid={error ? "true" : "false"}
            />
          </label>
          {error && <p className="font-ui text-xs text-sell" role="alert">{error}</p>}
        </div>
        <div className="panel-footer flex justify-end gap-2 !py-2">
          <button
            type="button"
            onClick={onClose}
            className="font-ui text-xs uppercase tracking-wide px-3 py-1.5 rounded-sm border border-bg-border text-text-secondary hover:bg-bg-tertiary transition-colors"
          >
            Cancel
          </button>
          <button
            type="submit"
            disabled={submitting}
            className={cn(
              "font-ui text-xs uppercase tracking-wide font-semibold px-3 py-1.5 rounded-sm transition-colors disabled:opacity-50",
              danger ? "bg-sell/20 text-sell border border-sell hover:bg-sell/30" : "bg-warn/20 text-warn border border-warn hover:bg-warn/30",
            )}
          >
            {submitting ? "Working..." : confirmLabel}
          </button>
        </div>
      </form>
    </div>,
    host,
  );
}
