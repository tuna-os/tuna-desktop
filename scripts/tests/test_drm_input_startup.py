#!/usr/bin/env python3
"""Unit tests of tuna-drm-smoke's input checks: D-INPUT-AT-STARTUP's
(scripts/lib/drm_input_startup.py) and D-TOUCHPAD-PINCH-HOLD's comparison
of a fling with a held one (scripts/lib/drm_touchpad_fling.py, #593).

The old-behaviour case is the state main's drm-smoke main session wrote
(run 44856969073): `input_devices` empty although the runner had a mouse
and a keyboard, which its tablet session listed once a hotplug woke
libinput. These tests do not substitute for the drm-smoke lane.
"""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/lib/drm_input_startup.py"
sys.path.insert(0, str(ROOT / "scripts/lib"))
import drm_input_startup as startup  # noqa: E402
import drm_touchpad_fling as fling  # noqa: E402

NAME = "Tuna startup mouse"
HOST = [{"name": "Microsoft Vmbus HID-compliant Mouse", "kind": "pointer"},
        {"name": "AT Translated Set 2 keyboard", "kind": "other"}]


def run_check(state):
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as stream:
        json.dump(state, stream)
    try:
        return subprocess.run([sys.executable, str(SCRIPT), "check", stream.name, NAME],
                              capture_output=True, text=True)
    finally:
        Path(stream.name).unlink()


