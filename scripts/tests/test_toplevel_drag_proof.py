#!/usr/bin/python3
"""Parser/geometry regression checks; these are not browser journey receipts."""
from pathlib import Path
import runpy
import unittest


HELPER = runpy.run_path(str(Path(__file__).resolve().parents[1] / "tuna-toplevel-drag-proof"))


class ToplevelDragProofTests(unittest.TestCase):
    def test_requires_actual_protocol_requests_not_a_global_or_fallback(self):
        counts = HELPER["trace_counts"]('''
[1] wl_registry#2.global(37, "xdg_toplevel_drag_manager_v1", 1)
[2] -> wl_registry#2.bind(37, "xdg_toplevel_drag_manager_v1", 1, new id [unknown]#10)
[3] -> zcr_extended_drag_v1#11.drag(12)
[4] fake_attach_record=true
''')
        self.assertEqual(counts, {"create": 0, "attach": 0, "drop": 0, "cancel": 0})

    def test_counts_real_wayland_debug_messages(self):
        counts = HELPER["trace_counts"]('''
[1] -> xdg_toplevel_drag_manager_v1#10.get_xdg_toplevel_drag(new id xdg_toplevel_drag_v1#12, wl_data_source#11)
[2] -> xdg_toplevel_drag_v1#12.attach(xdg_toplevel#13, 90, 18)
[3] wl_data_source#11.dnd_drop_performed()
[4] wl_data_source#11.cancelled()
''')
        self.assertEqual(counts, {"create": 1, "attach": 1, "drop": 1, "cancel": 1})

    def test_window_must_follow_both_pointer_axes(self):
        follows = HELPER["following"]
        self.assertTrue(follows([20, 30, 800, 600], [100, 70, 800, 600], (80, 40)))
        self.assertFalse(follows([20, 30, 800, 600], [20, 30, 800, 600], (80, 40)))
        self.assertFalse(follows([20, 30, 800, 600], [100, 30, 800, 600], (80, 40)))
        self.assertFalse(follows([20, 30, 800, 600], [180, 110, 800, 600], (80, 40)))

    def test_a_snapshot_from_before_the_move_is_not_its_result(self):
        at = HELPER["pointer_at"]
        self.assertFalse(at({"pointer_position": [711.0, 973.0]}, 850, 550))
        self.assertFalse(at({"pointer_position": [850.0, 973.0]}, 850, 550))
        self.assertTrue(at({"pointer_position": [850.0, 550.0]}, 850, 550))

    def test_the_tab_leaves_a_column_by_its_side_and_a_floating_window_below(self):
        points = HELPER["tear_points"]
        self.assertEqual(points([200, 100, 800, 600], 110, 18, False)[-1], (335, 778))
        column = points([12, 40, 940, 1148], 110, 18, True)
        self.assertEqual(column[-1], (1012, 614))
        self.assertTrue(all(y < 1188 for _, y in column))
        self.assertEqual(points([12, 40, 1896, 1148], 110, 18, True)[-1][0], 1880)

    def test_a_dropped_column_is_left_of_the_other_at_its_height(self):
        first = HELPER["dropped_first"]
        self.assertTrue(first([12, 40, 940, 1148], [964, 40, 940, 1148]))
        self.assertFalse(first([964, 40, 940, 1148], [12, 40, 940, 1148]))
        # Still floating where the pointer left it.
        self.assertFalse(first([12, 300, 800, 600], [964, 40, 940, 1148]))

    def test_the_browser_keeps_its_sandbox_unless_asked(self):
        required = ["--browser", "/b", "--compositor-pid", "1", "--state", "/s", "--artifacts", "/a",
                    "--input-display", ":9", "--wayland-display", "w", "--source-revision", "0" * 40,
                    "--source-status", "/g"]
        parse = HELPER["argument_parser"]().parse_args
        for extra, expected in (([], False), (["--browser-no-sandbox"], True)):
            with self.subTest(extra):
                args = parse(required + extra)
                self.assertEqual(args.browser_no_sandbox, expected)
                command = HELPER["browser_command"]("/b", "/p", ["file:///A"], args.browser_no_sandbox)
                self.assertEqual("--no-sandbox" in command, expected)
                # The gate is about the protocol: always the real feature,
                # and nothing after the fixtures it opens.
                self.assertIn("--enable-features=WaylandXdgToplevelDrag", command)
                self.assertEqual(command[-1], "file:///A")


if __name__ == "__main__":
    unittest.main()
