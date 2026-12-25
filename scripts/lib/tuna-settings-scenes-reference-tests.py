#!/usr/bin/python3
"""scripts/tuna-settings-scenes-reference and settings-fixtures.py, without the container."""
import configparser
import copy
import json
import re
import runpy
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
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
    return {"labels": [{"text": t, "x": 0, "y": 40 * n, "w": 90, "h": 20} for n, t in enumerate(shown)],
            "asked": list(asked)}


def ordered(*sources):
    """The sort-order search: the app row, then a section for each source."""
    shown = ["Vmorder Tile"]
    for source in sources:
        shown += [{"Zlate": "Vmsource Zlate", "Burst": "Vmdedup Burst", "Tail": "Vmsource Tail"}[source],
                  f"{source} vmorder 1"]
    return search(*shown)


def icon(side=0, total=0, tile=(100, 200, 140, 160)):
    return {"side": side, "total": total, "tile": list(tile)}


def power(button, *rows):
    return {"open": True, "button": button, "rows": list(rows)}


def capture():
    """A GNOME that does everything the gates expect of Tuna Desktop."""
    off = search("Vmoptin Optin", "Tail vmoptin 1", asked=["tail"])
    plain = search("Vmdedup Burst", "Burst vmdedup 1", asked=["burst"])
    offered = ("Suspend", "Restart…", "Power Off…")
    picture = [[9, 40, 90]] * 3
    return {"gnome_shell": "51.0", "scenes": {
        "V-BACKGROUND-COLORS": {"picture": picture, "picture-over-primary": picture, "restored": picture,
                                "primary": "#023c88", **shades(1)},
        "V-ACCENT-COLOR": {"baseline": [[20, 20, 20], [0, 0, 60]], "blue": [[50, 90, 140], [0, 0, 60]],
                           "red": [[140, 30, 40], [0, 0, 60]], "blue-again": [[50, 90, 140], [0, 0, 60]]},
        "V-LOCK-BACKGROUND-COLORS": {**shades(0.65), "lit": {state: 5000 for state in shades(1)}},
        "V-LOCK-POWER-MENU": {"unlocked": power(True, *offered), "default": power(True, "Suspend"),
                              "enabled": power(True, *offered), "reset": power(True, "Suspend")},
        "V-ICON-THEME": {**search("Vmicon Tile"), "before": icon(), "fixture": icon(96, 9216), "restored": icon()},
        "V-SEARCH-DISABLE-EXTERNAL": {"before": plain, "changed": search("Vmdedup Burst"), "restored": plain},
        "V-SEARCH-ENABLED": {"earlier_optin": 0, "before": off, "restored": off, "changed": search(
            "Vmoptin Optin", "Optin vmoptin 1", "Optin vmoptin 2", "Tail vmoptin 1", asked=["optin", "tail"])},
        "sort-order": {"search": ordered("Zlate", "Burst", "Tail")},
    }}


