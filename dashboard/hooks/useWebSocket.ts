/**
 * useWebSocket — single WS connection, msgpack decode, ref-buffer + rAF
 * batched flush into Zustand stores (ARCHITECTURE §5.3).
 *
 * High-frequency streams (tick 250ms, orderbook 100ms) are accumulated into
 * a mutable ref and flushed once per animation frame — caps re-renders at
 * screen refresh rate without thrashing React on every WS frame.
 *
 * Low-frequency / discrete messages (fill, regime, alert, position, health,
 * quote, pnl, signal, phase_space, per_exchange) go straight to their store's
 * `set()` — rare enough that a render per event is fine.
 *
 * mock|live switch (ADR-009): NEXT_PUBLIC_DATA_MODE=mock substitutes
 * `MockSocket` for `WebSocket`, same onmessage/decode contract.
 *
 * Auth (ADR-008): JWT passed as `?token=` query param (browser WS can't
 * set headers).
 */
"use client";

import { useEffect, useRef } from "react";
import { decode } from "@msgpack/msgpack";
import { MockSocket } from "@/lib/mock/server";
import type {
  AggregatedOrderbook,
  TickData,
  Trade,
  WsMessage,
} from "@/types";
import { useMarketStore } from "@/stores/marketStore";
import { useSignalStore } from "@/stores/signalStore";
import { useRegimeStore } from "@/stores/regimeStore";
import { usePositionStore } from "@/stores/positionStore";
import { usePnlStore } from "@/stores/pnlStore";
import { useFillStore } from "@/stores/fillStore";
import { useAlertStore } from "@/stores/alertStore";
import { useHealthStore } from "@/stores/healthStore";
import { useQuoteStore } from "@/stores/quoteStore";
import { usePairStore } from "@/stores/pairStore";
import { useAuthStore } from "@/stores/authStore";
import { useConnectionStore, type ConnectionStatus } from "@/stores/connectionStore";
import { backfillStores } from "@/lib/historyApi";

const DATA_MODE = process.env.NEXT_PUBLIC_DATA_MODE ?? "mock";

const RECONNECT_BASE_MS = 1000;
const RECONNECT_MAX_MS = 30000;

export type { ConnectionStatus };

/** Consecutive failed connects (never opened) before we probe the REST API for a 401. */
const AUTH_PROBE_AFTER = 3;
/** Cap on trades buffered between frames (hidden tab => rAF paused). */
const TRADE_BUFFER_MAX = 2000;

interface HighFreqBuffer {
  /** latest tick (everything but `trades` is taken from it) */
  tick: TickData | null;
  /** trades of every tick since the last frame, one chunk per tick, oldest chunk first */
  tradeChunks: Trade[][];
  tradeCount: number;
  orderbook: AggregatedOrderbook | null;
}

/** Check the token against a cheap authenticated endpoint; 401 => logout. */
async function probeAuth(token: string): Promise<void> {
  if (DATA_MODE === "mock") return;
  try {
    const api = usePairStore.getState().selected.api;
    const r = await fetch(`${api}/api/config`, { headers: { Authorization: `Bearer ${token}` } });
    if (r.status === 401) useAuthStore.getState().logout();
  } catch {
    /* backend down — not an auth problem */
  }
}

