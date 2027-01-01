#!/usr/bin/env python3
"""tuna-orca-speech.py reads speech-dispatcher's log as the proof needs."""
import importlib.machinery
import importlib.util
import io
import json
import os
import re
import shlex
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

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


def silent_move(frame, x, y, contains="False", window="MOUSE REVIEW: Window at (-1, -1) is None"):
    """Orca's debug lines for a pointer move, as run 52769660712 logged them."""
    lines = ["vvvvv PROCESS POINTER-MOVED EVENT vvvvv",
             f"14:34:30.310766 - AXComponent:  [frame: '{frame}' (0x7f283cb1f680)]  "
             f"contains point {x}, {y}: {contains}"]
    if window:
        lines.append(f"14:34:30.310851 - {window}")
    return lines + ["TOTAL PROCESSING TIME: 0.0014", "^^^^^ PROCESS POINTER-MOVED EVENT ^^^^^"]


class MouseBlocked(unittest.TestCase):
    def blocked(self, lines, frame="Top Bar", x=36, y=16, margin=0, skip=0):
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "debug.log"
            if lines is not None:
                log.write_text("\n".join(lines) + "\n", encoding="utf-8")
            return subprocess.run(
                [sys.executable, str(ROOT / "scripts/lib/tuna-orca-speech.py"), "mouse-blocked",
                 str(log), str(skip), frame, str(x), str(y), str(margin)],
                capture_output=True, encoding="utf-8").returncode

    def test_the_frame_refusing_the_point_it_holds_is_blocked(self):
        self.assertEqual(self.blocked(silent_move("Top Bar", 36, 16)), 0)
        # A window's surface also holds its client-side shadow.
        self.assertEqual(self.blocked(silent_move("Gamma", 263, 178), "Gamma", 240, 160, 64), 0)

    def test_every_other_silence_is_not_blocked(self):
        move = silent_move("Top Bar", 36, 16)
        for name, lines in (
                ("missing log", None),
                ("empty log", []),
                ("no pointer event", move[1:]),
                ("no contains query", [move[0], *move[2:]]),
                ("contains True", silent_move("Top Bar", 36, 16, contains="True")),
                ("contains True later", move + silent_move("Top Bar", 36, 16, contains="True")),
                ("another frame", silent_move("Gamma", 36, 16)),
                ("another x", silent_move("Top Bar", 37, 16)),
                ("another y", silent_move("Top Bar", 36, 15)),
                ("window found", silent_move("Top Bar", 36, 16, window=None)),
                ("None in another event", silent_move("Top Bar", 36, 16, window=None)
                    + [move[0], move[2], move[-1]])):
            with self.subTest(name):
                self.assertEqual(self.blocked(lines), 1)

    def test_a_point_outside_the_shadow_is_not_blocked(self):
        for x, y in ((239, 160), (240, 159), (305, 160), (240, 225)):
            with self.subTest((x, y)):
                self.assertEqual(self.blocked(silent_move("Gamma", x, y), "Gamma", 240, 160, 64), 1)

    def test_only_the_lines_after_the_skipped_ones_count(self):
        move = silent_move("Top Bar", 36, 16)
        self.assertEqual(self.blocked(move, skip=len(move)), 1)


class FakeAtspi:
    """The Atspi calls probe_contains makes, over FakeNode trees."""

    class Role:
        APPLICATION = "application"

    class CoordType:
        WINDOW = "window"

    class Accessible:
        get_application = staticmethod(lambda node: node.app_node)
        get_parent = staticmethod(lambda node: node.parent)
        get_role = staticmethod(lambda node: node.role)
        get_role_name = staticmethod(lambda node: node.role)
        get_name = staticmethod(lambda node: node.name)
        get_process_id = staticmethod(lambda node: node.app_node.pid)
        get_child_count = staticmethod(lambda node: node.children)
        get_toolkit_name = staticmethod(lambda node: "GTK")
        get_toolkit_version = staticmethod(lambda node: "4.22.4")
        clear_cache_single = staticmethod(lambda node: setattr(node, "name", node.fresh_name))
        get_index_in_parent = staticmethod(lambda node: 0)
        get_state_set = staticmethod(lambda node: mock.Mock(
            get_states=lambda: [mock.Mock(value_nick=state) for state in node.states]))

    class Component:
        get_extents = staticmethod(lambda node, coords: node.extents)


class FakeNode:
    def __init__(self, role, name, parent=None, **extra):
        self.role, self.name, self.parent = role, name, parent
        self.app_node = parent.app_node if parent else self
        self.__dict__.update(extra)


def fake_window():
    app = FakeNode("application", "tuna-shell-gtk", pid=82428, children=1)
    return FakeNode("frame", "", app, path="/org/a11y/atspi/accessible/7",
                    app=mock.Mock(bus_name=":1.42"),
                    extents=mock.Mock(x=0, y=0, width=1280, height=32),
                    fresh_name="Top Bar", states=["showing", "visible"])


class ContainsProbe(unittest.TestCase):
    def probe(self, obj, result=False):
        class Component:
            object_contains_point = staticmethod(lambda obj, x, y: result)

        lines = []
        m.probe_contains(Component, FakeAtspi, lines.append)
        self.assertIs(Component.object_contains_point(obj, 36, 16), result)
        return lines

    def test_a_refusing_object_is_read_again_without_the_cache(self):
        window = fake_window()
        line, fresh = self.probe(window)
        self.assertIn("object frame ''", line)
        for part in ("CONTAINS PROBE FRESH: ", "frame 'Top Bar'", "child index 0",
                     "states showing,visible", "extents 0,0 1280x32", "path /org/a11y/atspi/accessible/7"):
            self.assertIn(part, fresh)
        self.assertEqual(len(self.probe(fake_window(), result=True)), 1)

    def test_each_answer_names_its_application_and_window(self):
        window = fake_window()
        button = FakeNode("button", "Activities", window, path="/b", app=window.app,
                          extents=window.extents, fresh_name="Activities", states=[])
        for obj, role in ((button, "button"), (window, "frame")):
            line, _ = self.probe(obj)
            for part in ("CONTAINS PROBE: point 36, 16: False", "application 'tuna-shell-gtk'",
                         "pid 82428", "toolkit GTK 4.22.4", "1 children", f"object {role}",
                         "window frame ''", "extents 0,0 1280x32", "bus :1.42"):
                self.assertIn(part, line)

    def test_what_cannot_be_read_does_not_change_the_answer(self):
        (line,) = self.probe(object(), result=True)
        self.assertIn("point 36, 16: True", line)
        self.assertIn("<AttributeError>", line)

    def test_a_silent_move_records_every_answer_in_full(self):
        answers = [f"14:34:30.3 - CONTAINS PROBE: point 36, 16: False; {n} {'x' * 300} end{n}"
                   for n in range(10)]
        with tempfile.TemporaryDirectory() as tmp:
            debug, out = Path(tmp) / "debug.log", Path(tmp) / "failure.json"
            debug.write_text("\n".join(answers) + "\n", encoding="utf-8")
            said = io.StringIO()
            with redirect_stdout(said):
                m.mouse_record("none", "none", str(debug), "0", "36", "16", str(out))
            self.assertEqual(json.loads(out.read_text())["orca_debug"], answers)
        for n in range(10):
            self.assertIn(f"end{n}", said.getvalue())

    def test_the_restarted_orca_logs_through_the_probe(self):
        proof = (ROOT / "scripts/tuna-orca-speech-proof").read_text(encoding="utf-8")
        body = re.search(r'cat >"\$mouse_customizations" <<PY\n(.*?)\nPY\n', proof, re.S)[1]
        lines = []

        class Component:
            object_contains_point = staticmethod(lambda obj, x, y: False)

        debug = mock.Mock(print_message=lambda level, line, timestamp: lines.append(line))
        modules = {"orca": mock.Mock(debug=debug),
                   "orca.ax_component": mock.Mock(AXComponent=Component),
                   "gi": mock.Mock(), "gi.repository": mock.Mock(Atspi=FakeAtspi)}
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(sys.modules, modules), \
                mock.patch.object(sys, "dont_write_bytecode", True):
            body = body.replace("$MOUSE_DEBUG", f"{tmp}/debug.log").replace(
                "$LIB", str(ROOT / "scripts/lib/tuna-orca-speech.py"))
            scope = {}
            exec(body, scope)
            scope["debug"].debugFile.close()
        Component.object_contains_point(fake_window(), 36, 16)
        self.assertIn("application 'tuna-shell-gtk'", "".join(lines))


