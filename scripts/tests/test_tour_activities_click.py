#!/usr/bin/env python3
"""Where the pointer layout tours click Activities, and what they say when the
overview does not open (#3337).

In scroll mode the workspace rows in Activities are a scrollbar; only the space
before them opens the overview. The bounds below are those of the failed run
52698903219, where the gate clicked the button's middle (49,17) and the
compositor's Activities region ended at x 19. Runs the gate's own functions
with the pointer stubbed. Needs bash and jq.
"""
import json
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PART = ROOT / "scripts/lib/tuna-gtk-shell-proof-part-3.sh"
# `tuna-compositor: Activities at 0+19` in that run's log.
ACTIVITIES_END = 19


def node(depth, bounds, name, role):
    return {"depth": depth, "bounds": bounds, "name": name, "role": role,
            "showing": True}


TREE = [
    node(4, [12, 3, 74, 28], "Activities", "toggle button"),
    node(6, [25, 5, 40, 24], "Workspace 2 of 3, column 2 of 2", "slider"),
]


class ActivitiesClick(unittest.TestCase):
    def open_app(self, session_mode):
        """Run mtp_open_app on a session whose overview never opens."""
        text = PART.read_text()
        functions = "".join(
            m.group(0) for m in (
                re.search(rf"^{f}\(\) \{{\n.*?^\}}\n", text, re.M | re.S)
                for f in ("mtp_layer_click", "mtp_activities_click",
                          "mtp_overview_report", "mtp_open_app")) if m)
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "a11y-G-SCROLL-TOUR-POINTER-click.json").write_text(
                json.dumps(TREE))
            (Path(tmp) / "state.json").write_text(json.dumps({
                "session_mode": session_mode, "overview_open": False,
                "windows": [], "layers": [
                    {"namespace": "tuna-panel", "rect": [0, 0, 1280, 34]}]}))
            script = f"""
set -eu
ARTIFACTS={tmp} CSTATE={tmp}/state.json WID=1
mtp_gate=G-SCROLL-TOUR-POINTER
a11y_until() {{ jq -e "$2" "$1" >/dev/null; }}
cstate() {{ jq -e "$1" "$CSTATE" >/dev/null; }}
sleep() {{ :; }}
mtp_fail() {{ echo "$1" >&2; exit 1; }}
xdotool() {{ echo "$*"; }}
{functions}
mtp_open_app "Tour App 1"
"""
            done = subprocess.run(["bash", "-c", script], capture_output=True,
                                  text=True, check=False)
        self.assertEqual(done.returncode, 1, done.stderr)
        x, y = re.search(r"mousemove --window 1 (\d+) (\d+) click 1",
                         done.stdout).groups()
        return (int(x), int(y)), done.stderr

    def test_scroll_mode_clicks_before_the_workspace_rows(self):
        (x, y), _ = self.open_app("scroll")
        self.assertLess(x, ACTIVITIES_END)
        self.assertLess(y, 32)

    def test_windowed_mode_clicks_the_middle_of_the_button(self):
        point, _ = self.open_app("gnome")
        self.assertEqual(point, (49, 17))

    def test_failure_gives_the_click_point_and_the_state(self):
        _, said = self.open_app("scroll")
        for part in ("clicking Activities did not open the overview",
                     "clicked 6 17", '"overview_open":false',
                     '"session_mode":"scroll"', '"panel":[0,0,1280,34]'):
            self.assertIn(part, said)

    def test_every_activities_click_reports_it(self):
        failures = re.findall(r'mtp_fail "clicking Activities did not[^\n]*',
                              PART.read_text())
        self.assertEqual(len(failures), 2, failures)
        for failure in failures:
            self.assertIn("$(mtp_overview_report)", failure)


if __name__ == "__main__":
    unittest.main()
