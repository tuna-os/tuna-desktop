#!/usr/bin/env python3
"""What G-TUNA-TOUR says when its Scrolling part fails (#3214).

"Did not turn Scrolling on and open its practice windows" is several
failures, and a run's log has to say which. Runs the gate's own function
with the compositor's state and the card's tree as files. Needs bash and jq.
"""
import json
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PROOF = ROOT / "scripts/lib/tuna-welcome-proof.sh"
PRACTICE = "This tour opens two practice windows on an empty workspace."
OWN = "This tour uses your own open windows."


class ScrollingPart(unittest.TestCase):
    def run_gate(self, passes, mode="gnome", note=PRACTICE, windows=()):
        function = re.search(r"^tuna_tour_scrolling\(\) \{\n.*?^\}\n",
                             PROOF.read_text(), re.M | re.S).group(0)
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "state.json").write_text(json.dumps(
                {"session_mode": mode, "active_workspace": 1,
                 "windows": list(windows)}))
            (Path(tmp) / "a11y-tuna-tour.json").write_text(json.dumps(
                [{"name": "Tuna Tour", "showing": True},
                 {"name": note, "showing": True}]))
            script = f"""
set -eu
ARTIFACTS={tmp} CSTATE={tmp}/state.json
cstate() {{ return {0 if passes else 1}; }}
gsettings() {{ echo "'scrolling'"; }}
notify_fail() {{ echo "$1: $2"; exit 1; }}
{function}
tuna_tour_scrolling
"""
            return subprocess.run(["bash", "-c", script], capture_output=True,
                                  text=True, check=False)

    def test_passes_quietly(self):
        done = self.run_gate(True)
        self.assertEqual((done.returncode, done.stdout), (0, ""), done.stderr)

    def test_says_the_layout_did_not_change(self):
        done = self.run_gate(False, windows=[{"id": 7, "workspace": 1},
                                             {"id": 8, "workspace": 1}])
        self.assertEqual(done.returncode, 1, done.stderr)
        for part in ("G-TUNA-TOUR: ", "layout-mode 'scrolling'",
                     "session_mode gnome", "active workspace 1",
                     '"id":7', PRACTICE):
            self.assertIn(part, done.stdout)

    def test_says_the_practice_windows_did_not_open(self):
        done = self.run_gate(False, mode="scroll", note=OWN)
        self.assertEqual(done.returncode, 1, done.stderr)
        for part in ("session_mode scroll", "windows []", OWN):
            self.assertIn(part, done.stdout)


if __name__ == "__main__":
    unittest.main()
