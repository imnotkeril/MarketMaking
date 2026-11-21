/**
 * ConfirmModal — PIN-gated confirmation for PAUSE/UNPAUSE/KILL (SPEC §3, §9.1).
 * JWT auth is required to reach the endpoint; PIN is the second factor
 * for these mutating actions only (ADR-008).
 */
"use client";

import { useEffect, useRef, useState } from "react";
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

  useEffect(() => {
    if (open) {
      setPin("");
      setError(null);
      setSubmitting(false);
      setTimeout(() => inputRef.current?.focus(), 50);
    }
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);

  if (!open) return null;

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

  return (
    <div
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
    </div>
  );
}
