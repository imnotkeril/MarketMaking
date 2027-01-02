"""DCA-01 ledger and strategies, vectorised over accounts (PREREG "Accounts").

An account = (price column, first day, last day). The decision for the fill at the open of day t reads signal row t - 1.
Every dollar is in exactly one place: coins, `dip`, `ma` or `idle`. P&L is summed from price moves independently of the
balances, so `Ledger.check` is a real test: contributions + P&L + interest - costs = value.
"""
from dataclasses import dataclass, field

import numpy as np

from dca_01 import signals as S

FEE = 0.0010   # config/fees/binance_spot.yaml, retail taker
SLIP = 0.0010  # assumption, PREREG
MONTHLY = 1000.0
CENT = 0.01


@dataclass
class Market:
    open: np.ndarray        # [T, N], NaN when the coin does not trade
    close: np.ndarray
    month_start: np.ndarray  # [T] bool

    @property
    def last_bar(self):
        ok = ~np.isnan(self.close)
        return len(ok) - 1 - ok[::-1].argmax(axis=0)


@dataclass
class Accounts:
    col: np.ndarray
    start: np.ndarray
    end: np.ndarray  # inclusive

    def __len__(self):
        return len(self.col)

    def repeat(self, n):
        return Accounts(np.tile(self.col, n), np.tile(self.start, n), np.tile(self.end, n))


class Ledger:
    def __init__(self, n, fee=FEE, slip=SLIP, apr=0.0):
        self.units, self.dip, self.ma, self.idle = (np.zeros(n) for _ in range(4))
        self.contributed, self.costs, self.pnl, self.interest = (np.zeros(n) for _ in range(4))
        self.fee, self.slip, self.apr = fee, slip, apr
        self.worst = 0.0  # largest |ledger error| seen

    def contribute(self, amount, split):
        """split: [4, n] now, dip, ma, idle. Returns the part to invest now (it must be passed to `buy` at once)."""
        self.contributed += amount
        self.dip += amount * split[1]
        self.ma += amount * split[2]
        self.idle += amount * split[3]
        return amount * split[0]

    def take(self, dip, ma):
        self.dip -= dip
        self.ma -= ma
        return dip + ma

    def buy(self, money, price):
        """Spend `money` (already taken out of its place), fee and slippage included."""
        notional = money / (1 + self.fee)
        units = notional / (price * (1 + self.slip))
        self.units += units
        self.costs += money - units * price

    def sell(self, units, price):
        gross = units * price
        net = gross * (1 - self.slip) * (1 - self.fee)
        self.units -= units
        self.costs += gross - net
        self.dip += net

    def accrue(self, active):
        if self.apr:
            r = self.apr / 365 * active
            self.interest += r * self.cash()
            for name in ("dip", "ma", "idle"):
                setattr(self, name, getattr(self, name) * (1 + r))

    def cash(self):
        return self.dip + self.ma + self.idle

    def value(self, close):
        return self.units * close + self.cash()

    def check(self, value):
        err = np.abs(self.contributed + self.pnl + self.interest - self.costs - value).max()
        low = min(self.dip.min(), self.ma.min(), self.idle.min(), self.units.min())
        self.worst = max(self.worst, float(err), float(-low))
        if not self.worst < CENT:
            raise AssertionError(f"ledger broken: error {err}, lowest balance {low}")


# --- strategies: split(t-1 row) and reserve spending ---------------------------------------------------------------------

class Plain:
    def bind(self, acc):
        self.fixed = np.array([1.0, 0.0, 0.0, 0.0])[:, None] * np.ones(len(acc))

    def split(self, y):
        return self.fixed

    def spend(self, t, y, led, active):
        return None


class ConstantCash(Plain):
    """A fixed share c of every contribution is never invested."""

    def __init__(self, c):
        self.c = c

    def bind(self, acc):
        c = np.broadcast_to(np.asarray(self.c, float), (len(acc),))
        self.fixed = np.stack([1 - c, 0 * c, 0 * c, c])


