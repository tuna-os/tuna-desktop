#!/usr/bin/env python3
"""Unit tests for tuna-focus-points.py, the focus-policy proof's targeting."""
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "focus_points", Path(__file__).with_name("tuna-focus-points.py")
)
focus_points = importlib.util.module_from_spec(spec)
spec.loader.exec_module(focus_points)


def state(**overrides):
    doc = {
        "active_workspace": 1,
        "focused": 2,
        "minimized": [],
        "stacking": [1, 2],
        "windows": [
            {"id": 1, "workspace": 1, "rect": [100, 100, 400, 300]},
            {"id": 2, "workspace": 1, "rect": [150, 150, 400, 300]},
        ],
        "layers": [
            {"namespace": "tuna-panel", "rect": [0, 0, 1280, 32]},
            {"namespace": "tuna-shell-overview", "rect": [0, 0, 1280, 800]},
        ],
    }
    doc.update(overrides)
    return doc


def run(doc, *args):
    with tempfile.NamedTemporaryFile("w", suffix=".json") as file:
        json.dump(doc, file)
        file.flush()
        printed = []
        original = print
        focus_points.print = lambda *values: printed.append(" ".join(map(str, values)))
        try:
            status = focus_points.main(["tuna-focus-points.py", file.name, *args])
        finally:
            focus_points.print = original
        return status, printed


class FocusPoints(unittest.TestCase):
    def test_beneath_finds_a_point_where_the_lower_window_is_topmost(self):
        status, printed = run(state(), "beneath", "1", "2")
        self.assertEqual(status, 0)
        window, x, y = map(int, printed[0].split())
        self.assertEqual(window, 1)
        self.assertTrue(100 + 24 <= x < 150 or 100 + 60 <= y < 150)
        self.assertFalse(150 <= x < 550 and 150 <= y < 450, "inside the upper window")

    def test_beneath_skips_the_focused_the_top_and_unlisted_windows(self):
        self.assertEqual(run(state(focused=1), "beneath", "1", "2")[0], 1)
        self.assertEqual(run(state(), "beneath", "2")[0], 1)

    def test_visible_bottom_right_third_stays_inside_that_third(self):
        status, printed = run(state(), "visible", "2", "br")
        self.assertEqual(status, 0)
        x, y = map(int, printed[0].split())
        self.assertGreater(x, 150 + 2 * 400 // 3)
        self.assertGreater(y, 150 + 2 * 300 // 3)

    def test_desktop_avoids_windows_and_the_panel_but_not_full_output_chrome(self):
        status, printed = run(state(), "desktop", "1280", "800")
        self.assertEqual(status, 0)
        x, y = map(int, printed[0].split())
        for rect in ([100, 100, 400, 300], [150, 150, 400, 300], [0, 0, 1280, 32]):
            self.assertFalse(focus_points.inside(rect, x, y))

    def test_other_workspaces_and_minimized_windows_do_not_occlude(self):
        doc = state(minimized=[2])
        self.assertEqual(run(doc, "beneath", "1", "2")[0], 1, "1 is now on top")
        doc = state(stacking=[1, 2, 3])
        doc["windows"].append({"id": 3, "workspace": 2, "rect": [0, 0, 1280, 800]})
        self.assertEqual(run(doc, "beneath", "1")[0], 0)

    def test_the_upper_windows_resize_handles_occlude_the_lower_window(self):
        # The full proof's layout: the upper window's input region reaches
        # 12 px past its rectangle, where the pointer resizes it (P-WM-04).
        doc = state(stacking=[1, 2], focused=2)
        doc["windows"] = [
            {"id": 1, "workspace": 1, "rect": [470, 356, 640, 420],
             "surface_rect": [445, 331, 690, 470], "input_rect": [458, 344, 664, 444]},
            {"id": 2, "workspace": 1, "rect": [50, 32, 640, 420],
             "surface_rect": [25, 7, 690, 470], "input_rect": [38, 20, 664, 444]},
        ]
        status, printed = run(doc, "beneath", "1", "2")
        self.assertEqual(status, 0)
        window, x, y = map(int, printed[0].split())
        self.assertEqual(window, 1)
        self.assertFalse(focus_points.inside([38, 20, 664, 444], x, y), "in the upper window's handles")
        status, printed = run(doc, "desktop", "1280", "800")
        self.assertEqual(status, 0)
        x, y = map(int, printed[0].split())
        for rect in ([458, 344, 664, 444], [38, 20, 664, 444]):
            self.assertFalse(focus_points.inside(rect, x, y))

    def test_stroke_stays_on_the_window_over_its_whole_length(self):
        status, printed = run(state(), "stroke", "1", "20")
        self.assertEqual(status, 0)
        x, y, dx, dy = map(int, printed[0].split())
        self.assertIn((dx, dy), ((1, 0), (0, 1)))
        for step in range(21):
            at = (str(x + dx * step), str(y + dy * step))
            self.assertEqual(run(state(), "at", *at), (0, ["1"]), at)

    def test_stroke_turns_down_a_narrow_strip_and_fails_without_room(self):
        # 12 px of window 1 shows on its left, inside its edge margin: only
        # an upright stroke fits; then 0 px, where none does.
        doc = state()
        doc["windows"][1]["rect"] = [136, 100, 400, 300]
        status, printed = run(doc, "stroke", "1", "20")
        self.assertEqual((status, printed[0].split()[2:]), (0, ["0", "1"]))
        self.assertEqual(run(doc, "stroke", "1", "400")[0], 1)
        doc["windows"][1]["rect"] = [100, 100, 400, 300]
        self.assertEqual(run(doc, "stroke", "1", "20"), (1, []))

    def test_at_names_the_topmost_window_only(self):
        self.assertEqual(run(state(), "at", "200", "200"), (0, ["2"]))
        self.assertEqual(run(state(), "at", "120", "200"), (0, ["1"]))
        self.assertEqual(run(state(), "at", "600", "700"), (1, []), "the desktop")
        self.assertEqual(run(state(), "at", "120", "10"), (1, []), "the panel")

    def test_a_surface_without_an_input_region_takes_the_pointer_over_all_of_it(self):
        window = {"id": 1, "rect": [100, 100, 400, 300], "surface_rect": [80, 80, 440, 340],
                  "input_rect": None}
        self.assertTrue(focus_points.takes_pointer(window, 85, 85))
        self.assertFalse(focus_points.takes_pointer(window, 79, 85))
        self.assertTrue(focus_points.takes_pointer({"id": 1, "rect": [100, 100, 400, 300]}, 100, 100))


if __name__ == "__main__":
    unittest.main()
