import importlib.machinery
import importlib.util
import json
import os
import tempfile
import unittest
from io import StringIO
from contextlib import redirect_stdout, redirect_stderr

PATH = os.path.join(os.path.dirname(__file__), "..", "tuna-office-suite-lane")
loader = importlib.machinery.SourceFileLoader("lane", PATH)
spec = importlib.util.spec_from_loader("lane", loader)
lane = importlib.util.module_from_spec(spec)
loader.exec_module(lane)


def run(data, *extra):
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as f:
        json.dump(data, f)
    try:
        out = StringIO()
        with redirect_stdout(out):
            code = lane.main(["--results", f.name, *extra])
        return code, out.getvalue()
    finally:
        os.unlink(f.name)


class OfficeSuiteLane(unittest.TestCase):
    def test_absent_leg_is_not_run_not_pass(self):
        code, out = run({"legs": {"preinstall": {"status": "pass"}}})
        self.assertEqual(code, 0)
        self.assertIn("| `screencast` |", out)
        self.assertIn("not-run", out)

    def test_failure_fails(self):
        code, _ = run({"legs": {"portal-save": {"status": "fail"}}})
        self.assertEqual(code, 1)

    def test_require_all(self):
        legs = {k: {"status": "pass"} for k in lane.LEGS}
        self.assertEqual(run({"legs": legs}, "--require-all")[0], 0)
        legs["screencast"] = {"status": "blocked"}
        self.assertEqual(run({"legs": legs}, "--require-all")[0], 1)

    def test_rejects_malformed_input_cleanly(self):
        bad = [
            {"legs": {"nope": {"status": "pass"}}},
            {"legs": {"preinstall": {"status": "ok"}}},
            {"legs": {"preinstall": {"status": ["pass"]}}},
            {"legs": {"preinstall": "pass"}},
            {"legs": None},
            {},
            [],
        ]
        for data in bad:
            with self.subTest(data=data):
                with redirect_stderr(StringIO()):
                    self.assertEqual(run(data)[0], 2)

    def test_nothing_run_fails(self):
        with redirect_stderr(StringIO()):
            self.assertEqual(run({"legs": {}})[0], 1)

    def test_detail_cannot_break_table(self):
        _, out = run({"legs": {"preinstall": {"status": "fail", "detail": "a|b\nc"}}})
        self.assertIn("a\\|b c", out)
        row = [l for l in out.splitlines() if l.startswith("| `preinstall`")]
        self.assertEqual(len(row), 1)


if __name__ == "__main__":
    unittest.main()
