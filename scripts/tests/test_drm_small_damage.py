#!/usr/bin/env python3
"""Unit tests of scripts/lib/drm_small_damage.py (D-SMALL-DAMAGE)."""

import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "lib"))
import drm_small_damage as m  # noqa: E402


class Judge(unittest.TestCase):
    def test_one_frame_per_commit_and_one_in_flight_pass(self):
        for frames in (80, 81):
            m.judge_busy(80, frames)

    def test_extra_frames_fail(self):
        with self.assertRaisesRegex(m.GateError, "82 frames for 80 commits"):
            m.judge_busy(80, 82)

    def test_an_invisible_client_does_not_pass(self):
        with self.assertRaises(m.GateError):
            m.judge_busy(80, 39)
        with self.assertRaises(m.GateError):
            m.judge_busy(0, 0)

    def test_idle_allows_only_the_frame_in_flight(self):
        m.judge_idle(0)
        m.judge_idle(1)
        for frames in (-1, 2):
            with self.assertRaises(m.GateError):
                m.judge_idle(frames)


class Clock(unittest.TestCase):
    def test_a_window_never_crosses_the_minute_the_clock_redraws_on(self):
        self.assertEqual(m.clock_wait(120.0 + 5, 20), 0)
        # Too close to the next minute: wait until just after it.
        self.assertEqual(m.clock_wait(120.0 + 50, 20), 12)
        # Right on the tick: let its frame pass first.
        self.assertEqual(m.clock_wait(120.0 + 0.5, 20), 1.5)


class Logs(unittest.TestCase):
    def test_the_commit_count_is_the_clients_done_line(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "client.log"
            self.assertIsNone(m.done_commits(log))
            log.write_text("READY\nFRAMES 10\nDONE 8")
            self.assertIsNone(m.done_commits(log))
            log.write_text("READY\nFRAMES 10\nDONE 80\n")
            self.assertEqual(m.done_commits(log), 80)

    def test_the_frame_counter_is_read_from_the_state(self):
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory) / "state.json"
            state.write_text(json.dumps({"rendered_frames": 7}))
            self.assertEqual(m.rendered_frames(state), 7)
            state.write_text("{}")
            with self.assertRaises(m.GateError):
                m.rendered_frames(state)


if __name__ == "__main__":
    unittest.main()