class P:
    STEPS = ((-40.0, 0.50), (-30.0, 0.40), (-20.0, 0.25), (-10.0, 0.15))  # deepest first
    REARM, Z_BUY, Z_REARM, Z_SHARE, Z_DAYS = -5.0, -1.5, -1.0, 0.10, 30
    TP = {"z": ((2.5, 0.50), (2.0, 0.40), (1.5, 0.30)), "ma": ((30.0, 0.50), (25.0, 0.40), (20.0, 0.30), (15.0, 0.20))}

    def __init__(self, ind: S.Indicators, take_profit=None):
        self.ind, self.tp = ind, take_profit

    def bind(self, acc):
        n = len(acc)
        self.col = acc.col
        self.fixed = np.array(S.SPLIT_P)[:, None] * np.ones(n)
        self.used = np.zeros((len(self.STEPS), n), bool)
        self.z_used, self.z_day = np.zeros(n, bool), np.full(n, -10**6)
        self.sold = np.zeros((len(self.TP[self.tp]) if self.tp else 0, n), bool)

    def split(self, y):
        return self.fixed

    def spend(self, t, y, led, active):
        dd, z = self.ind.dd[y, self.col], self.ind.z[y, self.col]
        dip, free = np.zeros(len(dd)), active.copy()
        for k, (level, share) in enumerate(self.STEPS):
            hit = free & (dd <= level) & ~self.used[k]
            dip = np.where(hit, share * led.dip, dip)
            self.used[k] |= hit
            free &= ~hit
        self.used &= ~(dd > self.REARM)
        buy = active & (z <= self.Z_BUY) & ~self.z_used
        ma = np.where(buy, self.Z_SHARE * led.ma, 0.0)
        self.z_used |= buy
        self.z_day = np.where(buy, t, self.z_day)
        self.z_used &= ~((t - self.z_day > self.Z_DAYS) | (z > self.Z_REARM))
        return dip, ma

    def sell_share(self, y, active):
        if not self.tp:
            return None
        x = (self.ind.z if self.tp == "z" else self.ind.above_ma)[y, self.col]
        tiers = self.TP[self.tp]
        out, free = np.zeros(len(x)), active.copy()
        for k, (level, share) in enumerate(tiers):
            reached = free & (x >= level)
            hit = reached & ~self.sold[k]
            out = np.where(hit, share, out)
            self.sold[k:] |= reached  # this step and the lower ones
            free &= ~reached
        self.sold &= ~(x < tiers[-1][0])
        return out


class Smart:
    """N1 and N2: the score is per coin and day, cooldown and reserve per account."""

    def __init__(self, sig: S.SmartBuys, fixed_split=None):
        self.sig, self.fixed_split = sig, fixed_split

    def bind(self, acc):
        n = len(acc)
        self.col = acc.col
        self.last, self.last_dd = np.full(n, -10**6), np.zeros(n)
        self.fixed = None if self.fixed_split is None else np.array(self.fixed_split)[:, None] * np.ones(n)

    def split(self, y):
        return S.SPLITS_N[self.sig.regime[y, self.col]].T if self.fixed is None else self.fixed

    def spend(self, t, y, led, active):
        g, c = self.sig, self.col
        dd, since, reserve = g.dd[y, c], t - self.last, led.dip + led.ma
        first = self.last < 0
        allowed = first | (since >= g.cooldown) | (dd - self.last_dd < -g.deeper) | g.strong[y, c]
        buy, base = g.go[y, c] & allowed, g.base[y, c]
        if g.force_after is not None:
            force = ~first & (since > g.force_after) & ~np.isnan(dd)
            buy, base = buy | force, np.where(force, g.force_base[y, c], base)
        amount = np.where(active & buy & (reserve > 0), np.minimum(np.minimum(base, reserve) * g.mult[y, c], reserve), 0.0)
        done = amount > 0
        self.last = np.where(done, t, self.last)
        self.last_dd = np.where(done, dd, self.last_dd)
        dip = np.minimum(amount, led.dip)
        return dip, np.minimum(amount - dip, led.ma)


class RandomDays:
    """The split of `like`, but the reserve share `plan[t, account]` is spent on given days."""

    def __init__(self, like, plan):
        self.like, self.plan = like, plan

    def bind(self, acc):
        self.like.bind(acc)

    def split(self, y):
        return self.like.split(y)

    def spend(self, t, y, led, active):
        f = self.plan[t]
        return f * led.dip, f * led.ma


# --- simulation ----------------------------------------------------------------------------------------------------------

@dataclass
class Result:
    value: np.ndarray
    contributed: np.ndarray
    months: np.ndarray       # number of contributions
    costs: np.ndarray
    cash_share: np.ndarray   # mean over the account's days
    cash_days: np.ndarray    # share of days with more than one contribution in cash
    shortfall: np.ndarray    # largest (contributed - value) / contributed
    buys: np.ndarray         # reserve buys
    ledger_error: float
    plan: np.ndarray | None = None   # [T, A] share of the reserve spent on each day
    daily: np.ndarray | None = field(default=None, repr=False)  # [T, A] value


