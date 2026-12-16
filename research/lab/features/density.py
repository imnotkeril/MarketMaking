"""Density score (F4-10, D1 / H01): large resting orders on the book, sized against the traded volume, with age,
touches and how much of them was eaten.

Streamed in time order: ``on_level(ts, price, size, bid)`` (one book level set; size 0 removes it; the LAT-02 diff
stream and the F4-14 perps recorder give exactly this), ``on_book(ts, bids, asks)`` (a full snapshot, e.g. ``pf_book``
top 20, turned into level updates; levels missing from it are removed) and ``on_print(ts, px, qty, buy)``.

Definitions:
- volume baseline ``avg5m``: mean traded volume of the last ``vol_bars`` complete 5-minute UTC slots (a slot without
  prints counts 0; slots that started before the first event are not used). NaN until ``vol_bars`` slots exist;
  no density is seen before that.
- density: a level with ``size >= k x avg5m``; ``score = size / avg5m``. Re-checked on every update of the level and
  for all levels when a slot completes (the threshold moves).
- ``age_ms``: time since the level last rose to the threshold (H01); ``level_age_ms``: time since the level last
  appeared on the book with any size (Rust ``Density.since``).
- ``touches`` (H01): a print within ``near_bps`` of the density price after a print farther than ``away_bps`` from it
  (armed at birth when the last print was far). ``hits`` (Rust ``DensityTracker``): aggressor prints into the density
  (sells at a bid price, buys at an ask price), prints within ``TOUCH_GAP_MS`` of the previous hit count once.
- ``traded``: aggressor volume printed at the density's exact price since its birth; ``peak``: largest size seen.
- end: size below the threshold (or removed). ``reason`` = ``eaten`` if ``peak - last size <= traded`` (the drop is
  explained by prints), else ``pulled``; ``threshold`` if the size did not fall but the baseline rose.

Causality: every output at event t uses events up to t in row order (a print and a book update with one timestamp
see each other in the order given).

Differences from Rust ``platform/indicators/density.rs``:
- threshold: Rust ``DensityMode::Volume`` uses ``k x`` traded volume *per minute* over a sliding 5 min (``vol / 5``);
  here ``k x`` the average of whole 5-minute slots over ``vol_bars`` slots (H01: 1.5-2 x, last 6 slots). Rust ``k``
  = 5 x this ``k`` on a steady tape. The median and manual modes and ``huge`` are not ported.
- price unit: Rust buckets the ladder by a row step; here one exact book level (H01 ``density_price``).
- touches: Rust counts aggressor hits merged within 1 s (kept here as ``hits``); H01's approach rule is ``touches``.
- age: Rust publishes the row's resting time only (``level_age_ms`` here); ``age_ms`` (time above threshold) is new.
- eaten / pulled and ``traded`` are new (H01 exits). A book update that arrives before the prints that explain it
  reads as pulled (rule 4 exposure of H01).
"""
from __future__ import annotations

from dataclasses import dataclass, field

import numpy as np

SLOT_MS = 300_000
TOUCH_GAP_MS = 1_000


@dataclass
class Density:
    price: float
    bid: bool
    born_ms: int
    level_since_ms: int
    size: float
    peak: float
    traded: float = 0.0
    touches: int = 0
    hits: int = 0
    armed: bool = True
    last_hit_ms: int | None = None
    end_ms: int | None = None
    reason: str | None = None

    def age_ms(self, t: int) -> int:
        return (self.end_ms if self.end_ms is not None else t) - self.born_ms

    def level_age_ms(self, t: int) -> int:
        return (self.end_ms if self.end_ms is not None else t) - self.level_since_ms

    @property
    def eaten_share(self) -> float:
        return self.traded / self.peak if self.peak > 0 else 0.0


