/**
 * useThrottledStore — sample a store getter at a fixed interval instead of
 * re-rendering on every push. High-frequency stores (tape 4Hz, orderbook 10Hz)
 * feed heavy SVG/DOM panels (recharts, big tables) that don't need to repaint
 * that often. Polling getState on a timer coalesces bursts into one render per
 * `ms`. Zustand returns a stable reference when state is unchanged, so React
 * bails out of the render when nothing actually changed between samples.
 */
"use client";

import { useEffect, useRef, useState } from "react";

export function useThrottledStore<T>(getSnapshot: () => T, ms: number): T {
  const getterRef = useRef(getSnapshot);
  getterRef.current = getSnapshot;
  const [value, setValue] = useState<T>(() => getterRef.current());

  useEffect(() => {
    const id = setInterval(() => setValue(getterRef.current()), ms);
    return () => clearInterval(id);
  }, [ms]);

  return value;
}
