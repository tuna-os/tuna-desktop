#!/usr/bin/env python3
"""Unit tests for runa/gpu: the frame times it reads out of a Wayland trace."""
import importlib.machinery
import importlib.util
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).resolve().parents[2] / "runa/gpu"
loader = importlib.machinery.SourceFileLoader("runa_gpu", str(SCRIPT))
spec = importlib.util.spec_from_loader("runa_gpu", loader)
gpu = importlib.util.module_from_spec(spec)
loader.exec_module(gpu)


def old(ms, message):
    """A line as libwayland 1.22 prints it."""
    return f"[{ms:11.3f}]  -> {message}\n"


def new(ms, message):
    """A line as libwayland 1.26 prints it, ms after midnight."""
    seconds = ms / 1000
    stamp = f"{int(seconds // 3600):02}:{int(seconds // 60 % 60):02}:{seconds % 60:09.6f}"
    return f"[{stamp}] {{mesa vk surface queue}}  -> {message}\n"


def frame(line, ms, surface=3, mark="#"):
    return (line(ms, f"wl_surface{mark}{surface}.attach(wl_buffer{mark}9, 0, 0)")
            + line(ms, f"wl_surface{mark}{surface}.commit()"))


def openings(line, starts, gaps=(16, 17, 16, 40)):
    """A frame at each start and after each of the gaps."""
    text = ""
    for start in starts:
        for offset in (0, *(sum(gaps[:n + 1]) for n in range(len(gaps)))):
            text += frame(line, start + offset)
    return text


class FrameTimes(unittest.TestCase):
    PRESSES = [1000 + 600 * n for n in range(6)]

    def clocks(self, *presses):
        """What each clock libwayland may use read at the presses."""
        return [(86_400_000, list(presses)), (2**32 / 1000, [p + 123_456 for p in presses])]

    def test_idle_gaps_between_openings_are_not_frame_times(self):
        for line in (old, new):
            with self.subTest(line.__name__):
                trace = openings(line, [p + 5 for p in self.PRESSES])
                # The clock in the bar, long after an animation.
                trace += frame(line, 1590)
                found = gpu.frame_times(trace, self.clocks(*self.PRESSES))
                self.assertEqual(found, {"seen": 31, "frames": 30, "intervals": 24,
                                         "median": 16.5, "p95": 40.0, "worst": 40.0})

    def test_the_time_of_day_is_utc(self):
        # 2026-12-25 06:58:20.962505 UTC, as libwayland 1.26 stamped it under TZ=Asia/Tokyo.
        trace = ("[06:58:20.962503] {Default Queue}  -> wl_surface#3.attach(wl_buffer#5, 0, 0)\n"
                 "[06:58:20.962505] {Default Queue}  -> wl_surface#3.commit()\n")
        press = 1798181900.9
        self.assertEqual(gpu.frame_times(trace, gpu.clocks([(press, 5.0)]))["frames"], 1)

    def test_a_stall_inside_an_animation_counts(self):
        trace = openings(new, self.PRESSES, gaps=(16, 16, 16, 300))
        found = gpu.frame_times(trace, self.clocks(*self.PRESSES))
        self.assertEqual(found["worst"], 300.0)

    def test_the_clock_is_the_one_the_frames_fit(self):
        trace = openings(old, [p + 123_456 for p in self.PRESSES])
        self.assertEqual(gpu.frame_times(trace, self.clocks(*self.PRESSES))["intervals"], 24)

    def test_the_clock_may_wrap(self):
        trace = frame(new, 86_399_990) + frame(new, 6)
        found = gpu.frame_times(trace, [(86_400_000, [86_399_980])])
        self.assertEqual((found["frames"], found["intervals"]), (2, 1))

    def test_each_surface_on_its_own(self):
        trace = "".join(frame(old, p + at, surface, "@") for p in self.PRESSES
                        for at, surface in ((0, 3), (2, 4), (16, 3), (18, 4)))
        found = gpu.frame_times(trace, self.clocks(*self.PRESSES))
        self.assertEqual((found["intervals"], found["median"], found["worst"]), (12, None, None))
        trace = "".join(frame(old, p + at, surface, "@") for p in self.PRESSES
                        for at, surface in ((0, 3), (2, 4), (16, 3), (18, 4), (32, 3), (34, 4)))
        found = gpu.frame_times(trace, self.clocks(*self.PRESSES))
        self.assertEqual((found["intervals"], found["median"], found["worst"]), (24, 16.0, 16.0))

    def test_commits_without_a_new_picture_are_no_frames(self):
        trace = frame(new, 1000) + new(1010, "wl_surface#3.commit()")
        trace += new(1020, "wl_surface#3.attach(nil, 0, 0)") + new(1020, "wl_surface#3.commit()")
        # A new surface under an old one's number is another surface.
        trace += new(1030, "wl_surface#3.destroy()") + frame(new, 1040)
        found = gpu.frame_times(trace, self.clocks(1000))
        self.assertEqual((found["seen"], found["intervals"]), (2, 0))

    def test_a_shell_with_no_frames(self):
        for trace in ("", "a warning\n" + new(1000, "wl_display#1.sync(new id wl_callback#3)")):
            found = gpu.frame_times(trace, self.clocks(*self.PRESSES))
            self.assertEqual(found, {"seen": 0, "frames": 0, "intervals": 0,
                                     "median": None, "p95": None, "worst": None})

    def test_the_table_says_when_there_are_too_few(self):
        rows = [{"shell": "gtk", "scale": 1.0, "seen": 40, "frames": 30, "intervals": 24,
                 "median": 16.5, "p95": 40.0, "worst": 41.0},
                {"shell": "runa", "scale": 2.0, "seen": 0, "frames": 0, "intervals": 0,
                 "median": None, "p95": None, "worst": None}]
        text = "\n".join(gpu.frame_table(rows))
        self.assertIn("| gtk | 1.0 | 30 | 16.5 ms | 40.0 ms | 41.0 ms |", text)
        self.assertIn("| runa | 2.0 | 0 | too few | too few | too few |", text)


if __name__ == "__main__":
    unittest.main()
