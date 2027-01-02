"""Test setup for `research/common`: puts `research/` on the path (so `import common` works from any cwd).

No database is touched: loaders are tested with fake connections, study aggregations with the synthetic fixtures under
`fixtures/studies/` against the outputs the scripts produced before CODE-03 (`fixtures/golden/`).
"""
import sys
from pathlib import Path

import pytest

RESEARCH = Path(__file__).resolve().parents[2]
FIXTURES = Path(__file__).resolve().parent / "fixtures"
if str(RESEARCH) not in sys.path:
    sys.path.insert(0, str(RESEARCH))


@pytest.fixture
def fixtures() -> Path:
    return FIXTURES
