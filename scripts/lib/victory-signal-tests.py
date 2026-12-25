#!/usr/bin/env python3
"""Self-test for scripts/victory-signal.py: ledger parsing, gap search, end-to-end signal."""
import importlib.machinery
import importlib.util
import json
import os
import re
import stat
import tempfile
from contextlib import contextmanager
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "victory-signal.py"
loader = importlib.machinery.SourceFileLoader("victory_signal", str(SCRIPT))
spec = importlib.util.spec_from_loader(loader.name, loader)
V = importlib.util.module_from_spec(spec)
loader.exec_module(V)

LEDGER_FIXTURE = {
    "P-SH-01": "pass", "P-SH-02": "pass", "P-SH-03": "pass (nested)", "P-IN-01": "partial",
    "P-CA-01": "missing", "P-PF-01": "deviation", "P-A11Y-01": "untested",
}


def write_ledger(directory, statuses):
    """One docs/parity row file per ID."""
    directory.mkdir(parents=True, exist_ok=True)
    for ident, status in statuses.items():
        (directory / f"{ident}.md").write_text(
            f"# {ident}\n\n**Behavior:** b\n\n**Status:** {status}\n\n**Owner:** —\n\n**Tests:**\n\n**Evidence:**\n\ne\n")


@contextmanager
def temp_script(body):
    with tempfile.TemporaryDirectory() as bindir:
        gh = Path(bindir) / "gh"
        gh.write_text(body)
        gh.chmod(gh.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        old_path = os.environ.get("PATH", "")
        os.environ["PATH"] = bindir + os.pathsep + old_path
        try:
            yield bindir
        finally:
            os.environ["PATH"] = old_path


def test_ledger_counts_parses_statuses_and_ignores_noise():
    with tempfile.TemporaryDirectory() as tmp:
        ledger = Path(tmp) / "parity"
        write_ledger(ledger, LEDGER_FIXTURE)
        (ledger / "notes.txt").write_text("**Status:** pass\n")
        counts, note = V.ledger_counts(str(ledger))
    assert counts == {
        "pass": 2, "pass (nested)": 1, "partial": 1, "missing": 1, "deviation": 1, "untested": 1,
    }, counts
    assert note == "", note


def test_ledger_counts_empty_input_reports_note():
    with tempfile.TemporaryDirectory() as tmp:
        counts, note = V.ledger_counts(tmp)
    assert sum(counts.values()) == 0, counts
    assert note == "no ledger rows parsed", note


def test_ledger_counts_missing_file_returns_note_not_crash():
    counts, note = V.ledger_counts("/nonexistent-dir/parity")
    assert sum(counts.values()) == 0, counts
    assert note, "expected a note explaining the missing ledger"


def test_open_gaps_parses_gh_count_and_survives_failure():
    with temp_script("#!/bin/sh\necho 3\n"):
        gaps, note = V.open_gaps()
    assert gaps == 3, gaps
    assert note == "", note
    with temp_script("#!/bin/sh\nexit 1\n"):
        gaps, note = V.open_gaps()
    assert gaps == -1, gaps
    assert note, "expected a note when gh fails"


def test_main_end_to_end_writes_signal():
    with tempfile.TemporaryDirectory() as root:
        write_ledger(Path(root) / "docs/parity", LEDGER_FIXTURE)
        with tempfile.TemporaryDirectory() as cwd, temp_script("#!/bin/sh\necho 2\n"):
            old_root = os.environ.get("VICTORY_ROOT")
            old_cwd = os.getcwd()
            os.environ["VICTORY_ROOT"] = root
            os.chdir(cwd)
            try:
                assert V.main() == 0
                signal = json.loads((Path(cwd) / "victory-signal.json").read_text())
            finally:
                os.chdir(old_cwd)
                if old_root is None:
                    os.environ.pop("VICTORY_ROOT", None)
                else:
                    os.environ["VICTORY_ROOT"] = old_root
    assert signal["ledger"]["rows"] == {
        "pass": 2, "pass (nested)": 1, "partial": 1, "missing": 1, "deviation": 1, "untested": 1,
    }, signal["ledger"]
    assert signal["ledger"]["pass_fraction"] == 2 / 7, signal["ledger"]
    assert signal["gaps"]["open"] == 2, signal["gaps"]
    assert signal["perf"]["status"] == "pending", signal["perf"]
    assert signal["image"]["status"] == "pending", signal["image"]
    assert signal["generated"], "expected a generated timestamp"


def test_ledger_regression_visibly_breaks_signal():
    with tempfile.TemporaryDirectory() as root:
        write_ledger(Path(root) / "docs/parity", {"P-SH-01": "missing"})
        with tempfile.TemporaryDirectory() as cwd, temp_script("#!/bin/sh\necho 5\n"):
            old_root = os.environ.get("VICTORY_ROOT")
            old_cwd = os.getcwd()
            os.environ["VICTORY_ROOT"] = root
            os.chdir(cwd)
            try:
                assert V.main() == 0
                signal = json.loads((Path(cwd) / "victory-signal.json").read_text())
            finally:
                os.chdir(old_cwd)
                if old_root is None:
                    os.environ.pop("VICTORY_ROOT", None)
                else:
                    os.environ["VICTORY_ROOT"] = old_root
    assert signal["ledger"]["pass_fraction"] == 0.0, signal["ledger"]
    assert signal["ledger"]["rows"]["missing"] == 1, signal["ledger"]
    assert signal["gaps"]["open"] == 5, signal["gaps"]


def test_real_ledger_rows_all_have_a_counted_status():
    # Every ledger row (ID like P-OV-01) must land in a counted status, so
    # a new status word cannot silently shrink the signal's denominator.
    ledger = SCRIPT.parents[1] / "docs" / "parity"
    rows = [re.search(r"^\*\*Status:\*\* (.*)$", path.read_text(encoding="utf-8"), re.M).group(1)
            for path in ledger.glob("P-*.md")]
    counts, note = V.ledger_counts(str(ledger))
    assert note == "", note
    assert rows, "expected ledger rows in docs/parity"
    uncounted = sorted({status for status in rows if status not in V.STATUSES})
    assert not uncounted, f"ledger statuses not counted: {uncounted}"
    assert sum(counts.values()) == len(rows), (counts, len(rows))


TESTS = [
    test_ledger_counts_parses_statuses_and_ignores_noise,
    test_ledger_counts_empty_input_reports_note,
    test_ledger_counts_missing_file_returns_note_not_crash,
    test_open_gaps_parses_gh_count_and_survives_failure,
    test_main_end_to_end_writes_signal,
    test_ledger_regression_visibly_breaks_signal,
    test_real_ledger_rows_all_have_a_counted_status,
]


if __name__ == "__main__":
    failed = 0
    for test in TESTS:
        try:
            test()
        except AssertionError as exc:
            failed += 1
            print(f"FAIL {test.__name__}: {exc}")
        else:
            print(f"ok {test.__name__}")
    print(f"{len(TESTS) - failed}/{len(TESTS)} passed")
    raise SystemExit(1 if failed else 0)
