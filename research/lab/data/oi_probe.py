"""AL-10 probe of public open-interest history; prints only, saves nothing. Sources whose terms allow it (OI_SOURCES.md):
the Binance Vision archive and OKX. A handful of requests with a pause between them: the recorders share the IP.

  python research/lab/data/oi_probe.py archive BTCUSDT [ETHUSDT ...] [--days 2025-06-15,2026-12-20]
  python research/lab/data/oi_probe.py okx BTC-USDT-SWAP [...] [--deep]
  python research/lab/data/oi_probe.py compare BTCUSDT [...] --day 2026-12-20      (reads pf_oi, read-only)
"""
import argparse
import csv
import io
import json
import sys
import time
import urllib.request
import xml.etree.ElementTree as ET
import zipfile
from datetime import date, datetime, timedelta, timezone
from pathlib import Path

ARCHIVE = "https://data.binance.vision/"
LISTING = "https://s3-ap-northeast-1.amazonaws.com/data.binance.vision"
OKX = "https://www.okx.com/api/v5/rubik/stat/contracts/open-interest-history"
PAUSE_S = 1.0
S3 = "{http://s3.amazonaws.com/doc/2006-03-01/}"
requests = 0


def fetch(url):
    global requests
    time.sleep(PAUSE_S)
    requests += 1
    with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "oi-probe"}), timeout=60) as r:
        return r.read()


def parse_listing(xml):
    """([(day, size, last_modified)] of the zip files of one S3 listing page, marker of the next page or None)."""
    root = ET.fromstring(xml)
    rows, last = [], None
    for c in root.findall(f"{S3}Contents"):
        last = c.findtext(f"{S3}Key")
        if last.endswith(".zip"):
            rows.append((date.fromisoformat(last[-14:-4]), int(c.findtext(f"{S3}Size")),
                         datetime.fromisoformat(c.findtext(f"{S3}LastModified").replace("Z", "+00:00"))))
    return rows, last if root.findtext(f"{S3}IsTruncated") == "true" else None


def parse_metrics(data):
    """[(utc time, open interest in coins, in USDT)] of a metrics CSV, oldest first (the files are not sorted)."""
    return sorted((datetime.fromisoformat(r["create_time"]).replace(tzinfo=timezone.utc), float(r["sum_open_interest"] or "nan"),
             float(r["sum_open_interest_value"] or "nan"))
            for r in csv.DictReader(io.StringIO(data.decode("utf-8-sig"))))


def day_rows(symbol, day):
    z = zipfile.ZipFile(io.BytesIO(fetch(f"{ARCHIVE}data/futures/um/daily/metrics/{symbol}/{symbol}-metrics-{day}.zip")))
    return parse_metrics(z.read(z.namelist()[0]))


def holes(times, day):
    """(5-minute marks 00:00 .. 23:55 of the day that are missing, rows off the grid, rows repeating a time)."""
    t0 = datetime(day.year, day.month, day.day, tzinfo=timezone.utc)
    want = {t0 + timedelta(minutes=5 * i) for i in range(288)}
    return len(want - set(times)), len(set(times) - want), len(times) - len(set(times))


def archive(symbols, days):
    for sym in symbols:
        files, marker = [], ""
        while marker is not None:
            page, marker = parse_listing(fetch(f"{LISTING}?prefix=data/futures/um/daily/metrics/{sym}/&marker={marker or ''}"))
            files += page
        have = [f[0] for f in files]
        first, last = min(have), max(have)
        missing = (last - first).days + 1 - len(set(have))
        late = [f for f in files if (f[2].date() - f[0]).days > 7]
        size = sum(f[1] for f in files if f[0] >= date(2024, 1, 1))
        print(f"{sym}: daily files {first} .. {last}, {len(files)} files, {missing} days missing, {size / 1e6:.1f} MB zipped"
              f" since 2024-01-01; {len(late)} written more than 7 days after their day"
              + (f" (days {min(late)[0]} .. {max(late)[0]}, written {min(f[2] for f in late):%Y-%m-%d} .."
                 f" {max(f[2] for f in late):%Y-%m-%d})" if late else ""))
        for d in [first + timedelta(days=1), *days]:
            if d not in set(have):
                print(f"  {d}: no file")
                continue
            rows = day_rows(sym, d)
            gone, off, twice = holes([r[0] for r in rows], d)
            zero = sum(not r[1] > 0 for r in rows)
            print(f"  {d}: {len(rows)} rows, {gone} of 288 five-minute marks missing, {off} off the grid, {twice} repeated,"
                  f" {zero} zero or empty; at {rows[0][0]:%H:%M} open interest {rows[0][1]:.0f} coins, {rows[0][2]:.3g} USDT")


