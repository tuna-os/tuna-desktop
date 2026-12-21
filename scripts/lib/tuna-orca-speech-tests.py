#!/usr/bin/env python3
"""tuna-orca-speech.py reads speech-dispatcher's log as the proof needs."""
import importlib.machinery
import importlib.util
import io
import re
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
_loader = importlib.machinery.SourceFileLoader("orca_speech", str(ROOT / "scripts/lib/tuna-orca-speech.py"))
_spec = importlib.util.spec_from_loader(_loader.name, _loader)
m = importlib.util.module_from_spec(_spec)
_loader.exec_module(m)

LOG = """=== panel
left control
Top Bar
frame
Activities
toggle button not pressed.
=== panel-next
Date and Time
menu.
=== panel
Top Bar
Activities
=== lock-type
\u25cf
\u25cf
"""


class Sections(unittest.TestCase):
    def test_a_step_is_the_lines_after_its_last_mark_up_to_the_next(self):
        self.assertEqual(m.section(LOG, "panel-next"), ["Date and Time", "menu."])
        self.assertEqual(m.section(LOG, "panel"), ["Top Bar", "Activities"])
        self.assertIsNone(m.section(LOG, "never-marked"))

    def test_expected_lines_match_exactly_and_in_order_around_other_speech(self):
        spoken = m.section(LOG.replace("=== panel\nTop Bar\nActivities\n", ""), "panel")
        self.assertIsNotNone(m.subsequence(spoken, ["Top Bar", "Activities", "toggle button not pressed."]))
        self.assertIsNone(m.subsequence(spoken, ["Activities", "Top Bar"]))
        self.assertIsNone(m.subsequence(spoken, ["Top"]))
        self.assertIsNone(m.subsequence(spoken, ["toggle button not pressed"]))

    def test_a_password_leaks_whole_or_letter_by_letter_but_bullets_do_not(self):
        self.assertEqual(m.leaks(["\u25cf", "\u25cf"], ["tunaspeak"]), [])
        self.assertEqual(m.leaks(["t", "\u25cf"], ["tunaspeak"]), ["t"])
        self.assertEqual(m.leaks(["password tunaspeak"], ["tunaspeak"]), ["password tunaspeak"])
        self.assertEqual(m.leaks(["return"], ["tunaspeak"]), [])

    def test_expect_waits_for_the_lines_and_reports_what_was_said(self):
        with tempfile.NamedTemporaryFile("w", suffix=".log", delete=False) as fh:
            fh.write(LOG)
        self.assertEqual(m.expect(fh.name, "lock-type", 0, ["\u25cf", "\u25cf"]), 0)
        self.assertEqual(m.expect(fh.name, "lock-type", 0, ["\u25cf", "\u25cf", "\u25cf"]), 1)
        Path(fh.name).unlink()


class ProofCommands(unittest.TestCase):
    """The commands scripts/tuna-orca-speech-proof runs, run as it runs them."""

    def run_helper(self, command, *args):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "spoken.log"
            path.write_text(LOG, encoding="utf-8")
            done = subprocess.run(
                [sys.executable, ROOT / "scripts/lib/tuna-orca-speech.py", command, path, *args],
                capture_output=True, encoding="utf-8")
        return done.returncode, done.stdout

    def test_expect_never_and_count_keep_their_status_and_output(self):
        self.assertEqual(self.run_helper("expect", "panel-next", "0", "Date and Time", "menu."),
                         (0, "Date and Time\nmenu.\n"))
        self.assertEqual(self.run_helper("expect", "panel-next", "0", "Beta"), (1, ""))
        self.assertEqual(self.run_helper("never", "lock-type", "tunaspeak")[0], 0)
        self.assertEqual(self.run_helper("never", "panel-next", "Date")[0], 1)
        self.assertEqual(self.run_helper("count", "lock-type", "●"), (0, "2\n"))