export function useWebSocket(token: string | null) {
  const wsUrl = usePairStore((s) => s.selected.ws);
  const pairReady = usePairStore((s) => s.hydrated);
  const statusRef = useRef<ConnectionStatus>("connecting");
  const bufferRef = useRef<HighFreqBuffer>({ tick: null, tradeChunks: [], tradeCount: 0, orderbook: null });
  const everOpenedRef = useRef(false);
  const failedConnectsRef = useRef(0);
  const rafRef = useRef<number | null>(null);
  const socketRef = useRef<MockSocket | WebSocket | null>(null);
  const reconnectAttemptRef = useRef(0);
  const reconnectTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const unmountedRef = useRef(false);

  useEffect(() => {
    // wait for the saved pair to be applied, else we would open (and backfill)
    // against the default pair's backend first
    if (!pairReady) return;
    unmountedRef.current = false;

    // rAF flush loop — runs once, drains the ref buffer into stores
    const flush = () => {
      const buf = bufferRef.current;
      if (buf.tick) {
        // newest tick's trades first, like the single-tick contract
        const trades = buf.tradeChunks.length > 1 ? buf.tradeChunks.reverse().flat() : (buf.tradeChunks[0] ?? []);
        useMarketStore.getState().pushTick({ ...buf.tick, trades });
        buf.tick = null;
        buf.tradeChunks = [];
        buf.tradeCount = 0;
      }
      if (buf.orderbook) {
        useMarketStore.getState().pushOrderbook(buf.orderbook);
        buf.orderbook = null;
      }
      rafRef.current = requestAnimationFrame(flush);
    };
    rafRef.current = requestAnimationFrame(flush);

    const setStatus = (st: ConnectionStatus) => {
      statusRef.current = st;
      useConnectionStore.getState().setStatus(st);
    };

    function handleMessage(raw: ArrayBuffer) {
      let msg: WsMessage;
      try {
        msg = decode(new Uint8Array(raw)) as WsMessage;
      } catch (err) {
        console.error("[useWebSocket] msgpack decode failed", err);
        return;
      }

      switch (msg.type) {
        // high-frequency -> ref buffer, flushed via rAF
        case "tick": {
          const b = bufferRef.current;
          b.tick = msg.data;
          if (msg.data.trades.length > 0) {
            b.tradeChunks.push(msg.data.trades);
            b.tradeCount += msg.data.trades.length;
            while (b.tradeCount > TRADE_BUFFER_MAX && b.tradeChunks.length > 1) {
              b.tradeCount -= b.tradeChunks.shift()!.length;
            }
          }
          break;
        }
        case "orderbook":
          bufferRef.current.orderbook = msg.data;
          break;

        // low-frequency / discrete -> direct set()
        case "signal":
          useSignalStore.getState().pushSignal(msg.data);
          break;
        case "phase_space":
          useSignalStore.getState().pushPhaseSpace(msg.data);
          break;
        case "regime":
          useRegimeStore.getState().pushRegime(msg.data);
          break;
        case "position":
          usePositionStore.getState().pushPosition(msg.data);
          break;
        case "pnl":
          usePnlStore.getState().pushPnl(msg.data);
          break;
        case "fill":
          useFillStore.getState().pushFill(msg.data);
          break;
        case "alert":
          useAlertStore.getState().pushAlert(msg.data);
          break;
        case "health":
          useHealthStore.getState().pushHealth(msg.data);
          break;
        case "quote":
          useQuoteStore.getState().pushQuote(msg.data);
          break;
        case "per_exchange":
          useQuoteStore.getState().pushPerExchange(msg.data);
          break;
        default:
          break;
      }
    }

    function connect() {
      if (unmountedRef.current) return;

      let socket: MockSocket | WebSocket;
      if (DATA_MODE === "mock") {
        socket = new MockSocket();
      } else {
        if (!token) {
          setStatus("closed");
          return;
        }
        const url = `${wsUrl}?token=${encodeURIComponent(token)}`;
        socket = new WebSocket(url);
        socket.binaryType = "arraybuffer";
      }
      socketRef.current = socket;
      setStatus("connecting");
      let opened = false;

      socket.onopen = () => {
        if (socketRef.current !== socket) return;
        opened = true;
        setStatus("open");
        reconnectAttemptRef.current = 0;
        failedConnectsRef.current = 0;
        useConnectionStore.getState().setAttempt(0);
        // (re)connect: fill history / gaps. First connect pulls 24h, later ones
        // only the time we were away (min 1h).
        if (DATA_MODE !== "mock") {
          const lastMsg = useConnectionStore.getState().lastMessageAt;
          const hours = everOpenedRef.current && lastMsg > 0 ? Math.ceil((Date.now() - lastMsg) / 3_600_000) + 1 : 24;
          void backfillStores(hours);
        }
        everOpenedRef.current = true;
      };

      socket.onmessage = (ev: { data: ArrayBuffer | unknown }) => {
        if (ev.data instanceof ArrayBuffer) {
          useConnectionStore.getState().touch();
          handleMessage(ev.data);
        }
      };

      socket.onerror = () => {
        if (socketRef.current === socket) setStatus("error");
      };

      socket.onclose = () => {
        if (socketRef.current !== socket) return; // superseded / intentionally closed
        setStatus("closed");
        if (unmountedRef.current) return;
        if (!opened && token && DATA_MODE !== "mock") {
          failedConnectsRef.current += 1;
          if (failedConnectsRef.current >= AUTH_PROBE_AFTER) {
            failedConnectsRef.current = 0;
            void probeAuth(token); // 401 => logout => effect re-runs with no token
          }
        }
        useConnectionStore.getState().setAttempt(reconnectAttemptRef.current + 1);
        // exponential backoff reconnect (§7.3 pattern reused client-side)
        const attempt = reconnectAttemptRef.current;
        const delay = Math.min(RECONNECT_BASE_MS * 2 ** attempt, RECONNECT_MAX_MS);
        reconnectAttemptRef.current = attempt + 1;
        reconnectTimerRef.current = setTimeout(connect, delay);
      };
    }

    connect();

    return () => {
      unmountedRef.current = true;
      if (rafRef.current !== null) cancelAnimationFrame(rafRef.current);
      if (reconnectTimerRef.current) clearTimeout(reconnectTimerRef.current);
      const sock = socketRef.current;
      socketRef.current = null; // handlers ignore events from a superseded socket
      sock?.close();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [token, wsUrl, pairReady]);

  return statusRef;
}