def parse_okx(data):
    """[(utc time, contracts, coins, USD)] oldest first."""
    body = json.loads(data)
    if body.get("code") != "0":
        raise RuntimeError(f"OKX {body.get('code')}: {body.get('msg')}")
    return sorted((datetime.fromtimestamp(int(r[0]) / 1000, timezone.utc), float(r[1]), float(r[2]), float(r[3]))
                  for r in body["data"])


def okx_page(inst, period, end=None):
    q = f"?instId={inst}&period={period}&limit=100" + (f"&end={end}" if end else "")
    return parse_okx(fetch(OKX + q))


def okx(instruments, deep):
    for inst in instruments:
        rows, end = [], None
        while page := okx_page(inst, "1Dutc", end):
            rows = page + rows
            end = int(page[0][0].timestamp() * 1000)
        gaps = sum((b[0] - a[0]).days - 1 for a, b in zip(rows, rows[1:]))
        print(f"{inst} 1Dutc: {rows[0][0]:%Y-%m-%d} .. {rows[-1][0]:%Y-%m-%d}, {len(rows)} rows, {gaps} days missing;"
              f" last {rows[-1][1]:.0f} contracts = {rows[-1][2]:.0f} coins = {rows[-1][3]:.3g} USD")
        for period in ("1H", "5m") if deep else ():
            rows, end = [], None
            while page := okx_page(inst, period, end):
                rows = page + rows
                end = int(page[0][0].timestamp() * 1000)
                if len(rows) >= 2000:
                    break
            print(f"{inst} {period}: {rows[0][0]:%Y-%m-%d %H:%M} .. {rows[-1][0]:%Y-%m-%d %H:%M}, {len(rows)} rows")


def compare(symbols, day):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
    from lab.data import db  # noqa: PLC0415

    conn = db.connect()  # read only
    for sym in symbols:
        rows = day_rows(sym, day)
        ours = db.rows(conn, "SELECT ts, qty FROM pf_oi WHERE venue = 'binance_usdm' AND symbol = %s AND ts >= %s AND ts < %s"
                             " ORDER BY ts", (sym, rows[0][0] - timedelta(minutes=15), rows[-1][0] + timedelta(minutes=15)))
        if not ours:
            print(f"{sym} {day}: no pf_oi rows")
            continue
        for shift in (-5, 0, 5):  # which moment does create_time stand for
            diffs, i = [], 0
            for t, coins, _ in rows:
                at = t + timedelta(minutes=shift)
                while i + 1 < len(ours) and ours[i + 1][0] <= at:
                    i += 1
                if timedelta(0) <= at - ours[i][0] <= timedelta(seconds=60):
                    diffs.append((coins / float(ours[i][1]) - 1) * 1e4)
            a = sorted(abs(x) for x in diffs)
            print(f"{sym} {day} create_time{shift:+d} min: {len(a)} of {len(rows)} marks matched" + (
                f", |archive - pf_oi| median {a[len(a) // 2]:.1f} bps, 95th {a[int(len(a) * 0.95)]:.1f}, max {a[-1]:.1f},"
                f" mean signed {sum(diffs) / len(diffs):+.1f}" if a else ""))


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("what", choices=("archive", "okx", "compare"))
    ap.add_argument("symbols", nargs="+")
    ap.add_argument("--days", default="", help="archive: more sample days, comma separated")
    ap.add_argument("--day", type=date.fromisoformat, help="compare: the day")
    ap.add_argument("--deep", action="store_true", help="okx: also how far 1H and 5m go")
    a = ap.parse_args(argv)
    if a.what == "archive":
        archive(a.symbols, [date.fromisoformat(d) for d in a.days.split(",") if d])
    elif a.what == "okx":
        okx(a.symbols, a.deep)
    else:
        compare(a.symbols, a.day or ap.error("--day is needed"))
    print(f"({requests} requests)")


if __name__ == "__main__":
    main()
