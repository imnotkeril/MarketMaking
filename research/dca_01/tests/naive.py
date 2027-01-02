"""Second calculation of plain DCA, P and N1 (as written), one account at a time in plain Python.

It shares no signal, ledger or strategy code with `signals.py` / `engine.py`; tests compare the two on synthetic prices.
On the real bars (needs LAB_DATA_DSN):  python -m dca_01.tests.naive
"""
# ruff: noqa: E501, E701, E702, E731
import numpy as np
import pandas as pd


def falls(close):
    """% from the all-time high, column by column."""
    dd = np.full(close.shape, np.nan)
    for j in range(close.shape[1]):
        top = 0
        for i in range(len(close)):
            c = close[i, j]
            if c == c:
                top = max(top, c)
                dd[i, j] = 100 * (c / top - 1)
    return dd


def final_value(m, d0, dd, j, s, e, kind):
    """Value at the close of day e of the account in column j that starts on day s; kind: plain, P or N1."""
    o,c=m.open[:,j],m.close[:,j]; q=dip=ma=idle=paid=0.; used=set(); zu=False; zd=None; last=None
    buy=lambda usd,p: usd/1.001/(p*1.001)
    vol=[np.nan]*len(c)
    for i in range(30,len(c)): vol[i]=np.std([c[k]/c[k-1]-1 for k in range(i-29,i+1)],ddof=1)
    vol=np.array(vol)
    for i in range(s,e+1):
        y=i-1; h=c[y-199:y+1]; z=(c[y]-h.mean())/h.std(ddof=1) if not np.isnan(h).any() else 0
        p=vol[:y+1]; p=p[~np.isnan(p)]; rank=100*np.mean(p<=vol[y]) if len(p)>=60 else np.nan
        if d0[i].day==1:
            paid+=1000
            if kind=="plain": sp=(1,0,0,0)
            elif kind=="P": sp=(.7,.15,.1,.05)
            else:
                rk=50 if rank!=rank else rank
                sp=(.8,.1,.1,0) if rk>=80 and dd[y,j]<=-20 else (.6,.2,.2,0) if rk>=60 or dd[y,j]<=-15 else (.55,.3,.15,0)
            q+=buy(1000*sp[0],o[i]); dip+=1000*sp[1]; ma+=1000*sp[2]; idle+=1000*sp[3]
        f=dd[y,j]
        if kind=="P":
            for lim,sh in ((-40,.5),(-30,.4),(-20,.25),(-10,.15)):
                if f<=lim and lim not in used: q+=buy(dip*sh,o[i]); dip*=1-sh; used.add(lim); break
            if f>-5: used=set()
            if z<=-1.5 and not zu: q+=buy(ma*.1,o[i]); ma*=.9; zu=True; zd=i
            if zd is not None and i-zd>30 or z>-1: zu=False
        if kind=="N1":
            ch=[c[k]/c[k-1]-1 for k in range(y-13,y+1)]; up=sum(x for x in np.diff(c[y-14:y+1]) if x>0); dn=-sum(x for x in np.diff(c[y-14:y+1]) if x<0)
            rsi=100-100/(1+up/dn) if dn else 100
            v=100*np.mean(ch[-10:]); sc=0
            if rank==rank: sc=sum(10*(f<=l) for l in (-10,-20,-30,-40))+(20 if rsi<20 else 15 if rsi<30 else 10 if rsi<40 else 0)+(20 if z<=-2.5 else 15 if z<=-2 else 10 if z<=-1.5 else 0)+(20 if rank>=95 else 15 if rank>=85 else 10 if rank>=75 else 0)
            vm=2.5 if v<-3 and f<-20 else 1.75 if v<-2 and f<-15 else 1.25 if v<-1 and f<-10 else 1 if v<-.5 else .5
            rev=min(c[y-2:y+1])>min(c[y-5:y-2])*1.001 or ch[-1]>.02
            live=[x for x in dd[y] if x==x]; a=np.mean(live); rr=np.mean([x<-10 for x in live])
            st=3 if a<-30 and rr>.8 else 2.5 if a<-20 and rr>.7 else 2 if a<-15 and rr>.6 else 1.5 if a<-10 and rr>.5 else 1
            av=dip+ma
            if f<=-5 and vm>=.75 and (sc>=80 or sc>=40 and rev) and (last is None or i-last[0]>=30 or f-last[1]<-10) and av>0:
                amt=min(min(300*(3 if sc>=80 else 2 if sc>=60 else 1),av)*vm*st,av); q+=buy(amt,o[i]); x=min(amt,dip); dip-=x; ma-=amt-x; last=(i,f)
    return q*c[e]+dip+ma+idle


def compare(m, days, cases):
    """Prints both final values of each (name, column, first day, last day); returns the largest difference."""
    from dca_01 import engine as E
    from dca_01 import signals as S
    ind, dd, worst = S.indicators(m.close, m.close.shape[1]), falls(m.close), 0.0
    for name, j, s, e in cases:
        acc = E.Accounts(*(np.array([x]) for x in (j, s, e)))
        for kind, st in (("plain", E.Plain()), ("P", E.P(ind)), ("N1", E.Smart(S.n1(ind)))):
            x, y = final_value(m, days, dd, j, s, e, kind), E.simulate(m, acc, st).value[0]
            worst = max(worst, abs(x - y))
            print(name, days[s].date(), kind, round(x, 2), round(y, 2))
    return worst


if __name__ == "__main__":
    from dca_01 import data
    mkt, days_, syms, *_ = data.load()
    days_ = days_.tz_localize(None)
    at = {d: i for i, d in enumerate(days_)}
    periods = (("2019-01-01", "2020-12-31"), ("2022-01-01", "2023-12-31"), ("2024-12-01", "2026-11-30"))
    todo = [(c, syms.index(c), at[pd.Timestamp(a)], at[pd.Timestamp(b)])
            for c in ("BTCUSDT", "ETHUSDT", "IOTAUSDT", "BNBUSDT") for a, b in periods]
    print("largest difference, USDT:", compare(mkt, days_, todo))