def cache_item(path, parent, index, name):
    """One org.a11y.atspi.Cache.GetItems entry, as GTK sends it."""
    return ((":1.19", path), (":1.19", "/root"), (":1.19", parent), index, 0, [], name, 23, "", [0, 0])


def fake_a11y_bus(dest, path, interface, method, signature=None, *args):
    """The a11y bus: the registry, and a shell whose second child cannot be named."""
    if method == "GetItems":
        return ([cache_item("/root", "/null", -1, "tuna-shell-gtk"),
                 cache_item("/a", "/root", 0, "Top Bar"),
                 cache_item("/hidden", "/root", 0, ""),
                 cache_item("/box", "/hidden", 0, ""),
                 cache_item("/label", "/box", 0, "Volume")],)
    if method == "GetChildren":
        if dest == "org.a11y.atspi.Registry":
            return ([(":1.7", "/other"), (":1.19", "/root")],)
        return ([(":1.19", "/a")],)
    if method == "GetConnectionUnixProcessID":
        return ({":1.7": 1, ":1.19": 777}[args[0]],)
    if method == "Get":
        if args[1] == "ChildCount":
            return (2,)
        if path == "/b":
            raise RuntimeError("gone")
        return ("Top Bar",)
    if method == "GetChildAtIndex":
        return ((":1.19", ["/a", "/b"][args[0]]),)
    return {"GetRoleName": ("frame",), "GetState": ([1 << 25 | 1 << 30, 0],),
            "GetExtents": ((0, 0, 1280, 32),)}[method]


class ShellChildren(unittest.TestCase):
    def test_both_child_lists_are_read_and_a_failed_field_is_recorded(self):
        (app,) = m.shell_children(fake_a11y_bus, 777)
        self.assertEqual((app["bus"], app["child_count"]), (":1.19", 2))
        first = {"bus": ":1.19", "path": "/a", "name": "Top Bar", "role": "frame",
                 "states": ["showing", "visible"], "extents": [0, 0, 1280, 32]}
        self.assertEqual(app["children_list"], [first])
        self.assertEqual(app["child_at_index"][0], first)
        self.assertEqual(app["child_at_index"][1]["name"], "<RuntimeError: gone>")
        self.assertEqual(app["child_at_index"][1]["role"], "frame")

    def test_the_cache_shows_an_unlisted_toplevel_sharing_the_top_bars_index(self):
        (app,) = m.shell_children(fake_a11y_bus, 777)
        extents = [0, 0, 1280, 32]
        self.assertEqual(app["cache_toplevels"], [
            {"path": "/a", "index": 0, "name": "Top Bar", "listed": True,
             "extents": extents, "inside": []},
            # Not listed by GetChildren; its label says which window it is.
            {"path": "/hidden", "index": 0, "name": "", "listed": False,
             "extents": extents, "inside": ["Volume"]},
        ])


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


class OneOf(unittest.TestCase):
    """`one-of` names the one result announced while the search was typed."""

    def one_of(self, *lines, mark="search-type"):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "spoken.log"
            path.write_text("\n".join(["=== search", "Grid Probe", "=== search-type", *lines, ""]), encoding="utf-8")
            out, err = io.StringIO(), io.StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                status = m.main(["tuna-orca-speech.py", "one-of", str(path), mark, "0",
                                 "Speech Probe", "Grid Probe"])
        return status, out.getvalue(), err.getvalue()

    def test_either_name_passes_and_is_printed_also_when_repeated(self):
        self.assertEqual(self.one_of("p", "Grid Probe", "r"), (0, "Grid Probe\n", ""))
        self.assertEqual(self.one_of("e", "Speech Probe", "Speech Probe"), (0, "Speech Probe\n", ""))

    def test_no_name_two_names_or_part_of_a_line_fail_with_what_was_said(self):
        for lines in (["p", "e"], ["Grid Probe", "Speech Probe"], ["Grid Probe button"]):
            with self.subTest(lines):
                status, out, err = self.one_of(*lines)
                self.assertEqual((status, out), (1, ""))
                for line in lines:
                    self.assertIn(f"\n  {line}\n", err)
        self.assertEqual(self.one_of("Grid Probe", mark="never-marked")[0], 1)


class Clock(unittest.TestCase):
    """`clock` accepts only the top bar's text for the minute of the key press."""

    # Thursday, a single-digit hour, 25 seconds into the minute.
    PRESS = time.mktime((2026, 12, 24, 9, 7, 25, 0, 0, -1))

    def clock(self, *lines, after=1, late=(), settings=("'24h'", "false", "true"), mark="panel-next"):
        """The check from `after` seconds past the key press, at most 60 s on a
        clock only its waits move: (status, stdout, stderr). Orca says `lines`
        on focus and each (seconds past the press, line) of `late` then."""
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "spoken.log"
            path.write_text("\n".join(["=== panel", "Dec 24 09:07.", "=== panel-next", *lines, ""]), encoding="utf-8")
            now, waiting = [self.PRESS + after], list(late)

            def wait(seconds):
                now[0] += seconds
                while waiting and now[0] >= self.PRESS + waiting[0][0]:
                    with path.open("a", encoding="utf-8") as fh:
                        fh.write(waiting.pop(0)[1] + "\n")

            out, err = io.StringIO(), io.StringIO()
            with (redirect_stdout(out), redirect_stderr(err),
                  mock.patch.object(m.time, "time", lambda: now[0]),
                  mock.patch.object(m.time, "monotonic", lambda: now[0]),
                  mock.patch.object(m.time, "sleep", wait)):
                status = m.main(["tuna-orca-speech.py", "clock", str(path), mark, "60",
                                 str(int(self.PRESS)), *settings])
        return status, out.getvalue(), err.getvalue()

    def test_the_text_passes_on_either_side_of_the_role_and_is_printed(self):
        # Orca ends an utterance before a pause with a full stop.
        for text in ("Dec 24 09:07", "Dec 24\u200209:07", "Dec 24\u200209:07."):
            for lines in (["Date and Time", "menu.", text], ["Date and Time", text, "menu."]):
                with self.subTest(lines):
                    self.assertEqual(self.clock(*lines), (0, f"{text}\n", ""))

    def test_the_clock_settings_decide_the_text(self):
        for settings, text in (
                (("'24h'", "true", "true"), "Thu Dec 24\u200209:07"),
                (("'12h'", "false", "true"), "Dec 24\u2002\u20079:07 AM"),
                (("'24h'", "true", "false"), "Thu 09:07"),
                (("'24h'", "false", "false"), "09:07")):
            with self.subTest(settings):
                self.assertEqual(self.clock(text, settings=settings)[0], 0)
                self.assertEqual(self.clock("Dec 24 09:07", settings=settings)[0], 1)

    def test_speech_later_in_the_minute_of_the_key_press_passes(self):
        self.assertEqual(self.clock("Date and Time", "menu.", late=[(30, "Dec 24 09:07")])[0], 0)

    def test_the_next_minutes_announcement_does_not_stand_in_for_the_focus_speech(self):
        # The keyboard rests on the clock, so Orca speaks each new minute.
        status, out, err = self.clock("Date and Time", "menu.", late=[(35.1, "Dec 24 09:08")])
        self.assertEqual((status, out), (1, ""))
        self.assertIn("'Dec 24 09:07'", err)
        self.assertIn("\n  Date and Time\n  menu.\n", err)

    def test_a_check_after_the_minute_of_the_key_press_fails(self):
        # When a line was spoken is then unknown, whatever it says.
        for text in ("Dec 24 09:07", "Dec 24 09:08"):
            with self.subTest(text):
                status, _, err = self.clock("Date and Time", "menu.", text, after=35)
                self.assertEqual(status, 1)
                self.assertIn("minute is over", err)

    def test_any_other_time_or_line_fails_with_what_was_said(self):
        for text in ("Dec 24 09:06", "Dec 24 09:09", "Dec 23 09:07", "Dec 24 21:07", "09:07", "Dec 24",
                     "Dec 24 09:07 menu", "Dec 24 09:07.."):
            with self.subTest(text):
                status, out, err = self.clock("Date and Time", text)
                self.assertEqual((status, out), (1, ""))
                self.assertIn("'Dec 24 09:07'", err)
                self.assertIn(f"\n  Date and Time\n  {text}\n", err)

    def test_silence_fails_and_the_step_before_does_not_count(self):
        self.assertEqual(self.clock("Date and Time", "menu.")[0], 1)
        self.assertEqual(self.clock()[0], 1)
        self.assertEqual(self.clock(mark="never-marked")[0], 1)