class ProofFailure(unittest.TestCase):
    """A failed gate names itself and its cause on the check run."""

    def annotations(self, actions):
        source = (ROOT / "scripts/tuna-orca-speech-proof").read_text()
        function = re.search(r"^fail\(\) \{\n.*?^\}\n", source, re.M | re.S).group(0)
        with tempfile.TemporaryDirectory() as tmp:
            script = ("snapshot_state() { :; }\n"
                      f"ASSERTIONS={tmp}/assertions.txt LOG={tmp}/nested.log\n"
                      f"CSTATE={tmp}/state.json ARTIFACTS={tmp}\n"
                      ': >"$LOG"\n' + function + 'fail G-FAKE "50% said\nfake"\n')
            done = subprocess.run(["sh", "-eu", "-c", script], capture_output=True,
                                  encoding="utf-8", env={"PATH": "/usr/bin:/bin", "GITHUB_ACTIONS": actions})
        self.assertEqual(done.returncode, 1)
        return [line for line in done.stderr.splitlines() if line.startswith("::")]

    def test_a_failed_gate_is_an_error_annotation_in_actions_only(self):
        self.assertEqual(self.annotations("true"), ["::error title=orca-speech G-FAKE::50%25 said fake"])
        self.assertEqual(self.annotations(""), [])


class Report(unittest.TestCase):
    """`report` shows a whole recording and fails when it is incomplete."""

    def report(self, log, *steps):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "spoken.log"
            path.write_text(log, encoding="utf-8")
            out, err = io.StringIO(), io.StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                status = m.main(["tuna-orca-speech.py", "report", str(path), *steps])
        return status, out.getvalue(), err.getvalue()

    def test_a_complete_log_prints_every_step_in_order_verbatim(self):
        status, out, err = self.report(
            "Screen reader on.\n=== one\n  Alpha \n::beta\n=== two\nGamma\n", "one", "two")
        self.assertEqual(status, 0)
        self.assertEqual(out, "(before the first step)\nScreen reader on.\n"
                              "=== one\n  Alpha \n::beta\n=== two\nGamma\n")
        self.assertEqual(err, "")

    def test_one_silent_step_is_allowed_and_shown(self):
        status, out, err = self.report("=== one\nAlpha\n=== two\n", "one", "two")
        self.assertEqual(status, 0)
        self.assertEqual(out, "=== one\nAlpha\n=== two\n(silent)\n")
        self.assertEqual(err, "")

    def test_a_missing_marker_fails_and_the_rest_is_still_printed(self):
        status, out, err = self.report("=== one\nAlpha\n=== three\nGamma\n", "one", "two", "three")
        self.assertEqual(status, 1)
        self.assertEqual(out, "=== one\nAlpha\n=== two\n(missing)\n=== three\nGamma\n")
        self.assertIn("two", err)
        self.assertNotIn("three", err)

    def test_an_all_silent_log_fails_whatever_was_said_before_the_first_step(self):
        status, out, err = self.report("Screen reader on.\n=== one\n=== two\n \n", "one", "two")
        self.assertEqual(status, 1)
        self.assertIn("=== one\n(silent)\n", out)
        self.assertIn("nothing", err)

    def test_an_absent_log_fails(self):
        status, _, err = self.report("", "one")
        self.assertEqual(status, 1)
        self.assertIn("one", err)


class GnomeReferenceRecorder(unittest.TestCase):
    """tests/gnome-reference/orca.js writes marks section() reads."""

    def steps(self):
        source = (ROOT / "tests/gnome-reference/orca.js").read_text()
        return re.findall(r"await step\('([^']+)'", source)

    def test_every_step_orca_js_emits_parses_as_a_section(self):
        steps = self.steps()
        self.assertEqual(len(steps), len(set(steps)))
        for required in ("overview", "dash-first", "app-grid", "calendar", "group-switcher"):
            self.assertIn(required, steps)
        # The recorder's format: a mark line, then speech-dispatcher's lines.
        log = "".join(f"=== {name}\nspoken {name}\n" for name in steps)
        for name in steps:
            self.assertEqual(m.section(log, name), [f"spoken {name}"])

    def test_the_runner_reports_exactly_the_steps_orca_js_emits(self):
        source = (ROOT / "scripts/tuna-gnome-reference").read_text()
        listed = re.search(r"^ORCA_STEPS=\(([^)]*)\)", source, re.M)
        self.assertIsNotNone(listed)
        self.assertEqual(listed.group(1).split(), self.steps())

    def test_a_step_with_no_speech_is_an_empty_section_not_missing(self):
        steps = self.steps()
        log = "".join(f"=== {name}\n" for name in steps)
        for name in steps:
            self.assertEqual(m.section(log, name), [])


if __name__ == "__main__":
    unittest.main()
