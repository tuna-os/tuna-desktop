#!/usr/bin/env python3
"""A failed `tour_from_overlay` (the Scrolling tour gate) says why (#2980).

Runs the proof's own function with the session stubbed out: the overlay or
its button never shows, and the failure must tell whether Super+? reached the shell,
whether the overlay logged that it opened, and what the dump held, and
keep the screen.
"""

import json
import pathlib
import re
import subprocess
import tempfile
import unittest

PART = pathlib.Path(__file__).with_name("tuna-gtk-shell-proof-part-3.sh")
FUNCTION = re.search(
    r"^tour_from_overlay\(\) \{\n.*?^\}\n", PART.read_text(), re.M | re.S
).group(0)

STUBS = r"""
set -eu
ARTIFACTS="$1"
LOG="$1/nested.log"
log_mark() { wc -c <"$LOG"; }
xdotool() { cat "$ARTIFACTS/on-key" >>"$LOG"; }
a11y_until() { cp "$ARTIFACTS/dump" "$1"; return 1; }
notify_fail() { echo "$1: $2"; exit 1; }
fail() { echo "no evidence kept: $1: $2"; exit 1; }
"""


def failure(on_key, showing, mapped=True):
    with tempfile.TemporaryDirectory() as tmp:
        tmp = pathlib.Path(tmp)
        # An earlier opening does not count for this press.
        (tmp / "nested.log").write_text(
            "tuna-shell-gtk: keyboard shortcuts overlay open: 9 shortcuts\n"
        )
        (tmp / "on-key").write_text(on_key)
        (tmp / "dump").write_text(
            json.dumps([{"name": name, "showing": True} for name in showing])
        )
        run = subprocess.run(
            [
                "sh",
                "-c",
                f"{STUBS}cstate() {{ {'true' if mapped else 'false'}; }}\n"
                f"{FUNCTION}tour_from_overlay",
                "sh",
                str(tmp),
            ],
            capture_output=True,
            text=True,
            timeout=60,
        )
        return run.returncode, run.stdout


class TourFromOverlayFailure(unittest.TestCase):
    def test_a_key_that_never_reached_the_shell(self):
        code, out = failure("", ["Top Bar"], mapped=False)
        self.assertEqual(code, 1)
        self.assertIn(
            "G-SCROLL-TOUR: Super+? did not open the shortcuts overlay "
            "(since Super+?: key lines 0, open lines 0)",
            out,
        )

    def test_an_open_overlay_without_the_button(self):
        code, out = failure(
            "tuna-shell-gtk: show-keyboard-shortcuts key: mode=1 panel_held=false\n"
            "tuna-shell-gtk: keyboard shortcuts overlay open: 9 shortcuts\n",
            ["Keyboard Shortcuts"],
        )
        self.assertEqual(code, 1)
        self.assertIn(
            "key lines 1, open lines 1, Keyboard Shortcuts showing true, "
            "button showing false",
            out,
        )


if __name__ == "__main__":
    unittest.main()
