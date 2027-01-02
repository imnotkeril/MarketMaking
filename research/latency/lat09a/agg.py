import sys,re,statistics as st
def load(f):
    d={}
    for l in open(f):
        m=re.match(r'tail (\S+) p50_ns=(\d+) p90_ns=(\d+) p99_ns=(\d+)',l)
        if m: d.setdefault(m[1],[]).append(tuple(map(int,m.group(2,3,4))))
    return d
fs=sys.argv[1:]; ds=[load(f) for f in fs]
print("case".ljust(32),*[f"{f[:-4]} p50/p99 (n)".ljust(24) for f in fs])
for c in ds[0]:
    row=[]
    for d in ds:
        r=d.get(c,[])
        row.append(f"{st.median(x[0] for x in r)/1000:8.2f}/{st.median(x[2] for x in r)/1000:7.2f}/{min(x[2] for x in r)/1000:7.2f} ({len(r)})".ljust(24))
    print(c.ljust(32),*row)