class WeekLater(unittest.TestCase):
    """`week-later` reads the calendar's two-digit day numbers a step apart."""

    TODAY = "2026-12-23"

    def run_log(self, log, today):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "spoken.log"
            path.write_text(log, encoding="utf-8")
            out, err = io.StringIO(), io.StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                status = m.main(["tuna-orca-speech.py", "week-later", str(path), "day", "week", today])
        return status, out.getvalue(), err.getvalue()

    def week_later(self, first, second, today=TODAY):
        return self.run_log("\n".join(["=== day", *first, "=== week", *second]) + "\n", today)

    def test_the_first_day_and_the_day_a_week_later_pass_and_are_printed(self):
        self.assertEqual(
            self.week_later(["tab", "29", "button."], ["down", "06", "button."]),
            (0, "29\n06\n", ""))

    def test_the_length_of_the_month_before_counts(self):
        for today, first, second in (
                ("2027-01-15", "27", "03"),  # December of the year before
                ("2028-03-10", "27", "05"),  # leap February
                ("2027-03-10", "28", "07"),
                # March 1 2027 is a Monday: a Monday week start shows a full
                # week of February first.
                ("2027-03-31", "22", "01"),
                ("2026-12-01", "30", "07")):
            with self.subTest(today):
                self.assertEqual(self.week_later([first], [second], today),
                                 (0, f"{first}\n{second}\n", ""))

    def test_the_same_numbers_fail_after_a_month_of_another_length(self):
        self.assertEqual(self.week_later(["27"], ["05"], "2027-03-10")[0], 1)
        self.assertEqual(self.week_later(["29"], ["06"], "2027-01-15")[0], 1)

    def test_any_other_interval_fails(self):
        for second in ("05", "07", "13", "29", "30"):
            status, out, err = self.week_later(["29"], [second])
            self.assertEqual((status, out), (1, ""), second)
            self.assertIn(second, err)

    def test_a_first_day_outside_the_last_week_of_the_month_before_fails(self):
        # Each pair is seven days apart; the grid never starts there.
        for first, second in (("23", "30"), ("01", "08"), ("31", "08"), ("00", "07")):
            status, out, err = self.week_later([first], [second])
            self.assertEqual((status, out), (1, ""), first)
            self.assertIn(f"'{first}'", err)

    def test_a_step_without_a_day_number_fails_and_reports_what_was_said(self):
        for other in ([], ["tab", "button."], ["6"], ["006"], ["06 button"],
                      ["Sunday, December 6 2026"]):
            for steps, name in (((other, ["06"]), "day"), ((["29"], other), "week")):
                status, out, err = self.week_later(*steps)
                self.assertEqual((status, out), (1, ""), other)
                self.assertIn(f"'{name}'", err)
                for line in other:
                    self.assertIn(line, err)

    def test_two_distinct_numbers_in_a_step_fail_but_a_repeat_does_not(self):
        self.assertEqual(self.week_later(["29", "29"], ["06"])[0], 0)
        self.assertEqual(self.week_later(["29", "06"], ["06"])[0], 1)
        self.assertEqual(self.week_later(["29"], ["29", "06"])[0], 1)

    def test_a_missing_marker_fails(self):
        status, out, err = self.run_log("=== day\n29\n", self.TODAY)
        self.assertEqual((status, out), (1, ""))
        self.assertIn("'week'", err)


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


class RunDialogSpeech(unittest.TestCase):
    """G-ORCA-SPEECH-DIALOG against what Orca 50 says for Run a Command."""

    def test_the_field_is_text_as_gnome_51_says_not_entry(self):
        # CI run 51655383902; GNOME 51.2 says "Run a Command text" for the
        # same field (gnome-orca-reference run 51635268514).
        spoken = ["Run a Command", "text.", "opens popup"]
        line = re.search(r"^said G-ORCA-SPEECH-DIALOG run (.*)$", Failures.PROOF, re.MULTILINE)
        wanted = re.findall(r'"([^"]*)"', line.group(1))
        self.assertIsNotNone(m.subsequence(spoken, wanted), wanted)
        # The name alone would not show that the field was read.
        self.assertIsNone(m.subsequence(["Run a Command"], wanted), wanted)

    def test_the_log_out_row_is_heard_with_three_dots(self):
        # CI run 51697866030: the label has U+2026, Orca's output "...".
        spoken = ["tab", "Log Out...", "button."]
        line = re.search(r"^said G-ORCA-SPEECH-DIALOG power-logout (.*)$", Failures.PROOF, re.MULTILINE)
        wanted = re.findall(r'"([^"]*)"', line.group(1))
        self.assertIsNotNone(m.subsequence(spoken, wanted), wanted)
        # Without the ellipsis it would be another row.
        self.assertIsNone(m.subsequence(["tab", "Log Out", "button."], wanted), wanted)


