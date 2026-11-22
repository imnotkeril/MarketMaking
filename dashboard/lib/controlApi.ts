/**
 * Control API client — PAUSE / UNPAUSE / KILL / CLEAR-KILL (SPEC §3, ADR-008).
 * Each requires JWT (Bearer) + PIN (body, server-checked against CONTROL_PIN).
 * In mock mode, any non-empty PIN succeeds and flips local uiStore state.
 */
import type { ControlResponse, RunMode } from "@/types";
import { useUiStore } from "@/stores/uiStore";
import { usePairStore } from "@/stores/pairStore";
import { useAuthStore } from "@/stores/authStore";

const DATA_MODE = process.env.NEXT_PUBLIC_DATA_MODE ?? "mock";

type ControlAction = "pause" | "unpause" | "kill" | "clear-kill";

const MOCK_TARGET_MODE: Record<ControlAction, RunMode> = {
  pause: "Paused",
  unpause: "Running",
  kill: "Killed",
  "clear-kill": "Running",
};

export async function postControl(action: ControlAction, pin: string, token: string | null): Promise<ControlResponse> {
  if (DATA_MODE === "mock") {
    await new Promise((r) => setTimeout(r, 250)); // simulate latency
    if (pin.trim().length === 0) {
      return { ok: false, mode: useUiStore.getState().mode, message: "PIN required" };
    }
    if (pin !== "0000" && pin.length < 4) {
      return { ok: false, mode: useUiStore.getState().mode, message: "Incorrect PIN" };
    }
    const mode = MOCK_TARGET_MODE[action];
    useUiStore.getState().setMode(mode);
    return { ok: true, mode };
  }

  try {
    const apiUrl = usePairStore.getState().selected.api;
    const res = await fetch(`${apiUrl}/api/control/${action}`, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        ...(token ? { Authorization: `Bearer ${token}` } : {}),
      },
      body: JSON.stringify({ pin }),
    });
    if (res.status === 401) {
      useAuthStore.getState().logout();
      return { ok: false, mode: useUiStore.getState().mode, message: "Unauthorized — please re-login" };
    }
    if (!res.ok) {
      return { ok: false, mode: useUiStore.getState().mode, message: "Incorrect PIN or request failed" };
    }
    const data = (await res.json()) as ControlResponse;
    // clear-kill also resyncs the local mode when the server says the kill was
    // not active (stale "Killed" in this browser); other actions only on success.
    if (data.ok || (action === "clear-kill" && data.mode !== "Killed")) useUiStore.getState().setMode(data.mode);
    return data;
  } catch {
    return { ok: false, mode: useUiStore.getState().mode, message: "Network error" };
  }
}
