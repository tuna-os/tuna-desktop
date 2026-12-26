#!/usr/bin/env python3
"""What a layout tour's gate says when its last step does not end it (#3337).

Runs the gate's own functions on compositor states with gsettings stubbed.
Needs bash and jq.
"""
import json
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PART = ROOT / "scripts/lib/tuna-gtk-shell-proof-part-3.sh"


def state(session_mode, mosaic, card):
    layers = [{"namespace": "tuna-panel"}]
    if card:
        layers.append({"namespace": "tuna-layout-tour"})
    return {"session_mode": session_mode, "mosaic": {"active": mosaic},
            "layers": layers, "windows": [{"id": 1}], "active_workspace": 2,
            "focused": 1}


class TourEnd(unittest.TestCase):
    def message(self, before, after, setting):
        functions = "".join(
            re.search(rf"^{f}\(\) \{{\n.*?^\}}\n", PART.read_text(),
                      re.M | re.S).group(0)
            for f in ("tour_state", "tour_end_report"))
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "before.json").write_text(json.dumps(before))
            (Path(tmp) / "after.json").write_text(json.dumps(after))
            script = f"""
set -eu
gsettings() {{ echo "'{setting}'"; }}
{functions}
CSTATE={tmp}/before.json
before="$(tour_state)"
CSTATE={tmp}/after.json
tour_end_report "$before"
"""
            done = subprocess.run(["bash", "-c", script], capture_output=True,
                                  text=True, check=False)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(len(done.stdout.splitlines()), 1, done.stdout)
        return done.stdout

    def test_says_which_part_failed(self):
        before = state("gnome", True, True)
        for after, part in (
                (state("gnome", True, True), "card and layout"),
                (state("gnome", False, True), "card"),
                (state("gnome", True, False), "layout"),
                (state("scroll", False, False), "layout"),
                (state("gnome", False, False), "neither by now")):
            self.assertIn(f"(failed: {part};",
                          self.message(before, after, "windowed"))

    def test_gives_the_state_before_and_after(self):
        said = self.message(state("gnome", True, True),
                            state("gnome", False, True), "windowed")
        before, after = said.split("; after: ")
        self.assertIn('"mosaic":true', before)
        self.assertIn('"mosaic":false', after)
        for part in ("layout-mode 'windowed'", '"card":true',
                     '"session_mode":"gnome"', '"focused":1'):
            self.assertIn(part, after)

    def test_every_tour_end_reports_it(self):
        ends = re.findall(r'"the last step did not close the card[^\n]*',
                          PART.read_text())
        self.assertEqual(len(ends), 3, ends)
        for end in ends:
            self.assertIn('$(tour_end_report "$tour_before")', end)


if __name__ == "__main__":
    unittest.main()