class Check(unittest.TestCase):
    def test_lists_the_device_present_before_startup(self):
        state = {"input_devices": HOST + [{"name": NAME, "kind": "pointer"}]}
        self.assertIsNone(startup.problem(state, NAME))
        result = run_check(state)
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("listed as pointer among 3 input devices", result.stdout)

    def test_old_behaviour_lists_no_device_at_all(self):
        # main's run 44856969073, compositor-state.json: input_devices [].
        state = {"input_devices": []}
        self.assertIn("is not among the input devices []", startup.problem(state, NAME))
        self.assertEqual(run_check(state).returncode, 1)

    def test_host_devices_alone_do_not_pass(self):
        self.assertIsNotNone(startup.problem({"input_devices": HOST}, NAME))

    def test_a_missing_or_partial_state_fails(self):
        self.assertEqual(startup.problem({}, NAME), "the state has no input_devices")
        self.assertEqual(run_check({}).returncode, 1)
        result = subprocess.run([sys.executable, str(SCRIPT), "check", "/nonexistent.json", NAME],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("no compositor state", result.stdout)

    def test_usage(self):
        result = subprocess.run([sys.executable, str(SCRIPT)], capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)


SMOKE = ROOT / "scripts/tuna-drm-smoke"
OPEN_PIPE = 'exec 7>"$ARTIFACTS/startup-device.fifo"'


def background_jobs_while_the_pipe_is_open(text):
    """Every command tuna-drm-smoke starts in the background between
    opening the startup mouse's pipe (fd 7) and closing it, as one logical
    line (backslash continuations joined)."""
    logical, current = [], ""
    for line in text.splitlines():
        if line.endswith("\\"):
            current += line[:-1].rstrip() + " "
            continue
        logical.append((current + line).strip())
        current = ""
    start = logical.index(OPEN_PIPE)
    end = next(i for i in range(start + 1, len(logical)) if logical[i] == "exec 7>&-")
    return [line for line in logical[start + 1:end]
            if line.endswith("&") and not line.endswith("&&")]


class PipeHolders(unittest.TestCase):
    """The holder unplugs the mouse when the pipe reaches end-of-file, so a
    background process started while fd 7 is open must not inherit it: on
    run 44875566230 the compositor and its shell kept it open, the mouse
    never unplugged and the job hung until it was cancelled."""

    def test_background_jobs_close_the_startup_pipe(self):
        jobs = background_jobs_while_the_pipe_is_open(SMOKE.read_text())
        self.assertTrue(any("tuna-compositor" in job for job in jobs), jobs)
        for job in jobs:
            with self.subTest(job=job[:80]):
                self.assertIn("7>&-", job)

    def test_the_check_catches_an_inherited_pipe(self):
        hung = "\n".join([
            OPEN_PIPE,
            'env A=1 \\',
            '    "$ROOT/target/debug/tuna-compositor" --backend drm >"$LOG" 2>&1 &',
            'exec 7>&-',
        ])
        jobs = background_jobs_while_the_pipe_is_open(hung)
        self.assertEqual(len(jobs), 1)
        self.assertNotIn("7>&-", jobs[0])

    def test_the_unplug_wait_is_bounded(self):
        text = SMOKE.read_text()
        unplug = text[text.index("# Unplug it now"):text.index('sleep 2\n[ -s "$CSTATE" ]')]
        self.assertIn("not unplugged within 10 s", unplug)
        self.assertLess(unplug.index('-gt "$end"'), unplug.index('wait "$STARTUP_DEVICE_PID"'))


def fling_records(moving_ms, hold_at=None, moves_on=False, began=1000.0):
    """What tuna-touchpad-client.py --effects logs of a 100 ms scroll that
    lifts, then coasts for `moving_ms` in 16 ms frames; a two-finger hold
    begins `hold_at` ms after the lift and stops it, unless `moves_on`."""
    lift = began + 100
    records = [{"event": "offset", "y": step * 40.0, "t": began + step * 10} for step in range(1, 10)]
    records.append({"event": "scroll-stop", "t": lift})
    y, after = 360.0, 16
    while after <= moving_ms and (hold_at is None or moves_on or after <= hold_at):
        y += 20.0
        records.append({"event": "offset", "y": y, "t": lift + after})
        after += 16
    if hold_at is not None:
        records += [{"event": "touchpad-hold", "phase": phase, "fingers": 2, "t": lift + at}
                    for phase, at in (("begin", hold_at), ("end", hold_at + 500))]
    return sorted(records, key=lambda record: record["t"])


class TouchpadFling(unittest.TestCase):
    CONTROL = fling_records(1600)

    def rejected(self, control, held, reason):
        found = fling.problems(control, held)
        self.assertTrue(any(reason in problem for problem in found), found)

    def test_a_hold_that_stops_the_fling_is_accepted(self):
        self.assertEqual(fling.problems(self.CONTROL, fling_records(1600, hold_at=250)), [])

    def test_a_stop_merged_with_the_last_scroll_is_the_lift(self):
        # GDK merges a frame's scroll events: the stop then carries their
        # distance and is logged before the only offset change they make.
        def merged(**options):
            return [r for r in fling_records(1600, **options) if r["event"] != "offset" or r["t"] > 1100]
        self.assertEqual(fling.problems(merged(), merged(hold_at=250)), [])

    def test_one_frame_after_the_hold_is_allowed(self):
        held = fling_records(1600, hold_at=250)
        held.append({"event": "offset", "y": 9000.0, "t": 1100 + 250 + 16})
        self.assertEqual(fling.problems(self.CONTROL, held), [])

    def test_an_offset_moving_on_after_the_hold_is_rejected(self):
        self.rejected(self.CONTROL, fling_records(1600, hold_at=250, moves_on=True), "kept moving")

    def test_a_fling_that_resumes_as_the_hold_lifts_is_rejected(self):
        held = fling_records(1600, hold_at=250)
        held.append({"event": "offset", "y": 9000.0, "t": 1100 + 800})
        self.rejected(self.CONTROL, held, "kept moving")

    def test_a_control_that_never_went_kinetic_is_rejected(self):
        self.rejected(fling_records(0), fling_records(1600, hold_at=250), "control fling")
        self.rejected([], fling_records(1600, hold_at=250), "control fling")

    def test_a_control_at_rest_by_the_time_of_the_hold_is_rejected(self):
        self.rejected(fling_records(600), fling_records(1600, hold_at=580), "no longer moving")

    def test_no_hold_is_rejected(self):
        self.rejected(self.CONTROL, fling_records(1600), "no two-finger hold")

    def test_a_hold_before_the_lift_is_not_the_hold(self):
        early = [{"event": "touchpad-hold", "phase": "begin", "fingers": 2, "t": 990.0}]
        self.rejected(self.CONTROL, early + fling_records(1600), "no two-finger hold")

    def test_a_hold_after_the_fling_ended_is_rejected(self):
        self.rejected(self.CONTROL, fling_records(300, hold_at=900), "already at rest")

    def test_the_command_compares_two_parts_of_one_log(self):
        def run(held):
            with tempfile.TemporaryDirectory() as directory:
                log = Path(directory) / "client.jsonl"
                records = [{"event": "ready"}] + self.CONTROL + held
                log.write_text("".join(json.dumps(record) + "\n" for record in records))
                return subprocess.run(
                    [sys.executable, str(ROOT / "scripts/lib/drm_touchpad_fling.py"), str(log),
                     "1", str(1 + len(self.CONTROL))], capture_output=True, text=True)
        stopped = run(fling_records(1600, hold_at=250, began=9000.0))
        self.assertEqual(stopped.returncode, 0, stopped.stdout + stopped.stderr)
        self.assertIn("hold began 250 ms after", stopped.stdout)
        ignored = run(fling_records(1600, hold_at=250, moves_on=True, began=9000.0))
        self.assertEqual(ignored.returncode, 1)
        self.assertIn("kept moving", ignored.stdout)


if __name__ == "__main__":
    unittest.main()