class Failures(unittest.TestCase):
    """The proof's own fail() and calendar gate, run on a scripted Orca."""

    PROOF = (ROOT / "scripts/tuna-orca-speech-proof").read_text(encoding="utf-8")
    TODAY, DAY, WEEK = "2026-12-23", "29", "06"
    HEARD = {
        "calendar": ["Previous month", "button."],
        "calendar-next": ["Next month", "button."],
        "calendar-day": [DAY, "button."],
        "calendar-week": [WEEK, "button."],
        "calendar-close": ["Date and Time", "menu.", "Alpha button"],
    }

    def shell(self, body, actions="true"):
        """Run `body` after the proof's pass() and fail(); (status, stderr, assertions)."""
        functions = self.PROOF[self.PROOF.index("\npass() {"):self.PROOF.index("\ncstate() {")]
        with tempfile.TemporaryDirectory() as tmp:
            # The helper, without its waits: the scripted speech is all there.
            python = Path(tmp) / "python"
            python.write_text(
                '#!/bin/sh\nlib="$1"; command="$2"; shift 2\n'
                'case "$command" in expect|one-of|clock) log="$1"; mark="$2"; shift 3; set -- "$log" "$mark" 0 "$@" ;; esac\n'
                # With NOW set, the helper's wall clock stands at that time.
                f'[ -z "${{NOW:-}}" ] || exec "{sys.executable}" -c "import os, runpy, sys, time; '
                "time.time = lambda: float(os.environ['NOW']); del sys.argv[0]; "
                "runpy.run_path(sys.argv[0], run_name='__main__')\" \"$lib\" \"$command\" \"$@\"\n"
                f'exec "{sys.executable}" "$lib" "$command" "$@"\n', encoding="utf-8")
            python.chmod(0o755)
            setup = (
                'set -eu\nARTIFACTS="$1" LIB="$2" PY="$1/python"\n'
                'ASSERTIONS="$1/assertions.txt" SPOKEN="$1/spoken.log" LOG="$1/nested.log" CSTATE="$1/state"\n'
                ': >"$ASSERTIONS"; : >"$SPOKEN"; : >"$LOG"\n'
                'snapshot_state() { echo snapshot >>"$LOG"; }\nsleep() { :; }\ncstate() { return "${FOCUS:-0}"; }\n')
            done = subprocess.run(
                ["sh", "-c", setup + functions + "\n" + body, "sh", tmp,
                 str(ROOT / "scripts/lib/tuna-orca-speech.py")],
                capture_output=True, encoding="utf-8",
                env={**os.environ, "GITHUB_ACTIONS": actions, "LC_ALL": "C.UTF-8"})
            self.spoken = (Path(tmp) / "spoken.log").read_text(encoding="utf-8")
            return done.returncode, done.stderr, (Path(tmp) / "assertions.txt").read_text(encoding="utf-8")

    def calendar(self, focus=0, **heard):
        """The calendar gate when Orca says `heard` instead at those steps."""
        spoken = {**self.HEARD, **{k.replace("_", "-"): v for k, v in heard.items()}}
        cases = "".join(
            f"{name}) printf '%s\\n' {' '.join(repr(line) for line in lines)} ;;\n" if lines
            else f"{name}) ;;\n" for name, lines in spoken.items())
        start = self.PROOF.index("# ---- G-ORCA-SPEECH-CALENDAR")
        block = self.PROOF[start:self.PROOF.index("# ---- ", start + 1)]
        said = self.PROOF[self.PROOF.index("\nsaid() {"):self.PROOF.index("\n}\n", self.PROOF.index("\nsaid() {")) + 3]
        step = f'step() {{ {{ echo "=== $1"; case "$1" in {cases}esac; }} >>"$SPOKEN"; }}\n'
        # The walk is judged against the scripted day, whatever day it is now.
        date = f'date() {{ [ "$*" = +%Y-%m-%d ] && echo {self.TODAY}; }}\n'
        return self.shell(f"FOCUS={focus}\n{said}{step}{date}{block}")

    def annotations(self, stderr):
        return [line for line in stderr.splitlines() if line.startswith("::")]

    def test_a_failure_is_one_escaped_annotation(self):
        status, err, assertions = self.shell('fail G-X "$(printf \'50%% off%%0A\\r\\nnext\')"')
        self.assertEqual(status, 1)
        self.assertEqual(self.annotations(err), ["::error title=G-X::50%25 off%250A%0D%0Anext"])
        self.assertIn("tuna-orca-speech-proof: G-X FAIL: 50% off%0A", err)
        self.assertIn("snapshot", err)
        # The ledger reads one result per line.
        self.assertEqual(len(assertions.splitlines()), 1)
        self.assertTrue(assertions.startswith("G-X fail 50% off%0A"))

    def test_nothing_is_annotated_outside_github_actions(self):
        for actions in ("", "false"):
            status, err, assertions = self.shell("fail G-X broken", actions)
            self.assertEqual((status, self.annotations(err)), (1, []))
            self.assertEqual(assertions, "G-X fail broken\n")

    def test_the_calendar_walk_passes_as_specified(self):
        status, err, assertions = self.calendar()
        self.assertEqual((status, self.annotations(err)), (0, []), err)
        self.assertTrue(assertions.startswith("G-ORCA-SPEECH-CALENDAR pass "))
        self.assertIn(f"Tab: '{self.DAY}', 'button.'", assertions)
        self.assertIn(f"a week later: '{self.WEEK}', 'button.'", assertions)

    def test_every_calendar_failure_names_itself_and_lists_all_five_steps(self):
        for heard, reason in (
                ({"calendar": ["Clear", "button."]}, "'Previous month'"),
                ({"calendar_next": ["button.", "Next month"]}, "'Next month'"),
                ({"calendar_next": []}, "'Next month'"),
                ({"calendar_day": ["tab", "button."]}, "'calendar-day' Orca spoke 0 day numbers"),
                ({"calendar_day": ["22", "button."]}, "'calendar-day' spoke '22'"),
                ({"calendar_day": ["button.", self.DAY]}, f"'{self.DAY}', 'button.'"),
                ({"calendar_week": [self.DAY, "button."]}, f"'calendar-week' spoke '{self.DAY}', not '{self.WEEK}'"),
                ({"calendar_week": ["button.", self.WEEK]}, f"'{self.WEEK}', 'button.'"),
                ({"calendar_close": ["Alpha button"]}, "'Date and Time'"),
                ({"focus": 1}, "did not return the keyboard to Alpha")):
            with self.subTest(heard):
                status, err, assertions = self.calendar(**heard)
                self.assertEqual(status, 1)
                self.assertTrue(assertions.startswith("G-ORCA-SPEECH-CALENDAR fail "), assertions)
                self.assertEqual(len(assertions.splitlines()), 1)
                found = self.annotations(err)
                self.assertEqual(len(found), 1)
                self.assertIn(reason, found[0].split("%0A")[0])
                spoken = {**self.HEARD, **{k.replace("_", "-"): v for k, v in heard.items() if k != "focus"}}
                self.assertEqual(found[0].split("%0A")[1:], [
                    line for name, lines in spoken.items()
                    for line in (f"=== {name}", *(lines or ["(silent)"]))])

    def search(self, **heard):
        """The search gate when Orca says `heard` instead at those steps."""
        entry = ["Search", "entry", "Type to search."]
        spoken = {
            "search": entry, "search-type": [*"probe", "Grid Probe"],
            "search-next": ["Speech Probe", "button."], "search-default": ["Grid Probe", "button."],
            "search-clear": entry, "search-close": ["Beta button"],
            **{k.replace("_", "-"): v for k, v in heard.items()}}
        cases = "".join(f"{name}) printf '%s\\n' {' '.join(map(repr, lines))} ;;\n"
                        for name, lines in spoken.items())
        start = self.PROOF.index("# ---- G-ORCA-SPEECH-SEARCH")
        block = self.PROOF[start:self.PROOF.index("# ---- ", start + 1)]
        step = f'step() {{ {{ echo "=== $1"; case "$1" in {cases}esac; }} >>"$SPOKEN"; }}\n'
        return self.shell(f"{self.function('said')}{step}type_echo() {{ step \"$2\"; }}\n{block}")

    def test_the_search_gate_needs_the_default_announced_while_typing(self):
        status, err, assertions = self.search()
        self.assertEqual(status, 0, err)
        self.assertTrue(assertions.startswith("G-ORCA-SPEECH-SEARCH pass "), assertions)
        self.assertIn("then the default result 'Grid Probe'", assertions)
        # Discovery order decides which app is the default.
        self.assertEqual(self.search(
            search_type=[*"probe", "Speech Probe"], search_next=["Grid Probe", "button."],
            search_default=["Speech Probe", "button."])[0], 0)
        for typed, reason in (
                ([*"probe"], "typing did not announce one default result: after 'search-type'"),
                ([*"probe", "Grid Probe", "Speech Probe"], "typing did not announce one default result"),
                ([*"probe", "Speech Probe"], "typing announced [Speech Probe], but the default result is [Grid Probe]")):
            with self.subTest(typed):
                status, _, assertions = self.search(search_type=typed)
                self.assertEqual(status, 1)
                self.assertEqual(len(assertions.splitlines()), 1)
                self.assertTrue(assertions.startswith("G-ORCA-SPEECH-SEARCH fail "), assertions)
                self.assertIn(reason, assertions)

    def panel(self, *clock, second=10):
        """The top bar and clock gates on a clock only sleep moves; Orca says `clock`,
        shell words, after the clock's role. It is `second` seconds past 09:07 when the
        clock's turn comes, after the one second said() sleeps."""
        spoken = {
            "panel": "'Top Bar' 'Activities' 'toggle button not pressed.'",
            "panel-next": " ".join(["'Date and Time' 'menu.'", *clock]),
            "panel-leave": "'Beta button'",
        }
        cases = "".join(f"{name}) printf '%s\\n' {words} ;;\n" for name, words in spoken.items())
        start = self.PROOF.index("# ---- G-ORCA-SPEECH-PANEL\n")
        block = self.PROOF[start:self.PROOF.index("# ---- ", start + 1)]
        step = f'step() {{ {{ echo "=== $1"; case "$1" in {cases}esac; }} >>"$SPOKEN"; }}\n'
        now = int(time.mktime((2026, 12, 24, 9, 7, second - 1, 0, 0, -1)))
        clocks = (f'NOW={now}; export NOW\ndate() {{ command date -d "@$NOW" "$@"; }}\n'
                  'sleep() { NOW=$((NOW + 1)); }\n')
        # GNOME's defaults: 24 hours, the date and no weekday.
        settings = ('gsettings() { case "$3" in clock-format) echo "\'24h\'" ;; '
                    'clock-show-date) echo true ;; *) echo false ;; esac; }\n')
        return self.shell(f"{self.function('said')}{clocks}{step}{settings}{block}")

    def test_the_clock_gate_needs_the_time_spoken_with_the_clock(self):
        status, err, assertions = self.panel('"$(date \'+%b %-d %H:%M.\')"')
        self.assertEqual(status, 0, err)
        clock, panel = assertions.splitlines()
        self.assertRegex(clock, r"^G-ORCA-SPEECH-CLOCK pass .*'[A-Z][a-z]{2} [0-9]+ [0-9]{2}:[0-9]{2}\.'")
        self.assertTrue(panel.startswith("G-ORCA-SPEECH-PANEL pass "), panel)
        for clock in ((), ("'Jan 1 00:00 stale'",)):
            with self.subTest(clock):
                status, _, assertions = self.panel(*clock)
                self.assertEqual(status, 1)
                self.assertEqual(len(assertions.splitlines()), 1)
                self.assertTrue(assertions.startswith("G-ORCA-SPEECH-CLOCK fail after 'panel-next'"), assertions)

    def test_the_clock_is_reached_with_the_minute_settled_and_time_left_in_it(self):
        # Just after a turn the shell may still show, and then change, the last minute.
        for second, spoken in ((0, "09:07:02"), (2, "09:07:02"), (25, "09:07:25"), (26, "09:08:02"), (59, "09:08:02")):
            with self.subTest(second):
                status, err, assertions = self.panel(
                    '"$(date \'+%b %-d %H:%M\')"', '"pressed $(date +%T)"', second=second)
                self.assertEqual(status, 0, err)
                self.assertIn(f"'Dec 24 {spoken[:5]}'", assertions)
                self.assertIn(f"pressed {spoken}\n", self.spoken)

    def test_the_clock_shows_no_seconds(self):
        # Its text would change, and be spoken again, every second.
        setting = "\ntuna_gsettings_set org.gnome.desktop.interface clock-show-seconds false\n"
        self.assertIn(setting, self.PROOF[:self.PROOF.index("\nstart_session ")])

    def function(self, name):
        """The proof's shell function `name`."""
        start = self.PROOF.index(f"\n{name}() {{")
        return self.PROOF[start:self.PROOF.index("\n}\n", start) + 3]

    def new_reader(self, learn=1, panel=1, drop=None):
        """reader_speaks when Orca answers Insert+H on try `learn` and
        Ctrl+Alt+Tab in full on try `panel`; the line `drop` is never spoken."""
        # A cut-off window title, as Orca interrupting itself leaves it.
        spoken = {f"x-panel-{n}": ["Activities", "toggle button not pressed."] for n in range(1, panel)}
        spoken |= {
            f"x-learn-{learn}": ["Entering learn mode."],
            "x-learn-exit": ["Exiting learn mode."],
            f"x-panel-{panel}": ["Top Bar", "Activities", "toggle button not pressed."],
            "x-panel-next": ["Date and Time", "menu."],
        }
        cases = "".join(f"{name}) printf '%s\\n' {' '.join(map(repr, lines))} ;;\n" for name, lines in
                        ((name, [line for line in lines if line != drop]) for name, lines in spoken.items()) if lines)
        step = f'step() {{ {{ echo "=== $1"; case "$1" in {cases}esac; }} >>"$SPOKEN"; echo "key $2" >&2; }}\n'
        status, err, assertions = self.shell(
            f"{self.function('said')}{step}{self.function('ask')}{self.function('reader_speaks')}\n"
            'reader_speaks G-X x; pass G-X "learn $learn_try panel $panel_try"')
        return status, err, assertions, [line[4:] for line in err.splitlines() if line.startswith("key ")]

    def test_a_new_reader_is_asked_until_it_answers(self):
        for learn, panel in ((1, 1), (3, 1), (1, 2), (8, 8)):
            with self.subTest(learn=learn, panel=panel):
                status, err, assertions, keys = self.new_reader(learn, panel)
                self.assertEqual((status, assertions), (0, f"G-X pass learn {learn} panel {panel}\n"), err)
                # Escape after every failed try, so each begins where the first did.
                self.assertEqual(keys, ["Insert+h", "Escape"] * learn + ["ctrl+alt+Tab", "Escape"] * (panel - 1)
                                 + ["ctrl+alt+Tab", "Right", "Escape"])

    def test_a_reader_that_never_answers_fails_with_every_try(self):
        status, err, assertions, keys = self.new_reader(learn=9)
        self.assertEqual((status, keys), (1, ["Insert+h", "Escape"] * 8))
        self.assertEqual(len(assertions.splitlines()), 1)
        self.assertTrue(assertions.startswith("G-X fail after 'x-learn-8' Orca never said"), assertions)
        self.assertEqual(self.annotations(err)[0].split("%0A")[1:], [
            line for n in range(1, 9)
            for line in (f"=== x-learn-{n}", "(silent)", f"=== x-learn-reset-{n}", "(silent)")])

    def test_a_new_reader_must_speak_every_line(self):
        for line in ("Exiting learn mode.", "Top Bar", "Activities", "toggle button not pressed.",
                     "Date and Time", "menu."):
            with self.subTest(line):
                status, _, assertions, _ = self.new_reader(drop=line)
                self.assertEqual(status, 1)
                self.assertTrue(assertions.startswith("G-X fail "), assertions)
    def test_an_exited_child_is_gone_before_it_is_waited_for(self):
        # The restart gate: a zombie would answer kill -0 until `wait`, so the
        # shell must reap it meanwhile and still hand `wait` its status.
        wait = "sleep() { command sleep 0.01; }\n" + self.function("gone")
        status, err, assertions = self.shell(
            f'{wait}(command sleep 0.1; exit 7) & pid=$!\n'
            'gone "$pid" || fail G-X "still there"\nwait "$pid" || pass G-X "status $?"')
        self.assertEqual((status, assertions), (0, "G-X pass status 7\n"), err)
        status, err, assertions = self.shell(
            f'{wait}command sleep 60 >/dev/null 2>&1 & pid=$!\n'
            'if gone "$pid"; then found=gone; else found=alive; fi\nkill "$pid"; pass G-X "$found"')
        self.assertEqual((status, assertions), (0, "G-X pass alive\n"), err)

    def mouse_review(self, gamma=None, activities=None, panel_rect=None, speaks_when=("true",),
                     shell_child="777", showing=True, gsettings_set=0, reads_back=None,
                     no_reload=False, hup=0, reader_after=None, reader_dies=False,
                     stuck_on=False, restarts=True, listens=True, focus_after="org.tuna.ProbeGamma",
                     startup_value=None, debug=None, extra=""):
        """Run G-ORCA-SPEECH-MOUSE-REVIEW with scripted CSTATE, a11y dump and Orca.

        The Orca stands for 50.3: `gsettings set` only stores the value, which
        a reader applies when it starts or when SIGHUP reloads it (`no_reload`
        loses the reload). A process survives one SIGHUP; the second kills it
        without a word. A reload takes the focused Gamma button as already
        under the pointer, so it is not read until another item was; a startup
        has no focus yet. Super+Alt+S stops the reader and starts the next.
        `debug` maps a target to the lines the reader logs, saying nothing,
        when the pointer moves there with mouse review on."""
        start = self.PROOF.index("# ---- G-ORCA-SPEECH-MOUSE-REVIEW")
        block = self.PROOF[start:self.PROOF.index("# ---- ", start + 1)]
        # Orca 50.3 reads the button's label, without a role (run 52975965579).
        gamma_lines = ["Gamma", "Gamma", "Gamma button"] if gamma is None else gamma
        act_lines = ["Top Bar", "frame", "Activities", "toggle button not pressed."] if activities is None else activities
        panel = [0, 0, 1280, 32] if panel_rect is None else panel_rect
        cstate_doc = json.dumps({
            "focused_app_id": "org.tuna.ProbeGamma",
            "focused_rect": [400, 256, 480, 320],
            "screen_reader_state": "active",
            "screen_reader_pid": 4242,
            "a11y_keyboard": {"owner": ":1.5"},
            "layers": [{"namespace": "tuna-panel", "rect": panel}],
        })
        tree_doc = json.dumps([
            {"role": "frame", "name": "Top Bar", "showing": True, "bounds": [0, 0, 1280, 32]},
            {"role": "toggle button", "name": "Activities", "showing": showing, "bounds": [4, 2, 60, 28]},
        ])
        loaded = startup_value or '"$(cat "$ARTIFACTS/mr-stored")"'
        after = f'jq \'{reader_after}\' "$CSTATE" >"$CSTATE.new" && mv "$CSTATE.new" "$CSTATE"' if reader_after else ":"
        debug = debug or {}
        if "activities" in debug:
            act_lines = []
        if "gamma" in debug:
            gamma_lines = []

        def log(item):
            if item not in debug:
                return ":"
            lines = " ".join(shlex.quote(line) for line in debug[item])
            return ('[ "$(cat "$ARTIFACTS/mr-live" 2>/dev/null)" != true ] || '
                    f'printf "%s\\n" {lines} >>"$ARTIFACTS/orca-mouse-debug.log"')
        setup = (
            'ROOT="$ARTIFACTS/root"\n'
            'mkdir -p "$ROOT/scripts/lib"\n'
            f'cat >"$CSTATE" <<\'JSON\'\n{cstate_doc}\nJSON\n'
            'cat >"$ROOT/scripts/lib/tuna-a11y-dump.py" <<\'PYDUMP\'\n'
            'import sys\n'
            'assert sys.argv[1] == "*" and "--pid" in sys.argv\n'
            'assert sys.argv[sys.argv.index("--pid") + 1] == "777"\n'
            f'open(sys.argv[2], "w", encoding="utf-8").write({tree_doc!r})\n'
            'PYDUMP\n'
            'COMPOSITOR_PID=555; WID=999; READER_PID=4242\n'
            'DATA_PRIV="$ARTIFACTS/data"\n'
            'echo 4242 >"$ARTIFACTS/reader"; echo true >"$ARTIFACTS/enabled"\n'
            'state() { jq "$@" "$CSTATE" >"$CSTATE.new" && mv "$CSTATE.new" "$CSTATE"; }\n'
            'cstate() { jq -e "$1" "$CSTATE" >/dev/null; }\n'
            f'pgrep() {{ echo {shell_child}; }}\n'
            'gsettings() {\n'
            '  echo "gsettings:$*" >>"$ARTIFACTS/actions.log"\n'
            '  if [ "$2" = org.gnome.desktop.a11y.applications ]; then cat "$ARTIFACTS/enabled"; return 0; fi\n'
            '  [ "$2" = "org.gnome.Orca.MouseReview:/org/gnome/orca/default/mouse-review/" ] && [ "$3" = enabled ] || return 1\n'
            f'  if [ "$1" = get ]; then {f"echo {reads_back}" if reads_back else 'cat "$ARTIFACTS/mr-stored"'}; return 0; fi\n'
            f'  [ {gsettings_set} = 0 ] || return 1\n'
            '  echo "$4" >"$ARTIFACTS/mr-stored"\n'
            '}\n'
            'kill() {\n'
            '  if [ "$1" = -0 ]; then\n'
            f'    [ {int(reader_dies)} = 0 ] || [ ! -e "$ARTIFACTS/hupped-$2" ] || return 1\n'
            '    [ "$2" = "$(cat "$ARTIFACTS/reader")" ]; return\n'
            '  fi\n'
            '  echo "kill:$*" >>"$ARTIFACTS/actions.log"\n'
            f'  [ {hup} = 0 ] || return 1\n'
            '  [ "$1" = -HUP ] && [ "$2" = "$(cat "$ARTIFACTS/reader")" ] || return 1\n'
            '  if [ -e "$ARTIFACTS/hupped-$2" ]; then echo dead >"$ARTIFACTS/reader"; return 0; fi\n'
            '  : >"$ARTIFACTS/hupped-$2"\n'
            f'  [ {int(no_reload)} = 0 ] || return 0\n'
            '  value="$(cat "$ARTIFACTS/mr-stored")"\n'
            '  echo "$value" >"$ARTIFACTS/mr-live"\n'
            '  echo gamma >"$ARTIFACTS/mr-item"\n'
            '  echo "Screen reader settings reloaded." >>"$SPOKEN"\n'
            f'  [ "$value" != false ] || {{ {after}; }}\n'
            '}\n'
            'toggle_reader() {\n'
            '  if [ "$(cat "$ARTIFACTS/enabled")" = true ]; then\n'
            f'    [ {int(stuck_on)} = 0 ] || return 0\n'
            '    echo false >"$ARTIFACTS/enabled"; echo none >"$ARTIFACTS/reader"; rm -f "$ARTIFACTS/mr-live"\n'
            '    state \'.screen_reader_state = "disabled" | .screen_reader_pid = null\'\n'
            '  else\n'
            '    echo true >"$ARTIFACTS/enabled"\n'
            f'    [ {int(restarts)} = 1 ] || return 0\n'
            '    echo 5151 >"$ARTIFACTS/reader"\n'
            f'    echo {loaded} >"$ARTIFACTS/mr-live"\n'
            '    cp "$DATA_PRIV/orca/orca-customizations.py" "$ARTIFACTS/loaded.py" 2>/dev/null || :\n'
            '    echo nothing >"$ARTIFACTS/mr-item"\n'
            f'    state \'.screen_reader_state = "active" | .screen_reader_pid = 5151 | .focused_app_id = "{focus_after}"\'\n'
            '  fi\n'
            '}\n'
            '# hover ITEM LINE...: speak LINE when mouse review is on and ITEM is new.\n'
            'hover() {\n'
            '  item="$1"; shift\n'
            '  state="$(cat "$ARTIFACTS/mr-live" 2>/dev/null || echo unset)"\n'
            f'  case " {" ".join(speaks_when)} " in *" $state "*) ;; *) return 0 ;; esac\n'
            '  [ "$state" != true ] || [ "$(cat "$ARTIFACTS/mr-item")" != "$item" ] || return 0\n'
            '  echo "$item" >"$ARTIFACTS/mr-item"\n'
            '  printf "%s\\n" "$@" >>"$SPOKEN"\n'
            '}\n'
            'xdotool() {\n'
            '  echo "xdotool:$*" >>"$ARTIFACTS/actions.log"\n'
            '  case "$*" in\n'
            '  "key --clearmodifiers super+alt+s") toggle_reader; return 0 ;;\n'
            f'  "key --clearmodifiers Insert+h") [ {int(listens)} = 0 ] || echo "Entering learn mode." >>"$SPOKEN"; return 0 ;;\n'
            '  "key --clearmodifiers Escape") echo "Exiting learn mode." >>"$SPOKEN"; return 0 ;;\n'
            '  esac\n'
            f'  if [ "$4" = 640 ] && [ "$5" = 416 ]; then hover gamma {" ".join(map(repr, gamma_lines))}; {log("gamma")}; fi\n'
            f'  if [ "$4" = {panel[0] + 34} ] && [ "$5" = {panel[1] + 16} ]; then hover activities {" ".join(map(repr, act_lines))}; {log("activities")}; fi\n'
            '}\n'
        )
        functions = "".join(self.function(name) for name in ("mark", "step", "said", "gone", "new_reader", "ask"))
        body = (
            f"{functions}{setup}{extra}\n{block}\n"
            'sed "s/^/ACTION:/" "$ARTIFACTS/actions.log" >&2\n'
        )
        status, err, assertions = self.shell(body)
        actions = [line[len("ACTION:"):] for line in err.splitlines() if line.startswith("ACTION:")]
        return status, err, assertions, actions

    def assert_mouse_review_fails(self, reason, **kwargs):
        status, _, assertions, _ = self.mouse_review(**kwargs)
        self.assertEqual(status, 1)
        self.assertEqual(len(assertions.splitlines()), 1)
        self.assertTrue(assertions.startswith("G-ORCA-SPEECH-MOUSE-REVIEW fail "), assertions)
        self.assertIn(reason, assertions)

    def test_the_mouse_review_gate_restarts_orca_and_reloads_the_new_one_once(self):
        status, err, assertions, actions = self.mouse_review(panel_rect=[100, 20, 1280, 32])
        self.assertEqual((status, assertions.splitlines()), (
            0,
            ["G-ORCA-SPEECH-MOUSE-REVIEW pass mouse review read Gamma's button ('Gamma button') "
             "and tuna-shell-gtk's top bar ('Activities', 'toggle button not pressed.') through PointerLocator, "
             "and the same moves with mouse review off spoke neither",
             "G-ORCA-MOUSE-REVIEW-DELIVERY pass mouse review's two moves: Activities on tuna-shell-gtk's "
             "top bar spoken, Gamma's button spoken; the same moves with mouse review off spoke neither"],
        ), err)
        park = "xdotool:mousemove --window 999 10 400"
        moves = ["xdotool:mousemove --window 999 134 36", "xdotool:mousemove --window 999 640 416"]
        setting = "org.gnome.Orca.MouseReview:/org/gnome/orca/default/mouse-review/ enabled"
        enabled = "gsettings:get org.gnome.desktop.a11y.applications screen-reader-enabled"
        toggle = "xdotool:key --clearmodifiers super+alt+s"

        def write(value):
            return [f"gsettings:set {setting} {value}", f"gsettings:get {setting}"]

        # The same moves with mouse review off, before and after, are the controls.
        self.assertEqual(actions, [
            park, *moves,
            *write("true"), toggle, enabled, toggle, enabled,
            "xdotool:key --clearmodifiers Insert+h", "xdotool:key --clearmodifiers Escape",
            park, *moves,
            *write("false"), "kill:-HUP 5151",
            park, *moves,
        ])
        for mark in ("mouse-off-before", "mouse-reload", "mouse-off-after"):
            self.assertIn(f"=== {mark}\n", self.spoken)

    def test_a_second_reload_of_the_same_reader_fails_the_mouse_review_gate(self):
        # Orca 50.3 dies on it, so one SIGHUP before the gate's own is too many.
        self.assert_mouse_review_fails("after 'mouse-reload' Orca never said", extra=(
            'mark() { echo "=== $1" >>"$SPOKEN"; [ "$1" != mouse-activities ] || kill -HUP "$READER_PID"; }'))

    def test_the_mouse_review_gate_fails_if_orca_does_not_restart(self):
        for kwargs, reason in (
                ({"stuck_on": True}, "did not stop Orca for the restart"),
                ({"restarts": False}, "no new Orca (was pid 4242)"),
                ({"listens": False}, "after 'mouse-learn-8' Orca never said"),
                ({"focus_after": "org.tuna.Other"}, "Gamma lost the keyboard"),
                ({"startup_value": "false"}, "after 'mouse-activities' Orca never said")):
            with self.subTest(kwargs):
                self.assert_mouse_review_fails(reason, **kwargs)

    def test_the_mouse_review_gate_fails_if_orca_does_not_reload(self):
        self.assert_mouse_review_fails("after 'mouse-reload' Orca never said", no_reload=True)
        self.assert_mouse_review_fails("could not signal Orca (pid 5151)", hup=1)

    def test_the_mouse_review_gate_fails_if_a_target_is_spoken_with_mouse_review_off(self):
        for speaks_when, step in ((("unset", "true"), "before"), (("true", "false"), "after")):
            with self.subTest(step=step):
                self.assert_mouse_review_fails(f"Orca spoke with mouse review off {step}", speaks_when=speaks_when)

    def test_the_mouse_review_gate_needs_the_same_reader_after_the_silence(self):
        for kwargs in ({"reader_dies": True}, {"reader_after": ".screen_reader_pid = 4343"},
                       {"reader_after": '.screen_reader_state = "unavailable"'}):
            with self.subTest(kwargs):
                self.assert_mouse_review_fails("Orca (pid 5151) did not stay active", **kwargs)

    def test_the_mouse_review_gate_names_what_is_missing(self):
        for kwargs, reason in (
                ({"shell_child": ""}, "no tuna-shell-gtk child"),
                ({"showing": False}, "Activities has no showing bounds"),
                ({"gsettings_set": 1}, "failed to set Orca mouse review to true"),
                ({"reads_back": "false"}, "mouse review reads 'false' after setting it to true"),
                ({"reads_back": "true"}, "mouse review reads 'true' after setting it to false")):
            with self.subTest(kwargs):
                self.assert_mouse_review_fails(reason, **kwargs)

    def test_the_mouse_review_gate_requires_each_spoken_line(self):
        for kwargs, missing in (
                # The window title alone does not read the button under the pointer.
                ({"gamma": ["Gamma"]}, "'Gamma button'"),
                ({"gamma": ["Gamma", "Gamma", "button."]}, "'Gamma button'"),
                ({"activities": ["Activities"]}, "'toggle button not pressed.'"),
                ({"activities": ["toggle button not pressed."]}, "'Activities'")):
            with self.subTest(kwargs):
                status, _, assertions, _ = self.mouse_review(**kwargs)
                self.assertEqual(status, 1)
                self.assertTrue(assertions.startswith("G-ORCA-SPEECH-MOUSE-REVIEW fail "), assertions)
                self.assertIn(missing, assertions)

    def test_a_move_gtk_contains_blocks_passes_delivery_but_not_speech(self):
        activities = silent_move("Top Bar", 34, 16)
        # The window's surface starts its client-side shadow left of and above focused_rect.
        gamma = silent_move("Gamma", 263, 178)
        for debug, outcomes in (
                ({"activities": activities, "gamma": gamma},
                 ("blocked by GTK Contains", "blocked by GTK Contains")),
                ({"activities": activities}, ("blocked by GTK Contains", "spoken")),
                ({"gamma": gamma}, ("spoken", "blocked by GTK Contains"))):
            with self.subTest(outcomes):
                status, err, assertions, actions = self.mouse_review(debug=debug, panel_rect=[100, 20, 1280, 32])
                self.assertEqual((status, assertions.splitlines()), (0, [
                    "G-ORCA-MOUSE-REVIEW-DELIVERY pass mouse review's two moves: Activities on "
                    f"tuna-shell-gtk's top bar {outcomes[0]}, Gamma's button {outcomes[1]}; "
                    "the same moves with mouse review off spoke neither"]), err)
                # Both targets were tried, and the controls after them.
                self.assertEqual(actions.count("xdotool:mousemove --window 999 640 416"), 3)
                self.assertEqual(actions.count("kill:-HUP 5151"), 1)

    def test_any_other_silence_fails_the_mouse_review_gate(self):
        for debug, step in (
                ({"activities": []}, "mouse-activities"),
                ({"activities": silent_move("Top Bar", 34, 16, contains="True")}, "mouse-activities"),
                ({"activities": silent_move("Top Bar", 35, 16)}, "mouse-activities"),
                ({"activities": silent_move("Top Bar", 34, 16),
                  "gamma": silent_move("Top Bar", 240, 160)}, "mouse-gamma")):
            with self.subTest(debug):
                status, err, assertions, _ = self.mouse_review(debug=debug, extra=(
                    'fail() { [ ! -s "$ARTIFACTS/mouse-review-failure.json" ] || echo RECORDED >&2; '
                    'echo "$1 fail $2" >>"$ASSERTIONS"; exit 1; }'))
                self.assertEqual(status, 1, err)
                self.assertTrue(assertions.startswith(f"G-ORCA-SPEECH-MOUSE-REVIEW fail after '{step}'"),
                                assertions)
                self.assertIn("RECORDED", err)

    def test_only_the_restarted_reader_logs_orca_debug(self):
        status, err, _, _ = self.mouse_review(extra=(
            'said() { [ "$2" != mouse-reload ] || {\n'
            '  [ ! -e "$DATA_PRIV/orca/orca-customizations.py" ] && echo REMOVED >&2\n'
            '  mkdir "$ARTIFACTS/fake" "$ARTIFACTS/fake/orca"\n'
            '  : >"$ARTIFACTS/fake/orca/__init__.py"\n'
            '  printf "LEVEL_INFO = 800\\ndebugLevel = 900\\ndebugFile = None\\n" >"$ARTIFACTS/fake/orca/debug.py"\n'
            f'  PYTHONPATH="$ARTIFACTS/fake" "{sys.executable}" -c \'import runpy, sys; runpy.run_path(sys.argv[1]); \'\\\n'
            '\'from orca import debug; print("DEBUG", debug.debugLevel, debug.debugFile.name, file=sys.stderr)\' "$ARTIFACTS/loaded.py"\n'
            '}; }'))
        self.assertEqual(status, 0, err)
        self.assertIn("REMOVED", err)
        self.assertRegex(err, r"DEBUG 800 \S+/orca-mouse-debug\.log")

    def test_a_silent_mouse_review_records_what_orca_was_asked_and_did(self):
        state = ('.session_mode = "gnome" | .pointer_position = [34, 16] | .pointer_focus = "tuna-panel"')
        for step, silent in (("mouse-activities", {"activities": []}), ("mouse-gamma", {"gamma": []})):
            with self.subTest(step):
                status, err, assertions, _ = self.mouse_review(**silent, extra=(
                    f"state '{state}'\n"
                    'echo "MOUSE REVIEW: from before the mark" >"$ARTIFACTS/orca-mouse-debug.log"\n'
                    f'mark() {{ echo "=== $1" >>"$SPOKEN"; [ "$1" != {step} ] || '
                    'printf "%s\\n" "vvvvv PROCESS POINTER-MOVED EVENT vvvvv" "unrelated" '
                    '"AXComponent: [frame] contains point 34, 16: False" >>"$ARTIFACTS/orca-mouse-debug.log"; }\n'
                    'fail() { cat "$ARTIFACTS/mouse-review-failure.json" >&2; echo >&2; '
                    'echo "$1 fail $2" >>"$ASSERTIONS"; exit 1; }'))
                self.assertEqual(status, 1, err)
                self.assertIn(f"after '{step}' Orca never said", assertions)
                record = json.loads(next(line for line in err.splitlines() if line.startswith('{"point"')))
                self.assertEqual(record["session_mode"], "gnome")
                self.assertEqual(record["pointer_position"], [34, 16])
                self.assertEqual(record["pointer_focus"], "tuna-panel")
                self.assertEqual(record["panel_rect"], [0, 0, 1280, 32])
                self.assertEqual(record["shell_layers"], [{"namespace": "tuna-panel", "rect": [0, 0, 1280, 32]}])
                self.assertIn("mouse-review-children.json", assertions)
                self.assertEqual(record["activities"][0]["bounds"], [4, 2, 60, 28])
                self.assertEqual(record["orca_debug"], [
                    "vvvvv PROCESS POINTER-MOVED EVENT vvvvv",
                    "AXComponent: [frame] contains point 34, 16: False"])
                for part in ("Activities [4, 2, 60, 28]", "tuna-panel [0, 0, 1280, 32]", "session gnome",
                             "contains point 34, 16: False", "mouse-review-failure.json"):
                    self.assertIn(part, assertions)
                self.assertNotIn("from before the mark", assertions)

    def test_the_mouse_review_record_names_the_children_under_the_pointer(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "state").write_text(json.dumps(
                {"layers": [{"namespace": "tuna-panel", "rect": [100, 20, 1280, 32]}]}), encoding="utf-8")
            node = lambda depth, role, name, bounds: {
                "depth": depth, "role": role, "name": name, "showing": True, "bounds": bounds}
            (tmp / "tree").write_text(json.dumps([
                node(4, "toggle button", "Activities", [3, 3, 66, 26]),
                node(5, "panel", "", [6, 12, 42, 8]),
                node(6, "panel", "", [6, 12, 29, 8]),
                node(4, "button", "Date and Time", [0, 0, 1280, 32])]), encoding="utf-8")
            done = subprocess.run(
                [sys.executable, str(ROOT / "scripts/lib/tuna-orca-speech.py"), "mouse-record",
                 str(tmp / "state"), str(tmp / "tree"), str(tmp / "absent"), "0", "136", "36",
                 str(tmp / "out")], capture_output=True, encoding="utf-8", check=True)
            self.assertIn("under the pointer: panel [6, 12, 42, 8];", done.stdout)
            self.assertIn("Orca logged nothing about the pointer", done.stdout)
            self.assertEqual(len(json.loads((tmp / "out").read_text(encoding="utf-8"))["activities"]), 3)

    def test_the_mouse_review_gate_is_documented_and_cited_partial(self):
        header = self.PROOF[:self.PROOF.index("\nset -eu")]
        self.assertIn("G-ORCA-SPEECH-MOUSE-REVIEW", header)
        self.assertIn("G-ORCA-MOUSE-REVIEW-DELIVERY", header)
        ledger = (ROOT / "docs/parity/P-A11Y-06.md").read_text(encoding="utf-8")
        self.assertIn("\n- proof:G-ORCA-MOUSE-REVIEW-DELIVERY\n", ledger)
        # Both targets must be spoken: orca-speech installs the patched GTK 4 (#3898).
        self.assertIn("\n- proof:G-ORCA-SPEECH-MOUSE-REVIEW\n", ledger)
        self.assertIn("4.22.4+ds-0ubuntu0.2+tuna1", ledger)
        self.assertIn("\n**Status:** partial\n", ledger)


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
        # The surfaces scripts/tuna-orca-speech-proof gates, after the first
        # recording's steps so that one stays comparable.
        self.assertEqual(steps[steps.index("group-switcher-overview") + 1:], [
            "panel", "panel-next", "panel-leave",
            "search", "search-type", "search-next", "search-default",
            "search-clear", "search-close",
            "previews", "previews-first", "previews-next", "previews-back",
            "previews-up", "previews-close",
            "grid", "grid-first", "grid-next", "grid-up", "grid-close",
            "qs", "qs-next", "qs-next-2", "qs-close",
            "switcher", "switcher-next", "switcher-release",
            "notify", "notify-focus", "notify-close",
            "run-dialog", "run-dialog-close",
            "logout-dialog", "logout-tab", "logout-tab-2", "logout-close",
            "keyring-dialog", "keyring-tab", "keyring-tab-2", "keyring-close",
            "mouse-off-activities", "mouse-off-window", "mouse-review-on",
            "mouse-activities", "mouse-window",
            "lock", "lock-prompt", "lock-type", "lock-leave"])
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
                              ("'group-switcher'", "'group-switcher-overview'"),
                              ("'group-switcher-overview'", "'panel'"),
                              ("'panel-leave'", "'search'"),
                              ("'search-close'", "'previews'"),
                              ("'previews-close'", "'grid'"),
                              ("'grid-close'", "'qs'"),
                              ("'qs-close'", "'switcher'"),
                              ("'switcher-release'", "'notify'"),
                              ("'notify-close'", "'run-dialog'"),
                              ("'run-dialog-close'", "'logout-dialog'"),
                              ("'logout-close'", "'keyring-dialog'"),
                              ("'keyring-close'", "openProbe('Gamma')"),
                              ("'mouse-window'", "'lock'")):
            between = session[session.index(before):session.index(after)]
            self.assertIn("await showDesktop();", between, f"{before} to {after}")

    def test_the_keyring_prompt_is_gnomes_own_and_is_only_cancelled(self):
        source = (ROOT / "tests/gnome-reference/orca.js").read_text()
        start = source.index("await step('keyring-dialog'")
        part = source[start:source.index("await step('lock'", start)]
        self.assertIn("tuna-keyring-prompt-client.sh', 'unlock'", part)
        keys = re.findall(r"Clutter\.KEY_(\w+)", part)
        self.assertEqual(keys, ["Tab", "Tab", "Escape"])
        self.assertIn("Escape left the keyring dialog up", part)
        self.assertRegex(part, r"finally \{\s*client\?\.force_exit\(\);")
        # A failure here still records the lock screen, then fails the run.
        self.assertLess(source.index("throw keyringError", start),
                        source.index("print('GREF orca done')"))
        self.assertGreater(source.index("throw keyringError", start),
                           source.index("await step('lock-leave'"))

    def test_mouse_review_is_recorded_off_then_on_with_one_reload(self):
        source = (ROOT / "tests/gnome-reference/orca.js").read_text()
        steps = self.steps()
        on = steps.index("mouse-review-on")
        self.assertEqual(steps[on - 2:on], ["mouse-off-activities", "mouse-off-window"])
        self.assertEqual(steps[on + 1:on + 3], ["mouse-activities", "mouse-window"])
        # Orca 50.3 does not survive a second SIGHUP.
        self.assertEqual(source.count("kill -HUP"), 1)
        lock = source.index("await step('lock-leave'")
        self.assertGreater(source.index("throw mouseError"), lock)
        self.assertLess(source.index("throw mouseError"), source.index("print('GREF orca done')"))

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
