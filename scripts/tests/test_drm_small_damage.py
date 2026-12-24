#!/usr/bin/env python3
"""Unit tests of scripts/lib/drm_small_damage.py (D-SMALL-DAMAGE)."""

import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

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


def line(rest):
    return f"tuna-redraw-stats: seconds=10.5 frames=81 {rest}".rstrip() + "\n"


class RedrawStats(unittest.TestCase):
    CLIENT = "org.tunaos.SmallDamage"

    def test_only_the_clients_commits_pass(self):
        # 80 animation commits and the one that opened the window.
        m.judge_stats(line(f"{self.CLIENT}=81"), 81)

    def test_a_missing_line_fails(self):
        for text in ("", "tuna-compositor: drm: output\n", "tuna-redraw-stats: seconds=1"):
            with self.assertRaisesRegex(m.GateError, "no tuna-redraw-stats line"):
                m.judge_stats(text, 81)

    def test_any_other_surface_committing_fails(self):
        for other in ("layer:tuna-panel=1", "(unnamed)=3", "org.example.App=1", "(others)=1"):
            with self.assertRaisesRegex(m.GateError, "something else committed"):
                m.judge_stats(line(f"{self.CLIENT}=81 {other}"), 81)

    def test_the_clients_commits_are_accounted_for(self):
        for rest in (f"{self.CLIENT}=80", f"{self.CLIENT}=82", ""):
            with self.assertRaisesRegex(m.GateError, "expected 81"):
                m.judge_stats(line(rest), 81)

    def test_a_window_that_ends_mid_animation_is_summed_with_the_next(self):
        m.judge_stats(line(f"{self.CLIENT}=80") + line(f"{self.CLIENT}=1"), 81)
        with self.assertRaisesRegex(m.GateError, "something else committed"):
            m.judge_stats(line(f"{self.CLIENT}=80") + line(f"{self.CLIENT}=1 layer:tuna-panel=1"), 81)

    def test_only_complete_lines_after_the_offset_are_read(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "compositor.log"
            log.write_text(line("a=1"))
            offset = log.stat().st_size
            self.assertEqual(m.stats_since(log, offset), "")
            with log.open("a") as out:
                out.write("noise\n" + line("b=2") + "tuna-redraw-stats: seconds=")
            self.assertEqual(m.stats_since(log, offset), line("b=2"))


    def test_a_window_another_event_already_reported_is_not_waited_for_again(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "compositor.log"
            log.write_text(line(f"{self.CLIENT}=81"))
            options = SimpleNamespace(compositor_log=log, client_pid=1)
            with mock.patch.object(m.os, "kill") as kill, mock.patch.object(m, "TIMEOUT_S", 0):
                m.poke(options, 0)
            kill.assert_called_once_with(1, m.signal.SIGUSR2)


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