def simulate(mkt: Market, acc: Accounts, strat, *, fee=FEE, slip=SLIP, apr=0.0, lump=0.0, record=False) -> Result:
    n, T = len(acc), len(mkt.month_start)
    led = Ledger(n, fee, slip, apr)
    strat.bind(acc)
    end = np.minimum(acc.end, mkt.last_bar[acc.col])
    if acc.start.min() < 1 or np.isnan(mkt.close[acc.start - 1, acc.col]).any():
        raise ValueError("an account starts before the coin's second bar")
    days, months, share, many, short, buys = (np.zeros(n) for _ in range(6))
    value = np.zeros(n)
    plan = np.zeros((T, n), np.float32) if record else None
    daily = np.full((T, n), np.nan) if record else None
    sells = getattr(strat, "sell_share", None)
    for t in range(int(acc.start.min()), int(end.max()) + 1):
        y, active = t - 1, (acc.start <= t) & (t <= end)
        o, c, prev = (np.where(active, x, 0.0) for x in (mkt.open[t, acc.col], mkt.close[t, acc.col], mkt.close[y, acc.col]))
        price = np.where(active, o, 1.0)
        led.pnl += np.where(active, led.units * (o - prev), 0.0)
        led.accrue(active)
        now = 0.0
        if mkt.month_start[t]:
            split = strat.split(y)
            now = led.contribute(active * (MONTHLY + lump * (acc.start == t)), split)
            months += active
        sold = sells(y, active) if sells else None
        if sold is not None:
            led.sell(sold * led.units, price)
        spent = strat.spend(t, y, led, active)
        money = now
        if spent is not None:
            had = led.dip + led.ma
            tactical = led.take(*spent)
            money = money + tactical
            buys += tactical > 0
            if record:
                plan[t] = np.divide(tactical, had, out=np.zeros(n), where=had > 0)
        led.buy(money * np.ones(n), price)
        led.pnl += np.where(active, led.units * (c - o), 0.0)
        v = np.where(active, led.value(c), value)
        led.check(v)
        value = v
        cash = led.cash()
        days += active
        with np.errstate(invalid="ignore", divide="ignore"):
            share += np.where(active, cash / v, 0.0)
            short = np.where(active, np.maximum(short, (led.contributed - v) / led.contributed), short)
        many += active & (cash > MONTHLY)
        if record:
            daily[t] = np.where(active, v, np.nan)
    return Result(value, led.contributed, months, led.costs, share / days, many / days, short, buys, led.worst, plan, daily)


def plain_value(mkt: Market, acc: Accounts, fee=FEE, slip=SLIP):
    """Closed form of plain DCA: (final value, contributed). Used by the resampled markets and to test the ledger."""
    end = np.minimum(acc.end, mkt.last_bar[acc.col])
    inv = np.where(mkt.month_start[:, None] & ~np.isnan(mkt.open), 1 / mkt.open, 0.0)
    cum = np.cumsum(inv, axis=0)
    units = (cum[end, acc.col] - cum[acc.start - 1, acc.col]) * MONTHLY / ((1 + fee) * (1 + slip))
    count = np.cumsum(mkt.month_start & True)
    return units * mkt.close[end, acc.col], MONTHLY * (count[end] - count[acc.start - 1])


def constant_cash_share(plain: Result, money_in, target):
    """c per account such that the mean share of cash of ConstantCash(c) equals `target`. `money_in`: [T, A] cumulative."""
    x = plain.daily
    lo, hi = np.zeros(x.shape[1]), np.ones(x.shape[1])
    for _ in range(50):
        c = (lo + hi) / 2
        with np.errstate(invalid="ignore"):
            share = np.nanmean(c * money_in / (c * money_in + (1 - c) * x), axis=0)
        lo, hi = np.where(share < target, c, lo), np.where(share < target, hi, c)
    return (lo + hi) / 2


def money_in(mkt: Market, acc: Accounts):
    """[T, A] contributions received up to and including day t (as if the account never ended)."""
    count = np.cumsum(mkt.month_start & True)
    return MONTHLY * np.maximum(count[:, None] - count[acc.start - 1][None, :], 0).astype(float)


def random_plan(plan, acc: Accounts, end, rng):
    """The same reserve shares, in the same order, on random distinct days of each account."""
    out = np.zeros_like(plan)
    for a in range(plan.shape[1]):
        f = plan[plan[:, a] > 0, a]
        if len(f):
            out[np.sort(rng.choice(np.arange(acc.start[a], end[a] + 1), len(f), replace=False)), a] = f
    return out
