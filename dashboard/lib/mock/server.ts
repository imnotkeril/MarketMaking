/**
 * In-browser mock WS server (ADR-009).
 *
 * Emits the exact §10.1 `WsMessage` union, msgpack-encoded, on the
 * documented cadences:
 *   tick      250ms
 *   orderbook 100ms
 *   signal    1s
 *   pnl       1s
 *   health    5s
 *   phase_space   1s   (extension)
 *   per_exchange  1s   (extension)
 *   quote     500ms (on requote cycle)
 *   regime    on change (checked every tick, ~8s cadence internally)
 *   fill      immediate (probabilistic per tick)
 *   alert     immediate (probabilistic per tick)
 *
 * `useWebSocket` swaps the real `WebSocket` for `MockSocket` in mock mode
 * (NEXT_PUBLIC_DATA_MODE=mock) so the msgpack decode path is identical
 * for mock and live.
 */

import { encode } from "@msgpack/msgpack";
import { MockEngine } from "./generators";
import type { WsMessage } from "@/types";

type BinaryListener = (data: ArrayBuffer) => void;

/**
 * Drop-in replacement for `WebSocket` that drives the same `onmessage`
 * callback contract with msgpack-encoded ArrayBuffers.
 */
export class MockSocket {
  readyState = 0; // CONNECTING
  onopen: (() => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: ((ev: unknown) => void) | null = null;
  onmessage: ((ev: { data: ArrayBuffer }) => void) | null = null;

  private engine = new MockEngine();
  private timers: ReturnType<typeof setInterval>[] = [];
  private listeners: BinaryListener[] = [];

  constructor() {
    // simulate async connect
    setTimeout(() => {
      this.readyState = 1; // OPEN
      this.onopen?.();
      this.start();
    }, 50);
  }

  addBinaryListener(fn: BinaryListener) {
    this.listeners.push(fn);
  }

  private emit(msg: WsMessage) {
    const bytes = encode(msg);
    // msgpack `encode` returns a Uint8Array; ArrayBuffer is what WS onmessage gives us
    const buf = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
    this.onmessage?.({ data: buf });
    for (const l of this.listeners) l(buf);
  }

  private start() {
    // tick — 250ms
    this.timers.push(
      setInterval(() => {
        this.emit({ type: "tick", data: this.engine.nextTick() });

        const fill = this.engine.maybeFill();
        if (fill) this.emit({ type: "fill", data: fill });

        const alert = this.engine.maybeAlert();
        if (alert) this.emit({ type: "alert", data: alert });

        const position = this.engine.nextPosition();
        this.emit({ type: "position", data: position });

        const regime = this.engine.nextRegime();
        if (regime) this.emit({ type: "regime", data: regime });
      }, 250),
    );

    // orderbook — 100ms
    this.timers.push(
      setInterval(() => {
        this.emit({ type: "orderbook", data: this.engine.nextOrderbook() });
      }, 100),
    );

    // quotes — 500ms requote cycle
    this.timers.push(
      setInterval(() => {
        for (const q of this.engine.nextQuotes()) {
          this.emit({ type: "quote", data: q });
        }
      }, 500),
    );

    // signal + pnl + phase_space + per_exchange — 1s
    this.timers.push(
      setInterval(() => {
        this.emit({ type: "signal", data: this.engine.nextSignal() });
        this.emit({ type: "pnl", data: this.engine.nextPnl() });
        this.emit({ type: "phase_space", data: this.engine.nextPhaseSpace() });
        this.emit({ type: "per_exchange", data: this.engine.nextPerExchange() });
      }, 1000),
    );

    // health — 5s
    this.timers.push(
      setInterval(() => {
        this.emit({ type: "health", data: this.engine.nextHealth() });
      }, 5000),
    );

    // emit one of everything immediately so panels don't sit empty
    this.emit({ type: "health", data: this.engine.nextHealth() });
    this.emit({ type: "pnl", data: this.engine.nextPnl() });
    this.emit({ type: "position", data: this.engine.nextPosition() });
    for (const q of this.engine.nextQuotes()) this.emit({ type: "quote", data: q });
    const initialRegime: WsMessage = {
      type: "regime",
      data: {
        regime: this.engine.regime,
        confidence: this.engine.regimeConfidence,
        spread_mult: 1.0,
        size_mult: 1.0,
        ranging_prob: 0.64,
        trending_prob: 0.08,
        chaotic_prob: 0.28,
        interval_ms: 500,
        quote_mode: "NORMAL",
        timestamp: new Date().toISOString(),
      },
    };
    this.emit(initialRegime);
  }

  send(_data?: unknown) {
    void _data;
    // no-op: dashboard is read-only except control endpoints (REST, not WS)
  }

  close() {
    this.readyState = 3; // CLOSED
    for (const t of this.timers) clearInterval(t);
    this.timers = [];
    this.onclose?.();
  }
}
