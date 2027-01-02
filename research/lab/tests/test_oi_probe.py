"""AL-10: parsers of the open-interest probe, on short answers in the shape of the real ones (values invented: the sources'
terms do not allow publishing their data)."""
from datetime import date

import pytest

from lab.data import oi_probe as p

LISTING = b"""<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
<IsTruncated>true</IsTruncated>
<Contents><Key>data/futures/um/daily/metrics/AAAUSDT/AAAUSDT-metrics-2024-03-01.zip</Key>
<LastModified>2024-03-02T06:00:00.000Z</LastModified><Size>1000</Size></Contents>
<Contents><Key>data/futures/um/daily/metrics/AAAUSDT/AAAUSDT-metrics-2024-03-01.zip.CHECKSUM</Key>
<LastModified>2024-03-02T06:00:00.000Z</LastModified><Size>90</Size></Contents></ListBucketResult>"""
CSV = (b"create_time,symbol,sum_open_interest,sum_open_interest_value,count_toptrader_long_short_ratio\n"
       b"2024-03-01 00:05:00,AAAUSDT,100.5,2000.0,1.1\n2024-03-01 00:15:00,AAAUSDT,,,1.2\n")


def test_listing_page_gives_the_zip_days_and_the_next_marker():
    rows, marker = p.parse_listing(LISTING)
    assert [(d, size) for d, size, _ in rows] == [(date(2024, 3, 1), 1000)] and marker.endswith(".CHECKSUM")
    assert p.parse_listing(LISTING.replace(b">true<", b">false<"))[1] is None


def test_metrics_rows_and_holes():
    rows = p.parse_metrics(CSV)
    assert rows[0][1:] == (100.5, 2000.0) and rows[0][0].isoformat() == "2024-03-01T00:05:00+00:00"
    assert rows[1][1] != rows[1][1]  # empty cell, not zero
    assert p.holes([r[0] for r in rows], date(2024, 3, 1)) == (286, 0, 0)


def test_okx_answer_oldest_first_and_an_error_raises():
    rows = p.parse_okx(b'{"code":"0","msg":"","data":[["1709337600000","20","2","90"],["1709251200000","10","1","50"]]}')
    assert [r[1] for r in rows] == [10.0, 20.0] and rows[0][0].isoformat() == "2024-03-01T00:00:00+00:00"
    with pytest.raises(RuntimeError, match="50011"):
        p.parse_okx(b'{"code":"50011","msg":"Too Many Requests","data":[]}')
