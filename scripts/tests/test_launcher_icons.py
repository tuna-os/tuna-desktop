#!/usr/bin/env python3
"""scripts/check-launcher-icons, on fixtures and on the shipped launchers."""
import pathlib
import subprocess
import sys
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
CHECK = ROOT / "scripts/check-launcher-icons"


def check(share):
    return subprocess.run([sys.executable, str(CHECK), str(share)],
                          capture_output=True, text=True)


class LauncherIcons(unittest.TestCase):
    def launcher(self, lines):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        share = pathlib.Path(directory.name)
        (share / "applications").mkdir()
        (share / "applications/app.desktop").write_text("[Desktop Entry]\n" + lines)
        return share

    def test_shipped_launchers(self):
        result = check(ROOT / "share")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_visible_symbolic_icon_fails(self):
        result = check(self.launcher("Icon=application-x-addon-symbolic\n"))
        self.assertIn("symbolic icon", result.stderr)
        self.assertEqual(result.returncode, 1)

    def test_hidden_launcher_may_be_symbolic(self):
        share = self.launcher("Icon=folder-symbolic\nNoDisplay=true\n")
        self.assertEqual(check(share).returncode, 0)

    def test_app_id_icon_must_ship(self):
        share = self.launcher("Icon=org.tuna.App\n")
        self.assertIn("not shipped", check(share).stderr)
        icons = share / "icons/hicolor/scalable/apps"
        icons.mkdir(parents=True)
        (icons / "org.tuna.App.svg").write_text("<svg/>")
        self.assertEqual(check(share).returncode, 0)


if __name__ == "__main__":
    unittest.main()