def black(scene, *states):
    for state in states:
        scene[state] = [[0, 0, 0]] * len(scene[state])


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
            "V-ICON-THEME": lambda s: s.update(fixture=icon()),
            "V-SEARCH-DISABLE-EXTERNAL": lambda s: s.update(changed=s["before"]),
            "V-SEARCH-ENABLED": lambda s: s.update(changed={**s["before"], "asked": ["tail"]}),
            "sort-order": lambda s: s.update(search=ordered("Burst", "Tail", "Zlate")),
        }
        for gate, change in cases.items():
            with self.subTest(gate):
                self.assert_differs(gate, change)

    def assert_differs(self, gate, change):
        record = copy.deepcopy(capture())
        change(record["scenes"][gate])
        done, out, _ = self.run_tool(record)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual([g for g, r in out["gates"].items() if r["verdict"] == "differs"], [gate])

    def assert_inconclusive(self, gate, change):
        record = copy.deepcopy(capture())
        change(record["scenes"][gate])
        done, out, summary = self.run_tool(record)
        self.assertNotEqual(done.returncode, 0)
        self.assertIsNone(out)
        self.assertIn(gate, done.stderr)
        self.assertIn(f"| {gate} | inconclusive |", summary)

    def test_a_weaker_result_than_the_marlin_gate_accepts_is_a_difference(self):
        def relabel(state, *shown, asked):
            return lambda s: s.update({state: search(*shown, asked=asked)})
        sections = ordered("Zlate", "Burst", "Tail")
        unlabelled = {**sections, "labels": [t for t in sections["labels"] if t["text"] != "Vmsource Tail"]}
        overlapping = copy.deepcopy(sections)
        overlapping["labels"][3]["y"] = overlapping["labels"][2]["y"]
        cases = [
            ("V-BACKGROUND-COLORS", "picture not restored", lambda s: s.update(restored=[[1, 2, 200]] * 3)),
            ("V-BACKGROUND-COLORS", "secondary recoloured a solid",
             lambda s: s.update({"solid-secondary": [[235, 20, 0]] * 3})),
            ("V-ACCENT-COLOR", "shift under 60", lambda s: s.update(red=[[100, 30, 90], [0, 0, 60]])),
            ("V-ACCENT-COLOR", "desktop changed at blue again",
             lambda s: s.update({"blue-again": [[50, 90, 140], [90, 0, 60]]})),
            ("V-LOCK-POWER-MENU", "no Power button at the default", lambda s: s.update(default=power(False))),
            ("V-LOCK-POWER-MENU", "Restart… at the default", lambda s: s.update(default=s["enabled"])),
            ("V-LOCK-POWER-MENU", "no Suspend when enabled", lambda s: s["enabled"]["rows"].remove("Suspend")),
            ("V-LOCK-POWER-MENU", "no Power button when enabled", lambda s: s["enabled"].update(button=False)),
            ("V-LOCK-POWER-MENU", "no Suspend after reset", lambda s: s.update(reset=power(True))),
            ("V-ICON-THEME", "scattered magenta", lambda s: s.update(fixture=icon(4, 9216))),
            ("V-SEARCH-DISABLE-EXTERNAL", "empty provider section",
             relabel("changed", "Vmdedup Burst", "Vmdedup Burst", asked=())),
            ("V-SEARCH-ENABLED", "two tiles while off",
             relabel("before", "Vmoptin Optin", "Vmoptin Optin", "Tail vmoptin 1", asked=["tail"])),
            ("V-SEARCH-ENABLED", "no tile after restore",
             relabel("restored", "Tail vmoptin 1", asked=["tail"])),
            ("V-SEARCH-ENABLED", "asked before opt-in", lambda s: s.update(earlier_optin=1)),
            ("sort-order", "section without its app", lambda s: s.update(search=unlabelled)),
            ("sort-order", "sections overlap", lambda s: s.update(search=overlapping)),
        ]
        for gate, name, change in cases:
            with self.subTest(f"{gate}: {name}"):
                self.assert_differs(gate, change)

    def test_a_scene_that_measured_nothing_fails_and_writes_no_reference(self):
        def no_preview(s):
            # Wallpaper only: the two points are not the same colour.
            s.update({state: s["baseline"] for state in ("blue", "red", "blue-again")})

        def lightbox(s):
            black(s, *shades(1))
            s["lit"] = {state: 0 for state in s["lit"]}

        def unlogged(s):
            for state in ("before", "changed", "restored"):
                s[state] = {**s[state], "asked": []}

        def unloaded(s):
            # GNOME paints primary-color where the picture should be.
            flat = [[2, 60, 136]] * 3
            s.update({"picture": flat, "restored": flat, "picture-over-primary": [[255, 0, 255]] * 3})

        cases = [
            ("V-BACKGROUND-COLORS", "wallpaper never loaded", unloaded),
            ("V-BACKGROUND-COLORS", "primary-color not recorded", lambda s: s.pop("primary")),
            ("V-BACKGROUND-COLORS", "missing state", lambda s: s.pop("solid")),
            ("V-BACKGROUND-COLORS", "blank frames",
             lambda s: black(s, "picture", "picture-over-primary", "restored", *shades(1))),
            ("V-BACKGROUND-COLORS", "one blank frame", lambda s: black(s, "vertical")),
            ("V-ACCENT-COLOR", "no preview", no_preview),
            ("V-ACCENT-COLOR", "preview gone", lambda s: s.update(red=s["baseline"])),
            ("V-LOCK-BACKGROUND-COLORS", "did not lock", lambda s: s.update(error="the session did not lock")),
            ("V-LOCK-BACKGROUND-COLORS", "all black", lightbox),
            ("V-LOCK-POWER-MENU", "no unlocked rows", lambda s: s.update(unlocked=power(True))),
            ("V-LOCK-POWER-MENU", "no unlocked button", lambda s: s["unlocked"].update(button=False)),
            ("V-LOCK-POWER-MENU", "quick settings shut", lambda s: s["default"].update(open=False)),
            ("V-ICON-THEME", "no result", lambda s: s.update(labels=[])),
            ("V-ICON-THEME", "magenta already", lambda s: s.update(before=icon(96, 9216))),
            ("V-ICON-THEME", "tile moved", lambda s: s.update(fixture=icon(96, 9216, (400, 200, 140, 160)))),
            ("V-SEARCH-DISABLE-EXTERNAL", "no provider row", lambda s: s.update(before=s["changed"])),
            ("V-SEARCH-DISABLE-EXTERNAL", "calls not logged", unlogged),
            ("V-SEARCH-ENABLED", "no control row", lambda s: s.update(changed=search("Vmoptin Optin"))),
            ("V-SEARCH-ENABLED", "calls not logged", unlogged),
            ("sort-order", "no provider rows", lambda s: s.update(search=search("Vmorder Tile"))),
        ]
        for gate, name, change in cases:
            with self.subTest(f"{gate}: {name}"):
                self.assert_inconclusive(gate, change)

    def test_another_gnome_is_refused(self):
        done, out, _ = self.run_tool({**capture(), "gnome_shell": "50.1"})
        self.assertNotEqual(done.returncode, 0)
        self.assertIsNone(out)


