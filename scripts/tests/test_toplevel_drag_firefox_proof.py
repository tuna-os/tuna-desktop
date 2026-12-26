#!/usr/bin/python3
"""Parser checks for the Firefox drag proof; these are not journey receipts."""
from pathlib import Path
import runpy
import unittest


HELPER = runpy.run_path(str(Path(__file__).resolve().parents[1] / "tuna-toplevel-drag-firefox-proof"))


class FirefoxDragProofTests(unittest.TestCase):
    def test_titles_follow_each_live_toplevel(self):
        titles = HELPER["window_titles"]
        log = '''
[1] {Default Queue}  -> xdg_toplevel#63.set_title("Mozilla Firefox")
[2] {Default Queue}  -> xdg_toplevel#63.set_title("Tuna drag A — Mozilla Firefox")
[3] {Default Queue}  -> xdg_toplevel#90.set_title("Tuna drag A — Mozilla Firefox")
[4] {Default Queue}  -> xdg_toplevel#63.set_title("Tuna drag B — Mozilla Firefox")
'''
        self.assertEqual(titles(log), ["Tuna drag A", "Tuna drag B"])
        self.assertEqual(titles(log + "[5] {Default Queue}  -> xdg_toplevel#90.destroy()\n"), ["Tuna drag B"])
        # A reused object id starts over, and a received event is no request.
        reused = log + ('[5]  -> xdg_toplevel#90.destroy()\n[6]  -> xdg_toplevel#90.set_title("Mozilla Firefox")\n'
                        '[7] xdg_toplevel#70.set_title("Tuna drag A")\n')
        self.assertEqual(titles(reused), ["Tuna drag B"])

    def test_counts_only_sent_drags(self):
        count = HELPER["request_count"]
        self.assertEqual(count('[1]  -> wl_data_device#26.start_drag(wl_data_source#74, nil, nil, 17)\n'
                               '[2] wl_data_device#26.enter(1)\n', "start_drag"), 1)
        self.assertEqual(count('[1] wl_registry#2.global(9, "wl_data_device_manager", 3)', "start_drag"), 0)

    def test_the_browser_cannot_fall_back_to_x11(self):
        base = {"DISPLAY": ":97", "PATH": "/usr/bin"}
        environment = HELPER["browser_environment"](base, "tuna-drag")
        self.assertNotIn("DISPLAY", environment)
        self.assertEqual((environment["MOZ_ENABLE_WAYLAND"], environment["GDK_BACKEND"],
                          environment["WAYLAND_DISPLAY"]), ("1", "wayland", "tuna-drag"))
        self.assertNotIn("MOZ_DISABLE_CONTENT_SANDBOX", environment)
        self.assertEqual(HELPER["browser_environment"](base, "w", True)["MOZ_DISABLE_CONTENT_SANDBOX"], "1")

    def test_the_profile_is_throwaway_without_first_run_pages(self):
        prefs = HELPER["user_js"]()
        self.assertIn('user_pref("browser.aboutwelcome.enabled", false);', prefs)
        self.assertIn('user_pref("browser.startup.homepage_override.mstone", "ignore");', prefs)
        # No pref that would turn an unverified tab-drag path on.
        self.assertNotIn("drag", prefs)


if __name__ == "__main__":
    unittest.main()
