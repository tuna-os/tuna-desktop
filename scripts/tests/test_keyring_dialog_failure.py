#!/usr/bin/env python3
"""What the real-client keyring gates say when the dialog lacks a text (#3338)."""
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
PROOF = ROOT / "scripts/lib/tuna-keyring-prompter-proof.sh"

DUMP = """[{"name": "Unlock Keyring", "showing": true},
 {"name": "Password", "showing": true},
 {"name": "", "showing": true},
 {"name": "Caps lock is on", "showing": false}]"""

# As `dbus-monitor` prints the calls; the exchange string spans lines.
BUS = '''signal time=1.0 sender=org.freedesktop.DBus -> destination=:1.9 serial=2 path=/org/freedesktop/DBus; interface=org.freedesktop.DBus; member=NameAcquired
   string ":1.9"
method call time=2.0 sender=:1.3 -> destination=:1.2 serial=5 path=/p; interface=org.gnome.keyring.internal.Prompter.Callback; member=PromptReady
   string ""
   array [
   ]
   string "[sx-aes-1]
public=abc
"
method call time=3.0 sender=:1.2 -> destination=:1.3 serial=6 path=/org/gnome/keyring/Prompter; interface=org.gnome.keyring.internal.Prompter; member=PerformPrompt
   object path "/p"
   string "password"
   array [
      dict entry(
         string "warning"
         variant             string ""
      )
   ]
method call time=4.0 sender=:1.3 -> destination=:1.2 serial=7 path=/p; interface=org.gnome.keyring.internal.Prompter.Callback; member=PromptReady
   string "yes"
method call time=5.0 sender=:1.2 -> destination=:1.3 serial=8 path=/org/gnome/keyring/Prompter; interface=org.gnome.keyring.internal.Prompter; member=PerformPrompt
   object path "/p"
   string "password"
   array [
      dict entry(
         string "warning"
         variant             string "The unlock password was incorrect"
      )
   ]
'''


class KeyringDialogFailureTests(unittest.TestCase):
    def run_dialog(self, found):
        with tempfile.TemporaryDirectory() as tmp:
            artifacts = Path(tmp)
            (artifacts / "a11y-keyring-real-wrong.json").write_text(DUMP)
            (artifacts / "keyring-real-bus.log").write_text(BUS)
            script = f"""
                . "$1"
                ARTIFACTS=$2
                kp_dialog() {{ :; }}
                a11y_until() {{ return {0 if found else 1}; }}
                scrot() {{ echo "screenshot $1"; }}
                fail() {{ echo "$1 FAIL: $2"; exit 1; }}
                keyring_dialog_says G-TEST wrong "The unlock password was incorrect"
            """
            return subprocess.run(["sh", "-eu", "-c", script, "sh", str(PROOF), tmp],
                                  capture_output=True, text=True, timeout=30)

    def test_a_missing_text_reports_what_showed_and_what_crossed_the_bus(self):
        result = self.run_dialog(found=False)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn(
            'G-TEST FAIL: the dialog does not say "The unlock password was incorrect" (wrong); '
            'it showed: "Unlock Keyring", "Password"; prompter calls: PromptReady() '
            'PerformPrompt PromptReady(yes) PerformPrompt[warning: The unlock password was incorrect]',
            result.stdout)

    def test_a_present_text_passes_quietly(self):
        result = self.run_dialog(found=True)
        self.assertEqual((result.returncode, result.stdout), (0, ""), result.stderr)


if __name__ == "__main__":
    unittest.main()
