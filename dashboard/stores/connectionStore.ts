/**
 * connectionStore — bot WebSocket link state for the TopBar badge.
 * `lastMessageAt` is touched at most ~2x/s to avoid re-rendering on every frame.
 */
import { create } from "zustand";

export type ConnectionStatus = "connecting" | "open" | "closed" | "error";

interface ConnectionState {
  status: ConnectionStatus;
  /** ms epoch of the last received message (0 = none yet). */
  lastMessageAt: number;
  /** consecutive reconnect attempts since the last successful open. */
  attempt: number;
  setStatus: (s: ConnectionStatus) => void;
  setAttempt: (n: number) => void;
  touch: () => void;
}

export const useConnectionStore = create<ConnectionState>((set, get) => ({
  status: "closed",
  lastMessageAt: 0,
  attempt: 0,
  setStatus: (status) => {
    if (get().status !== status) set({ status });
  },
  setAttempt: (attempt) => {
    if (get().attempt !== attempt) set({ attempt });
  },
  touch: () => {
    const now = Date.now();
    if (now - get().lastMessageAt >= 500) set({ lastMessageAt: now });
  },
}));
