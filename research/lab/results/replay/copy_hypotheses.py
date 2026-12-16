"""F4-12 helper: copy the registered lab_hypotheses rows from the live DB (SELECT only) into the scratch DB (LAB_DSN)."""
import os
import sys

import psycopg2
from psycopg2.extras import Json

sys.path.insert(0, "research")
from lab.data.db import connect as data_connect  # noqa: E402

src = data_connect()  # read-only session
cur = src.cursor()
cur.execute("SELECT * FROM lab_hypotheses ORDER BY id, version")
cols = [d[0] for d in cur.description]
rows = cur.fetchall()
dst = psycopg2.connect(os.environ["LAB_DSN"])
assert "5439" in os.environ["LAB_DSN"], "LAB_DSN must be the scratch DB"
with dst, dst.cursor() as c:
    for r in rows:
        r = [Json(v) if isinstance(v, (dict, list)) else v for v in r]
        c.execute(f"INSERT INTO lab_hypotheses ({','.join(cols)}) VALUES ({','.join(['%s'] * len(cols))}) ON CONFLICT DO NOTHING", r)
print(len(rows), "rows copied")
