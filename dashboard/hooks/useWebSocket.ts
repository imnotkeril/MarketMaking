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

const DATA_MODE = process.env.NEXT_PUBLIC_DATA_MODE ?? "mock";

const RECONNECT_BASE_MS = 1000;
const RECONNECT_MAX_MS = 30000;

export type ConnectionStatus = "connecting" | "open" | "closed" | "error";

interface HighFreqBuffer {
  tick: TickData | null;
  orderbook: AggregatedOrderbook | null;
}

export function useWebSocket(token: string | null) {
  const wsUrl = usePairStore((s) => s.selected.ws);
  const statusRef = useRef<ConnectionStatus>("connecting");
  const bufferRef = useRef<HighFreqBuffer>({ tick: null, orderbook: null });
  const rafRef = useRef<number | null>(null);
  const socketRef = useRef<MockSocket | WebSocket | null>(null);
  const reconnectAttemptRef = useRef(0);
  const reconnectTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const unmountedRef = useRef(false);

  useEffect(() => {
    unmountedRef.current = false;

    // rAF flush loop — runs once, drains the ref buffer into stores
    const flush = () => {
      const buf = bufferRef.current;
      if (buf.tick) {
        useMarketStore.getState().pushTick(buf.tick);
        buf.tick = null;
      }
      if (buf.orderbook) {
        useMarketStore.getState().pushOrderbook(buf.orderbook);
        buf.orderbook = null;
      }
      rafRef.current = requestAnimationFrame(flush);
    };
    rafRef.current = requestAnimationFrame(flush);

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
        case "tick":
          bufferRef.current.tick = msg.data;
          break;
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
          statusRef.current = "closed";
          return;
        }
        const url = `${wsUrl}?token=${encodeURIComponent(token)}`;
        socket = new WebSocket(url);
        socket.binaryType = "arraybuffer";
      }
      socketRef.current = socket;
      statusRef.current = "connecting";

      socket.onopen = () => {
        statusRef.current = "open";
        reconnectAttemptRef.current = 0;
      };

      socket.onmessage = (ev: { data: ArrayBuffer | unknown }) => {
        if (ev.data instanceof ArrayBuffer) {
          handleMessage(ev.data);
        }
      };

      socket.onerror = () => {
        statusRef.current = "error";
      };

      socket.onclose = () => {
        statusRef.current = "closed";
        if (unmountedRef.current) return;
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
      socketRef.current?.close();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [token, wsUrl]);

  return statusRef;
}
