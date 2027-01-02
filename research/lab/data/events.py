"""US macro release calendar (`events.csv`, INT-P13): when a number became public, in UTC, with the issuer's page.

Rows: `event` (fomc = rate decision of the Fed, cpi = consumer prices, nfp = jobs report), `release_utc`, `release_local` (New
York wall time as printed on the release), `source` (page of the issuer that prints it), `checked` (day it was read), `note`.
Only releases that took place are listed, at the time printed on the release itself. How the rows were collected and what is
missing: `lab/DATA.md` is about recorded data, so it is said here:
- fomc: the 24 scheduled decisions of 2024-01 to 2026-12, press release "For release at 2:00 p.m.". The statement of
  2025-08-22 on the policy framework is no rate decision and is left out.
- cpi, nfp: archive pages of the BLS, "embargoed until 8:30 a.m. (ET)". After the shutdown of autumn 2025 the reports for
  September came late (nfp 2025-11-20, cpi 2025-10-24) and there is none for October 2025 on its own.

The time is the official one to the minute; the second in which a page went online is not known.

A setup that uses the calendar pins it: `load(sha256)` refuses a file with another hash (line ends normalised).
"""
from __future__ import annotations

import hashlib
import io
from pathlib import Path

import pandas as pd

PATH = Path(__file__).with_name("events.csv")
EVENTS = ("fomc", "cpi", "nfp")
COLUMNS = ["event", "release_utc", "release_local", "source", "checked", "note"]
ZONE = "America/New_York"


def content(path: Path = PATH) -> bytes:
    return path.read_bytes().replace(b"\r\n", b"\n")


def sha256(path: Path = PATH) -> str:
    return hashlib.sha256(content(path)).hexdigest()


def load(expected_sha: str, path: Path = PATH) -> pd.DataFrame:
    """The calendar sorted by release time, `release_utc` as aware UTC. Any doubt about a row is an error."""
    blob = content(path)
    got = hashlib.sha256(blob).hexdigest()
    if got != expected_sha:
        raise ValueError(f"{path.name}: sha256 {got}, pinned {expected_sha}: another calendar needs another version")
    df = pd.read_csv(io.BytesIO(blob), dtype=str, keep_default_na=False)
    if list(df.columns) != COLUMNS:
        raise ValueError(f"{path.name}: columns {list(df.columns)}, expected {COLUMNS}")
    if not df["event"].isin(EVENTS).all() or not df["source"].str.startswith("https://").all():
        raise ValueError(f"{path.name}: unknown event or a row without a source")
    utc = pd.to_datetime(df["release_utc"], format="%Y-%m-%dT%H:%M:%SZ", utc=True).astype("datetime64[ns, UTC]")
    local = pd.to_datetime(df["release_local"], format="%Y-%m-%d %H:%M").dt.tz_localize(ZONE).dt.tz_convert("UTC")
    if (utc != local).any():
        raise ValueError(f"{path.name}: release_utc is not release_local in {ZONE}: {df[utc != local]['release_local'].tolist()}")
    if df.assign(release_utc=utc).duplicated(["event", "release_utc"]).any():
        raise ValueError(f"{path.name}: a release is listed twice")
    return df.assign(release_utc=utc).sort_values(["release_utc", "event"]).reset_index(drop=True)
