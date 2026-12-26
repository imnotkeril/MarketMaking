"""The aggregation scripts of the migrated studies give the same tables as before they used research/common.

Each test stages the synthetic fixture of a study (fixtures/studies/<study>), runs the script's main with the fixture as its
`out/`, and compares stdout and every written file with `fixtures/golden/`, captured from the unmodified scripts (commit
de89c12). Markdown and text must be identical; json is compared number by number (1e-9).
"""
import pytest

from common.tests.study_helpers import golden, json_close, load_script, read, stage


def test_perps_mm_verdict(tmp_path, capsys):
    root = stage("perps_mm", tmp_path / "perps_mm") / "out" / "main"
    mod = load_script("perps_verdict", "perps_mm/verdict.py")
    assert mod.main(root) == 0
    assert capsys.readouterr().out.replace("\r\n", "\n") == golden("perps_mm/stdout.txt")
    for f in ("verdict.md", "summary.md"):
        assert read(root / f) == golden(f"perps_mm/{f}")
    json_close(read(root / "verdict.json"), golden("perps_mm/verdict.json"))


def test_perps_mm_tiers_are_the_config_values():
    mod = load_script("perps_verdict2", "perps_mm/verdict.py")
    assert mod.TIERS == {
        "binance_usdm": [("retail", 2.0, None, ""), ("vip3", 1.2, 5e7, "100 BNB held"), ("vip9", 0.0, 2.5e10, "5,500 BNB held"),
                         ("sweep -0.5", -0.5, None, "what-if"), ("sweep -1.0", -1.0, None, "what-if"), ("sweep -2.0", -2.0, None, "what-if")],
        "bybit_linear": [("retail", 2.0, None, ""), ("pro1", 0.0, 1e8, "API volume > 20 %"), ("mm1", -0.2, None, "maker share >= 0.03 % (what-if)"),
                         ("mm3", -0.5, None, "maker share >= 1 % (what-if)"), ("sweep -1.0", -1.0, None, "what-if"), ("sweep -2.0", -2.0, None, "what-if")],
        "okx_swap": [("retail", 2.0, None, ""), ("vip8", -1.0, 1e9, ""), ("sweep -2.0", -2.0, None, "what-if")]}


def test_big_account_verdict(tmp_path, capsys):
    out = stage("big_account", tmp_path / "big_account") / "out"
    mod = load_script("big_verdict", "big_account/verdict.py")
    assert mod.main(out) == 0
    assert capsys.readouterr().out.replace("\r\n", "\n") == golden("big_account/verdict_stdout.txt")
    assert read(out / "verdict.md") == golden("big_account/verdict.md")
    json_close(read(out / "verdict.json"), golden("big_account/verdict.json"))


def test_big_account_tiers_are_the_config_values():
    mod = load_script("big_verdict2", "big_account/verdict.py")
    assert mod.TIERS == {
        "binance": [("retail_bnb", 7.5, None, "fees paid in BNB"), ("vip9", 1.1, 4e9, "5,500 BNB held"),
                    ("lp (rate not read)", None, None, "Spot LP: weekly maker share >= 0.05 %")],
        "coinbase": [("retail", 25.0, None, ""), ("retail_intl", 9.0, None, "account outside US/EU")],
        "kraken": [("retail", 40.0, None, ""), ("t3", 22.0, 1e4, "")]}


@pytest.mark.parametrize("cells_dir", ["capacity", "capacity2"])
def test_big_account_capacity_agg(tmp_path, capsys, cells_dir):
    out = stage("big_account", tmp_path / "big_account") / "out" / cells_dir
    mod = load_script(f"capacity_agg_{cells_dir}", "big_account/impact/capacity_agg.py")
    assert mod.main(out) == 0
    assert capsys.readouterr().out.replace("\r\n", "\n").startswith(golden(f"big_account/capacity_{cells_dir}_stdout.txt").split("\n")[0])
    assert read(out / "capacity.md") == golden(f"big_account/{cells_dir}_capacity.md")
    json_close(read(out / "capacity.json"), golden(f"big_account/{cells_dir}_capacity.json"))


def test_mm_pro_agg(tmp_path, capsys):
    root = stage("mm_pro", tmp_path / "mm_pro")
    mod = load_script("mm_pro_agg", "big_account/mm_pro/agg.py")
    mod.main(["--out", str(root / "out"), "--md", str(root / "all.md")])
    assert capsys.readouterr().out.replace("\r\n", "\n") == golden("mm_pro/all_stdout.txt")
    assert read(root / "all.md") == golden("mm_pro/all.md")
    mod.main(["--out", str(root / "out"), "--pair", "eth", "--horizon", "1", "--base", "toxkeep"])
    assert capsys.readouterr().out.replace("\r\n", "\n") == golden("mm_pro/eth_stdout.txt")


def test_quoting_q01_agg(tmp_path, capsys):
    root = stage("quoting_q01", tmp_path / "quoting_q01")
    mod = load_script("q01_agg", "quoting_q01/agg.py")
    mod.main([], root)
    assert capsys.readouterr().out.replace("\r\n", "\n") == golden("quoting_q01/stdout.txt")
    assert read(root / "out/dev/agg_10000.md") == golden("quoting_q01/agg_10000.md")
    mod.main(["dev", "10000", "wide"], root)
    assert capsys.readouterr().out.replace("\r\n", "\n") == golden("quoting_q01/stdout_wide.txt")


def test_mexc_mm_agg(tmp_path, capsys):
    root = stage("mexc_mm", tmp_path / "mexc_mm")
    mod = load_script("mexc_agg", "mexc_mm/agg.py")
    assert mod.main(root / "out", root / "windows.txt") == 0
    assert capsys.readouterr().out.replace("\r\n", "\n") == golden("mexc_mm/stdout.txt")
    assert read(root / "out/summary.md") == golden("mexc_mm/summary.md")
    json_close(read(root / "out/summary.json"), golden("mexc_mm/summary.json"))


def test_lead_01_agg3(tmp_path, capsys):
    root = stage("lead_01", tmp_path / "lead_01")
    mod = load_script("lead_agg3", "lead_01/agg3.py")
    mod.main(root / "out")
    assert capsys.readouterr().out.replace("\r\n", "\n") == golden("lead_01/agg3_stdout.txt")
    assert read(root / "out/step3.md") == golden("lead_01/step3.md")
    json_close(read(root / "out/step3.json"), golden("lead_01/step3.json"))


def test_lead_01_hours(tmp_path, capsys):
    root = stage("lead_01", tmp_path / "lead_01")
    mod = load_script("lead_hours", "lead_01/hours.py")
    mod.main(["bin", "d07b", "2026-12-07T08:00:00Z", "2026-12-07T11:00:00Z"], root / "out")
    assert capsys.readouterr().out.replace("\r\n", "\n") == golden("lead_01/hours_stdout.txt")


def test_script_runs_as_a_cli_without_pythonpath(tmp_path):
    """`python research/big_account/mm_pro/agg.py ...` finds `common` by itself (path bootstrap), as the studies are run by hand."""
    import os
    import subprocess
    import sys

    from common.tests.study_helpers import RESEARCH
    root = stage("mm_pro", tmp_path / "mm_pro")
    env = {k: v for k, v in os.environ.items() if k != "PYTHONPATH"}
    p = subprocess.run([sys.executable, str(RESEARCH / "big_account/mm_pro/agg.py"), "--out", str(root / "out")], cwd=tmp_path, env=env,
                       capture_output=True, text=True, check=True)
    assert p.stdout.replace("\r\n", "\n") == golden("mm_pro/all_stdout.txt")
