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


class WeekLater(unittest.TestCase):
    """`week-later` reads the calendar's full-date labels a step apart."""

    def week_later(self, first, second):
        log = "\n".join(["=== day", *first, "=== week", *second]) + "\n"
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "spoken.log"
            path.write_text(log, encoding="utf-8")
            out, err = io.StringIO(), io.StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                status = m.main(["tuna-orca-speech.py", "week-later", str(path), "day", "week"])
        return status, out.getvalue(), err.getvalue()

    def test_seven_days_later_passes_and_prints_both_dates(self):
        self.assertEqual(
            self.week_later(["tab", "Sunday, December 6 2026", "button."],
                            ["down", "Sunday, December 13 2026", "button."]),
            (0, "Sunday, December 6 2026\nSunday, December 13 2026\n", ""))

    def test_a_month_or_year_boundary_passes(self):
        for first, second in (("Sunday, November 29 2026", "Sunday, December 6 2026"),
                              ("Sunday, December 27 2026", "Sunday, January 3 2027"),
                              ("Tuesday, February 22 2028", "Tuesday, February 29 2028")):
            self.assertEqual(self.week_later([first], [second])[0], 0, f"{first} to {second}")

    def test_any_other_interval_fails(self):
        for second in ("Sunday, December 6 2026", "Monday, December 7 2026",
                       "Sunday, November 29 2026", "Sunday, December 20 2026"):
            status, out, err = self.week_later(["Sunday, December 6 2026"], [second])
            self.assertEqual((status, out), (1, ""), second)
            self.assertIn(second, err)

    def test_a_step_without_a_date_fails_and_reports_what_was_said(self):
        day = "Sunday, December 6 2026"
        # GNOME's own "06 button", a wrong weekday and an impossible date are
        # not the label calendar.rs sets.
        for other in ([], ["06", "button."], ["Monday, December 6 2026"],
                      ["Sunday, December 06 2026"], ["Sunday, December 32 2026"]):
            for steps, name in (((other, [day]), "day"), (([day], other), "week")):
                status, out, err = self.week_later(*steps)
                self.assertEqual((status, out), (1, ""), other)
                self.assertIn(f"'{name}'", err)
                for line in other:
                    self.assertIn(line, err)

    def test_two_distinct_dates_in_a_step_fail_but_a_repeat_does_not(self):
        first, second = "Sunday, December 6 2026", "Sunday, December 13 2026"
        self.assertEqual(self.week_later([first, first], [second])[0], 0)
        self.assertEqual(self.week_later([first, second], [second])[0], 1)
        self.assertEqual(self.week_later([first], [first, second])[0], 1)

    def test_a_missing_marker_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "spoken.log"
            path.write_text("=== day\nSunday, December 6 2026\n", encoding="utf-8")
            err = io.StringIO()
            with redirect_stderr(err):
                self.assertEqual(m.week_later(str(path), "day", "week"), 1)
        self.assertIn("'week'", err.getvalue())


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
        for required in ("overview", "dash-first", "app-grid", "calendar", "calendar-day",
                         "calendar-arrow", "group-switcher", "group-switcher-overview"):
            self.assertIn(required, steps)
        # The recorder's format: a mark line, then speech-dispatcher's lines.
        log = "".join(f"=== {name}\nspoken {name}\n" for name in steps)
        for name in steps:
            self.assertEqual(m.section(log, name), [f"spoken {name}"])

    def test_each_part_starts_from_the_desktop_not_gnomes_startup_overview(self):
        # GNOME starts with the overview open: Super would close it, and Tab
        # would then walk an empty desktop in silence.
        source = (ROOT / "tests/gnome-reference/orca.js").read_text()
        session = source[source.index("async function runSession()"):]
        for before, after in (("disableHelperAutoExit()", "await startOrca()"),
                              ("'dash-close'", "'app-grid'"),
                              ("'app-grid-close'", "'calendar'"),
                              ("'calendar-close'", "'group-switcher'"),
                              ("'group-switcher'", "'group-switcher-overview'")):
            between = session[session.index(before):session.index(after)]
            self.assertIn("await showDesktop();", between, f"{before} to {after}")

    def test_the_calendar_steps_reach_days_whatever_the_weekday(self):
        # A model of the focus order in gnome-shell 51.2's calendar.js. Tab
        # follows the order the actors were added in, with the headings from
        # today's weekday on; an arrow (st-widget.c) goes by position, and
        # finds nothing past the last column.
        source = (ROOT / "tests/gnome-reference/orca.js").read_text()
        keys = re.findall(
            r"await step\('(calendar[^']*)', \(\) => chord\(\[Clutter\.KEY_(\w+)\]\)\)", source)
        self.assertEqual(keys[-1], ("calendar-close", "Escape"))
        header = ["Clear", "today", "Previous month", "month", "Next month"]
        for today in range(7):
            chain = header + [(0, (today + i) % 7) for i in range(7)]
            chain += [(row, column) for row in range(1, 7) for column in range(7)]
            focus, reached = "Clear", {}
            for name, key in keys[:-1]:
                if key == "Tab":
                    focus = chain[chain.index(focus) + 1]
                else:
                    self.assertIsInstance(focus, tuple, f"{name} presses {key} in the header")
                    down, right = {"Down": (1, 0), "Up": (-1, 0),
                                   "Right": (0, 1), "Left": (0, -1)}[key]
                    focus = (focus[0] + down, focus[1] + right)
                    self.assertIn(focus, chain, f"{name} leaves the calendar (weekday {today})")
                reached[name] = focus
            for name in ("calendar-day", "calendar-arrow"):
                self.assertIn(name, reached)
                self.assertGreaterEqual(reached[name][0], 1, f"{name} is on a weekday heading")
            self.assertNotEqual(reached["calendar-day"], reached["calendar-arrow"])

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