@dataclass
class DensityTracker:
    k: float = 2.0
    vol_bars: int = 6
    near_bps: float = 5.0
    away_bps: float = 20.0
    levels: dict[tuple[bool, float], tuple[float, int]] = field(default_factory=dict)  # (bid, px) -> (size, since)
    live: dict[tuple[bool, float], Density] = field(default_factory=dict)
    ended: list[Density] = field(default_factory=list)
    _slots: list[float] = field(default_factory=list)  # volumes of complete slots
    _slot: int | None = None  # start of the current slot
    _slot_vol: float = 0.0
    _first_slot: int | None = None
    _last_px: float | None = None
    _now: int = 0

    # -- baseline -------------------------------------------------------------------------------------------------
    def avg5m(self) -> float:
        if len(self._slots) < self.vol_bars:
            return float("nan")
        return float(np.mean(self._slots[-self.vol_bars:]))

    def threshold(self) -> float:
        a = self.avg5m()
        return self.k * a if a == a and a > 0 else float("inf")

    def _clock(self, t: int) -> None:
        self._now = t
        s = (t // SLOT_MS) * SLOT_MS
        if self._slot is None:
            # A slot that started before the first event is partial: only the next one counts.
            self._first_slot = s if t == s else s + SLOT_MS
            self._slot = self._first_slot
            return
        if s <= self._slot:
            return
        changed = False
        while self._slot < s:
            if self._slot >= self._first_slot:
                self._slots.append(self._slot_vol)
                changed = True
            self._slot_vol = 0.0
            self._slot += SLOT_MS
        if changed:
            for key in list(self.levels):
                self._check(key, t)

    # -- density lifecycle ----------------------------------------------------------------------------------------
    def _check(self, key: tuple[bool, float], t: int) -> None:
        size, since = self.levels.get(key, (0.0, t))
        thr = self.threshold()
        d = self.live.get(key)
        if size >= thr:
            if d is None:
                far = self._last_px is None or abs(self._last_px - key[1]) / key[1] * 1e4 > self.away_bps
                self.live[key] = Density(key[1], key[0], t, since, size, size, armed=far)
            else:
                d.size, d.peak = size, max(d.peak, size)
        elif d is not None:
            fell = d.size - size if size < d.size else 0.0
            d.size, d.end_ms = size, t
            if fell <= 0 and size > 0:
                d.reason = "threshold"
            else:
                d.reason = "eaten" if d.peak - size <= d.traded + 1e-12 * d.peak else "pulled"
            self.ended.append(self.live.pop(key))

    def on_level(self, t: int, price: float, size: float, bid: bool) -> None:
        self._clock(t)
        key = (bool(bid), float(price))
        if size <= 0:
            self.levels.pop(key, None)
            if key in self.live:
                self._end_removed(key, t)
            return
        prev = self.levels.get(key)
        self.levels[key] = (float(size), prev[1] if prev else t)
        self._check(key, t)

    def _end_removed(self, key: tuple[bool, float], t: int) -> None:
        d = self.live.pop(key)
        d.end_ms = t
        d.reason = "eaten" if d.peak <= d.traded + 1e-12 * d.peak else "pulled"
        d.size = 0.0
        self.ended.append(d)

    def on_book(self, t: int, bids, asks) -> None:
        """Full snapshot ``[(px, size)]`` per side; levels not in it are removed."""
        new = {(True, float(p)): float(q) for p, q in bids if q > 0}
        new.update({(False, float(p)): float(q) for p, q in asks if q > 0})
        for key in [k for k in self.levels if k not in new]:
            self.on_level(t, key[1], 0.0, key[0])
        for key, q in new.items():
            if self.levels.get(key, (None,))[0] != q:
                self.on_level(t, key[1], q, key[0])

    def on_print(self, t: int, px: float, qty: float, buy: bool) -> None:
        self._clock(t)
        self._slot_vol += qty
        self._last_px = px
        for key, d in self.live.items():
            dist = abs(px - d.price) / d.price * 1e4
            if dist > self.away_bps:
                d.armed = True
            elif dist <= self.near_bps and d.armed:
                d.touches += 1
                d.armed = False
            into = (not buy) == d.bid and px == d.price
            if into:
                d.traded += qty
                if d.last_hit_ms is None or t - d.last_hit_ms > TOUCH_GAP_MS:
                    d.hits += 1
                d.last_hit_ms = t

    def densities(self) -> list[Density]:
        return list(self.live.values())


def density_series(events: np.ndarray, **kw) -> np.ndarray:
    """Per event row (T x 5): number of live densities, best score (size / avg5m), its age (ms), its touches, its
    eaten share; NaN columns when there is none. ``events`` columns: ts ms, kind (0 = book level, 1 = print), price,
    size or qty, flag (bid for a level, buy for a print)."""
    tr = DensityTracker(**kw)
    out = np.full((len(events), 5), np.nan)
    for i, (t, kind, px, q, flag) in enumerate(np.asarray(events, float)):
        t = int(t)
        if kind == 1:
            tr.on_print(t, px, q, bool(flag))
        else:
            tr.on_level(t, px, q, bool(flag))
        live = tr.densities()
        out[i, 0] = len(live)
        if live:
            a = tr.avg5m()
            d = max(live, key=lambda x: (x.size, -x.price))
            out[i, 1:] = d.size / a, d.age_ms(t), d.touches, d.eaten_share
    return out
