#!/usr/bin/env python3
"""Unit tests for scripts/lib/startup_anim_proof.py."""
import importlib.machinery
import importlib.util
import unittest
from pathlib import Path

_loader = importlib.machinery.SourceFileLoader(
    "startup_anim_proof", str(Path(__file__).with_name("startup_anim_proof.py"))
)
_spec = importlib.util.spec_from_loader(_loader.name, _loader)
m = importlib.util.module_from_spec(_spec)
_loader.exec_module(m)


class StartupAnimProofTests(unittest.TestCase):
    def test_full_motion_timeline_and_layer_positions(self):
        # Resting search_y = 44, dash_y = 800 - 84 - 12 = 704.
        op0, sy0, dy0, done0 = m.expected_layer_ys(0, search_h=40, dash_h=84)
        self.assertEqual((op0, sy0, dy0, done0), (0.0, -40, 800, False))

        # 250 ms: ease-out-quad = 0.75; search 75% down, dash still off-screen.
        op250, sy250, dy250, done250 = m.expected_layer_ys(250, search_h=40, dash_h=84)
        self.assertAlmostEqual(op250, 0.75)
        self.assertEqual((sy250, dy250, done250), (23, 800, False))

        # 500 ms: search landed at 44, opacity 1.0, dash still waiting at 800.
        op500, sy500, dy500, done500 = m.expected_layer_ys(500, search_h=40, dash_h=84)
        self.assertEqual((op500, sy500, dy500, done500), (1.0, 44, 800, False))

        # 750 ms: dash rises 75% from 800 toward 704 -> 728.
        op750, sy750, dy750, done750 = m.expected_layer_ys(750, search_h=40, dash_h=84)
        self.assertEqual((op750, sy750, dy750, done750), (1.0, 44, 728, False))

        # 1000 ms: both settled.
        op1000, sy1000, dy1000, done1000 = m.expected_layer_ys(1000, search_h=40, dash_h=84)
        self.assertEqual((op1000, sy1000, dy1000, done1000), (1.0, 44, 704, True))

    def test_reduced_motion_and_animations_off_and_slowdown(self):
        # Reduced motion: fades only, both in resting place from 0 ms.
        op0, sy0, dy0, done0 = m.expected_layer_ys(0, search_h=40, dash_h=84, fades=True, moves=False)
        self.assertEqual((op0, sy0, dy0, done0), (0.0, 44, 704, False))
        op250, sy250, dy250, done250 = m.expected_layer_ys(250, search_h=40, dash_h=84, fades=True, moves=False)
        self.assertAlmostEqual(op250, 0.75)
        self.assertEqual((sy250, dy250, done250), (44, 704, False))
        op500, sy500, dy500, done500 = m.expected_layer_ys(500, search_h=40, dash_h=84, fades=True, moves=False)
        self.assertEqual((op500, sy500, dy500, done500), (1.0, 44, 704, True))

        # Animations off: instant at 0 ms.
        self.assertEqual(
            m.expected_layer_ys(0, search_h=40, dash_h=84, fades=False, moves=False),
            (1.0, 44, 704, True),
        )

        # Slowdown factor 2: 250 ms point is at 500 ms, 750 ms point at 1500 ms.
        self.assertEqual(
            m.expected_layer_ys(500, search_h=40, dash_h=84, slowdown=2.0),
            (0.75, 23, 800, False),
        )
        self.assertEqual(
            m.expected_layer_ys(1500, search_h=40, dash_h=84, slowdown=2.0),
            (1.0, 44, 728, False),
        )
        self.assertEqual(
            m.expected_layer_ys(2000, search_h=40, dash_h=84, slowdown=2.0),
            (1.0, 44, 704, True),
        )

    def test_docked_mode_keeps_dash_in_place_while_fading(self):
        op0, sy0, dy0, done0 = m.expected_layer_ys(0, search_h=40, dash_h=84, docked=True)
        self.assertEqual((op0, sy0, dy0, done0), (0.0, -40, 716, False))
        op250, sy250, dy250, done250 = m.expected_layer_ys(250, search_h=40, dash_h=84, docked=True)
        self.assertEqual((op250, sy250, dy250, done250), (0.75, 23, 716, False))

    def test_pixel_blend_and_contrast_helpers(self):
        backdrop = (34, 34, 38)
        search_settled = (64, 64, 69)
        self.assertTrue(m.rgb_distinct(backdrop, search_settled, 20))
        self.assertEqual(m.blend_rgb(backdrop, search_settled, 0.75), (56, 56, 61))
        m.assert_rgb_close((57, 57, 61), m.blend_rgb(backdrop, search_settled, 0.75), "quarter")
        with self.assertRaises(AssertionError):
            m.assert_rgb_close((34, 34, 38), (56, 56, 61), "mismatch")

    def test_session_ready_uses_gtk_panel_namespace(self):
        # A live-shaped state doc: the GTK shell advertises its panel as
        # "tuna-panel". The legacy "tuna-shell-panel" never appears under
        # tuna-shell-gtk, so a doc with only the legacy panel is not ready.
        doc = {
            "animation_clock_manual": True,
            "overview_open": True,
            "overview_progress": 1.0,
            "layers": [
                {"namespace": "tuna-shell-overview", "rect": [540, -40, 200, 200]},
                {"namespace": "tuna-shell-dash", "rect": [540, 700, 200, 200]},
                {"namespace": "tuna-panel", "rect": [0, 0, 1280, 32]},
            ],
        }
        self.assertTrue(m.session_ready(doc))
        legacy = dict(doc)
        legacy["layers"] = [
            {"namespace": "tuna-shell-overview", "rect": [540, -40, 200, 200]},
            {"namespace": "tuna-shell-dash", "rect": [540, 700, 200, 200]},
            {"namespace": "tuna-shell-panel", "rect": [0, 0, 1280, 32]},
        ]
        self.assertFalse(m.session_ready(legacy))

    def test_session_ready_requires_overview_and_manual_clock(self):
        base = {
            "animation_clock_manual": True,
            "overview_open": True,
            "overview_progress": 1.0,
            "layers": [
                {"namespace": "tuna-shell-overview", "rect": [540, -40, 200, 200]},
                {"namespace": "tuna-shell-dash", "rect": [540, 700, 200, 200]},
                {"namespace": "tuna-panel", "rect": [0, 0, 1280, 32]},
            ],
        }
        self.assertFalse(m.session_ready({**base, "animation_clock_manual": False}))
        self.assertFalse(m.session_ready({**base, "overview_open": False}))
        self.assertFalse(m.session_ready({**base, "overview_progress": 0.5}))
        no_dash = {**base, "layers": [layer for layer in base["layers"] if layer["namespace"] != "tuna-shell-dash"]}
        self.assertFalse(m.session_ready(no_dash))
        # A desktop-first session needs no overview.
        self.assertTrue(m.session_ready({**base, "overview_open": False}, startup_overview=False))


if __name__ == "__main__":
    unittest.main()