class Measurements(unittest.TestCase):
    """settings-scenes.js's pure pixel functions, run by node."""

    def measure(self, call):
        source = (ROOT / "tests/gnome-reference/settings-scenes.js").read_text()
        functions = re.findall(r"^function (?:solidMagenta|litPixels)\(.*?^}$", source, re.M | re.S)
        self.assertEqual(len(functions), 2)
        # A 100x100 black RGB image; fill(x, y, w, h, colour) paints it.
        script = "\n".join(functions) + """
const image = {pixels: new Uint8Array(100 * 100 * 3), stride: 300, channels: 3, width: 100, height: 100};
const fill = (x, y, w, h, colour) => {
    for (let row = y; row < y + h; row++)
        for (let column = x; column < x + w; column++)
            image.pixels.set(colour, row * 300 + column * 3);
};
""" + call
        done = subprocess.run(["node", "-e", script], capture_output=True, text=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        return json.loads(done.stdout)

    def test_magenta_is_the_solid_square_inside_the_tile(self):
        got = self.measure("""
fill(20, 20, 50, 50, [255, 0, 255]);
fill(80, 80, 10, 10, [255, 0, 255]);
console.log(JSON.stringify([solidMagenta(image, [10, 10, 65, 65]), solidMagenta(image, [75, 75, 25, 25]),
    solidMagenta(image, [0, 0, 15, 15])]));
""")
        self.assertEqual(got, [{"side": 50, "total": 2500}, {"side": 10, "total": 100}, {"side": 0, "total": 0}])

    def test_lit_pixels_are_the_white_ones_below_the_panel(self):
        got = self.measure("""
fill(0, 0, 100, 40, [255, 255, 255]);
fill(0, 50, 10, 10, [255, 255, 255]);
fill(0, 70, 100, 10, [166, 166, 0]);
console.log(JSON.stringify(litPixels(image)));
""")
        self.assertEqual(got, 100)


class Fixtures(unittest.TestCase):
    def test_session_manager_answers_that_suspend_restart_and_power_off_are_available(self):
        # GNOME Shell 51 reads ActionAvailability (u) from all three; 3 is available.
        methods = {method.get("name"): [(arg.get("direction"), arg.get("type")) for arg in method]
                   for method in ET.fromstring(FIXTURES["SESSION_XML"]).iter("method")}
        self.assertEqual(methods, {name: [("out", "u")] for name in ("CanShutdown", "CanReboot", "CanSuspend")})
        self.assertEqual(FIXTURES["SESSION_REPLY"], ("(u)", (3,)))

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
