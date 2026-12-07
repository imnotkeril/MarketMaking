/**
 * Ladder density / iceberg settings (F2-07): auto thresholds (k x median row
 * size, or k x traded volume per minute over 5 min) or manual sizes, the
 * iceberg filter and the alert sound. Saved per symbol; the server applies
 * them on the next watch call. Shows the resolved thresholds.
 */
"use client";

import { useState } from "react";
import { DEFAULT_DENS, beep, useTmStore, type DensCfg } from "@/lib/tmApi";

function fmt(v: number): string {
  if (!(v > 0)) return "-";
  return v >= 100 ? v.toFixed(0) : v >= 1 ? v.toFixed(2) : v.toPrecision(2);
}

export function LadderSettings() {
  const cfg = useTmStore((s) => s.densCfg);
  const setCfg = useTmStore((s) => s.setDensCfg);
  const dens = useTmStore((s) => s.density);
  const ices = useTmStore((s) => s.icebergs.length);
  const [open, setOpen] = useState(false);
  const num = (k: keyof DensCfg) => (e: React.ChangeEvent<HTMLInputElement>) => {
    const v = Number(e.target.value);
    if (Number.isFinite(v) && v >= 0) setCfg({ ...cfg, [k]: v });
  };
  const unit = cfg.mode === "manual" ? "size" : "k x";
  return (
    <div className="border-b border-bg-border text-[11px] font-mono text-text-muted">
      <button type="button" className="w-full flex items-center gap-2 px-2 py-1 hover:bg-bg-elevated text-left" onClick={() => setOpen(!open)}>
        <span className="uppercase font-ui tracking-wide">Dens</span>
        <span>{cfg.mode}</span>
        <span className="text-[#fbbf24]">big {fmt(dens?.big ?? 0)}</span>
        <span className="text-[#d946ef]">huge {fmt(dens?.huge ?? 0)}</span>
        <span>· {dens?.levels.length ?? 0} lv</span>
        <span className="text-[#22d3ee]">· ICE {ices}</span>
        <span className="ml-auto">{open ? "▴" : "▾"}</span>
      </button>
      {open && (
        <div className="grid grid-cols-[auto_1fr_auto_1fr] items-center gap-x-2 gap-y-1 px-2 pb-2">
          <label htmlFor="dens-mode">mode</label>
          <select
            id="dens-mode"
            className="bg-bg-elevated border border-bg-border px-1"
            value={cfg.mode}
            onChange={(e) => {
              const mode = e.target.value as DensCfg["mode"];
              const auto = mode === "manual" ? { big: 50, huge: 200 } : { big: DEFAULT_DENS.big, huge: DEFAULT_DENS.huge };
              setCfg({ ...cfg, mode, ...auto });
            }}
          >
            <option value="median">k x median row</option>
            <option value="volume">k x vol / min</option>
            <option value="manual">manual size</option>
          </select>
          <label className="col-span-2 flex items-center gap-1">
            <input type="checkbox" checked={cfg.sound} onChange={(e) => setCfg({ ...cfg, sound: e.target.checked })} onClick={() => !cfg.sound && beep(660)} />
            sound
          </label>
          <label htmlFor="dens-big">big ({unit})</label>
          <input id="dens-big" type="number" min={0} step="any" className="bg-bg-elevated border border-bg-border px-1 w-full" value={cfg.big} onChange={num("big")} />
          <label htmlFor="dens-huge">huge ({unit})</label>
          <input id="dens-huge" type="number" min={0} step="any" className="bg-bg-elevated border border-bg-border px-1 w-full" value={cfg.huge} onChange={num("huge")} />
          <label htmlFor="ice-mult">ice x shown</label>
          <input id="ice-mult" type="number" min={1} step="0.5" className="bg-bg-elevated border border-bg-border px-1 w-full" value={cfg.iceMult} onChange={num("iceMult")} />
          <label htmlFor="ice-min">ice min (0=big)</label>
          <input id="ice-min" type="number" min={0} step="any" className="bg-bg-elevated border border-bg-border px-1 w-full" value={cfg.iceMin} onChange={num("iceMin")} />
          <span className="col-span-4">
            median row {fmt(dens?.median ?? 0)} · traded/min {fmt(dens?.vol_min ?? 0)} · T = touches, age = resting time
          </span>
        </div>
      )}
    </div>
  );
}
