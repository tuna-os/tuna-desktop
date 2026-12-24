#!/usr/bin/python3
"""scripts/tuna-settings-scenes-reference and settings-fixtures.py, without the container."""
import configparser
import copy
import json
import runpy
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TOOL = ROOT / "scripts/tuna-settings-scenes-reference"
FIXTURES = runpy.run_path(str(ROOT / "tests/gnome-reference/settings-fixtures.py"))
R, B, Y = [255, 0, 0], [0, 0, 255], [255, 255, 0]


def shades(dim):
    def at(*colors):
        return [[round(channel * dim) for channel in color] for color in colors]
    return {"solid": at(R, R, R), "solid-secondary": at(R, R, R), "solid-primary": at(Y, Y, Y),
            "horizontal": at(R, R, B), "vertical": at(R, B, B)}


def search(*shown, asked=()):
    return {"labels": [{"text": t, "x": 0, "y": n} for n, t in enumerate(shown)], "asked": list(asked)}


def capture():
    """A GNOME that does everything the gates expect of Tuna Desktop."""
    off = search("Vmoptin Optin", "Tail vmoptin 1", asked=["tail"])
    plain = search("Vmdedup Burst", "Burst vmdedup 1", asked=["burst"])
    power = ["Suspend", "Restart…", "Power Off…"]
    return {"gnome_shell": "51.0", "scenes": {
        "V-BACKGROUND-COLORS": {"picture": [[9, 9, 9]] * 3, "picture-over-primary": [[9, 9, 9]] * 3, **shades(1)},
        "V-ACCENT-COLOR": {"blue": [[50, 90, 140], [0, 0, 0]], "red": [[140, 30, 40], [0, 0, 0]],
                           "blue-again": [[50, 90, 140], [0, 0, 0]]},
        "V-LOCK-BACKGROUND-COLORS": shades(0.65),
        "V-LOCK-POWER-MENU": {"unlocked": {"rows": power}, "default": {"rows": []},
                              "enabled": {"rows": power}, "reset": {"rows": ["Suspend"]}},
        "V-ICON-THEME": {**search("Vmicon Tile"), "before": 0, "fixture": 9216, "restored": 0},
        "V-SEARCH-DISABLE-EXTERNAL": {"before": plain, "changed": search("Vmdedup Burst"), "restored": plain},
        "V-SEARCH-ENABLED": {"before": off, "restored": off, "changed": search(
            "Vmoptin Optin", "Optin vmoptin 1", "Optin vmoptin 2", "Tail vmoptin 1", asked=["optin", "tail"])},
        "sort-order": {"search": search("Vmorder Tile", "Zlate vmorder 1", "Burst vmorder 1", "Tail vmorder 1")},
    }}


class Judge(unittest.TestCase):
    def run_tool(self, record, summary=False):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "settings-scenes.json").write_text(json.dumps(record))
            (tmp / "image.txt").write_text("image sha256:fake\ngnome-shell-51.0\n")
            done = subprocess.run(
                [sys.executable, str(TOOL), "--capture", str(tmp), "--out", str(tmp / "out.json"), "--publish"],
                capture_output=True, text=True,
                env={"GITHUB_ACTIONS": "true", "GITHUB_STEP_SUMMARY": str(tmp / "summary.md")})
            out = json.loads((tmp / "out.json").read_text()) if (tmp / "out.json").exists() else None
            return done, out, (tmp / "summary.md").read_text() if (tmp / "summary.md").exists() else ""

    def test_matching_capture_is_same_for_every_gate(self):
        done, out, summary = self.run_tool(capture())
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual({g: r["verdict"] for g, r in out["gates"].items()},
                         {g: "same" for g in capture()["scenes"]})
        self.assertEqual(done.stdout.count("::notice title=GNOME 51 settings pair "), 8)
        self.assertIn("| sort-order | same |", summary)

    def test_each_difference_is_reported_without_failing(self):
        magenta = [[166, 0, 166]] * 3
        cases = {
            "V-BACKGROUND-COLORS": lambda s: s.update(vertical=s["horizontal"]),
            "V-ACCENT-COLOR": lambda s: s.update(red=s["blue"]),
            "V-LOCK-BACKGROUND-COLORS": lambda s: s.update(solid=magenta),
            "V-LOCK-POWER-MENU": lambda s: s.update(default=s["enabled"]),
            "V-ICON-THEME": lambda s: s.update(fixture=0),
            "V-SEARCH-DISABLE-EXTERNAL": lambda s: s.update(changed=s["before"]),
            "V-SEARCH-ENABLED": lambda s: s.update(changed=s["before"]),
            "sort-order": lambda s: s.update(search=search(
                "Vmorder Tile", "Burst vmorder 1", "Tail vmorder 1", "Zlate vmorder 1")),
        }
        for gate, change in cases.items():
            with self.subTest(gate):
                record = capture()
                change(record["scenes"][gate])
                done, out, _ = self.run_tool(record)
                self.assertEqual(done.returncode, 0, done.stderr)
                self.assertEqual([g for g, r in out["gates"].items() if r["verdict"] == "differs"], [gate])

    def test_a_scene_that_measured_nothing_fails_and_writes_no_reference(self):
        cases = {
            "V-BACKGROUND-COLORS": lambda s: s.pop("solid"),
            "V-ACCENT-COLOR": lambda s: s.update(blue=[[0, 0, 0], [0, 0, 0]]),
            "V-LOCK-BACKGROUND-COLORS": lambda s: s.update(error="the session did not lock"),
            "V-LOCK-POWER-MENU": lambda s: s.update(unlocked={"rows": []}),
            "V-ICON-THEME": lambda s: s.update(labels=[]),
            "V-SEARCH-DISABLE-EXTERNAL": lambda s: s.update(before=s["changed"]),
            "V-SEARCH-ENABLED": lambda s: s.update(changed=search("Vmoptin Optin")),
            "sort-order": lambda s: s.update(search=search("Vmorder Tile")),
        }
        for gate, change in cases.items():
            with self.subTest(gate):
                record = copy.deepcopy(capture())
                change(record["scenes"][gate])
                done, out, summary = self.run_tool(record)
                self.assertNotEqual(done.returncode, 0)
                self.assertIsNone(out)
                self.assertIn(gate, done.stderr)
                self.assertIn(f"| {gate} | inconclusive |", summary)

    def test_another_gnome_is_refused(self):
        done, out, _ = self.run_tool({**capture(), "gnome_shell": "50.1"})
        self.assertNotEqual(done.returncode, 0)
        self.assertIsNone(out)


class Fixtures(unittest.TestCase):
    def test_install_writes_providers_apps_and_the_theme(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp)
            FIXTURES["install"](data)
            disabled = []
            for role in FIXTURES["ROLES"]:
                ini = configparser.ConfigParser()
                ini.read(data / f"gnome-shell/search-providers/tuna-ref-{role}.ini")
                section = ini["Shell Search Provider"]
                self.assertTrue((data / "applications" / section["DesktopId"]).is_file())
                if "DefaultDisabled" in section:
                    disabled.append(role)
            self.assertEqual(disabled, ["optin"])
            self.assertTrue((data / "icons" / FIXTURES["THEME"] / "scalable/apps/applications-system.svg").is_file())


if __name__ == "__main__":
    unittest.main()
