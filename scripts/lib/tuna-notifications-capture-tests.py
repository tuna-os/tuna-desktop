#!/usr/bin/env python3
"""Tuna Desktop's side of the P-NT-03 notification pair (#3278): the
--notifications-only capture, against a fake session, and its comparison."""
import contextlib
import io
import json
import os
import pathlib
import runpy
import subprocess
import sys
import tempfile
import types
import unittest
import unittest.mock
import weakref

ROOT = pathlib.Path(__file__).resolve().parents[2]
LIB = ROOT / "scripts/lib"
STATES = ["26-notify-collapsed", "26b-notify-force-expanded", "26c-notify-critical",
          "27-notify-lock", "27b-notify-lock-details", "27c-notify-lock-excluded"]

# One stub plays every tool the capture drives, by the name it is run under.
STUB = r'''#!/usr/bin/env python3
import json, os, pathlib, sys, time

world = pathlib.Path(os.environ["FAKE_WORLD"])
name, args = pathlib.Path(sys.argv[0]).name, sys.argv[1:]

def load(file, default):
    path = world / file
    return json.loads(path.read_text()) if path.exists() else default

def save(file, value):
    (world / (file + ".tmp")).write_text(json.dumps(value))
    (world / (file + ".tmp")).rename(world / file)

def log(line):
    with open(world / "calls", "a") as out:
        out.write(line + "\n")

def setting(app, key, default):
    return load("settings", {}).get(f"{app} {key}", default)

def compositor(locked, banner):
    layers = [{"namespace": "tuna-shell-banners", "rect": [400, 32, 480, 120]}] if banner else []
    save("out/compositor-state.json", {"locked": locked, "overview_open": False, "layers": layers})

def locked():
    return load("out/compositor-state.json", {}).get("locked", False)

def node(role, text, y, description=""):
    return {"role": role, "name": text, "description": description, "showing": True,
            "bounds": [20, y, 300, 20]}

def tree():
    sent, nodes = load("sent", []), []
    broken = os.environ.get("FAKE_BROKEN", "")
    if not locked():
        for n in sent[-1:]:
            app, urgency = n["app"], n["urgency"]
            nodes.append(node("alert", f"{app} {urgency} summary", 4, f"{app} {urgency} body: long"))
            nodes.append(node("label", f"Tuna Capture {app.title()}", 8))
            nodes.append(node("label", f"{app} {urgency} summary", 30))
            nodes.append(node("label", f"{app} {urgency} body: long", 50))
            expanded = urgency == "critical" or setting(app, "force-expanded", "false") == "true"
            if expanded and broken != "never-expands":
                nodes.append(node("push button", "Reply", 80))
        return nodes
    y = 300
    for app in ("chat", "mail"):
        mine = [n for n in sent if n["app"] == app]
        if not mine or (setting(app, "show-in-lock-screen", "true") == "false" and broken != "keeps-excluded"):
            continue
        nodes.append(node("label", f"Tuna Capture {app.title()}", y))
        details = setting(app, "details-in-lock-screen", "false") == "true"
        if not details and len(mine) > 1:
            nodes.append(node("label", str(len(mine)), y))
        if details or broken == "leaks-details":
            for n in mine:
                y += 20
                nodes.append(node("label", f"{app} {n['urgency']} summary {app} {n['urgency']} body: long", y))
        y += 60
    return nodes

if name == "gsettings":
    if args[0] == "set":
        app = args[1].rstrip("/").rsplit("/", 1)[-1].replace("tuna-capture-", "") if ":" in args[1] else "global"
        values = load("settings", {})
        values[f"{app} {args[2]}"] = args[3]
        save("settings", values)
        log(f"set {app} {args[2]} {args[3]}")
    else:
        print("true")
elif name == "xdotool":
    if args == ["key", "super+l"]:
        log("lock")
        compositor(True, False)
elif name == "scrot":
    log(f"frame {pathlib.Path(args[-1]).stem}")
    pathlib.Path(args[-1]).write_text("frame")
elif name == "gdbus":
    if "org.freedesktop.Notifications.CloseNotification" not in args:
        sys.exit(1)
    sent = [n for n in load("sent", []) if str(n["id"]) != args[-1]]
    save("sent", sent)
    log(f"close {args[-1]}")
    if not sent:
        compositor(locked(), False)
elif name == "py":
    if args[0].endswith("tuna-a11y-dump.py"):
        pathlib.Path(args[2]).write_text(json.dumps(tree()))
    else:
        app, urgency = args[2], args[3]
        sent = load("sent", [])
        count = load("count", 0) + 1
        save("count", count)
        save("sent", sent + [{"id": count, "app": app, "urgency": urgency}])
        log(f"send {app} {urgency}")
        if not locked():
            compositor(False, True)
        print(count, flush=True)
        time.sleep(30)
'''

SESSION = r'''
set -eu
OUT="$FAKE_WORLD/out" WORK="$FAKE_WORLD/work" WID=7 PIDS="" HUNG_PID="" PY="$FAKE_WORLD/bin/py"
export TUNA_COMPOSITOR_STATE="$OUT/compositor-state.json"
cleanup() {
    for pid in $PIDS; do kill "$pid" 2>/dev/null || true; done
}
park() { :; }
. "$ROOT/scripts/lib/tuna-settings.sh"
. "$ROOT/scripts/lib/tuna-parity-close-dialog.sh"
. "$ROOT/scripts/lib/tuna-parity-notifications.sh"
# The fake session opens without the startup overview: do not wait for it.
CLOSE_DIALOG_STARTUP_WAIT=0
trap 'close_dialog_exit $?' EXIT
notify_capture
'''


def capture(world, broken=""):
    """Run the capture against the fake session in world."""
    for directory in ("bin", "out", "work"):
        (world / directory).mkdir()
    for tool in ("gsettings", "xdotool", "scrot", "gdbus", "py"):
        (world / "bin" / tool).write_text(STUB)
        (world / "bin" / tool).chmod(0o755)
    (world / "out/compositor-state.json").write_text(
        '{"locked": false, "overview_open": false, "layers": []}')
    env = dict(os.environ, ROOT=str(ROOT), FAKE_WORLD=str(world), FAKE_BROKEN=broken,
               PATH=f"{world / 'bin'}:{os.environ['PATH']}", NOTIFY_WAIT="3", NOTIFY_SETTLE="0",
               GITHUB_ACTIONS="")
    return subprocess.run(["sh", "-c", SESSION], env=env, capture_output=True, text=True, timeout=120)


class Capture(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.world = pathlib.Path(temp.name)

    def frames(self):
        return sorted(p.stem for p in (self.world / "out").glob("*.png")
                      if p.stem != "close-dialog-failure")

    def test_takes_the_six_states_in_gnomes_order_and_settings(self):
        run = capture(self.world)
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(self.frames(), STATES)
        calls = [c for c in (self.world / "calls").read_text().splitlines() if not c.startswith("close ")]
        self.assertEqual(calls, [
            "set global show-banners true", "set global show-in-lock-screen true",
            "set chat force-expanded true",
            "send mail normal", "frame 26-notify-collapsed",
            "send chat normal", "frame 26b-notify-force-expanded",
            "send mail critical", "frame 26c-notify-critical",
            "lock", "send mail normal", "send mail critical", "send chat normal",
            "frame 27-notify-lock",
            "set mail details-in-lock-screen true", "set chat details-in-lock-screen true",
            "frame 27b-notify-lock-details",
            "set chat show-in-lock-screen false", "frame 27c-notify-lock-excluded",
        ])
        banner = json.loads((self.world / "out/26-notify-collapsed.json").read_text())
        self.assertEqual(banner["banner_layer"], [400, 32, 480, 120])
        self.assertTrue(banner["nodes"])
        self.assertIsNone(json.loads((self.world / "out/27-notify-lock.json").read_text())["banner_layer"])

    def failed_after(self, broken, frames, cause):
        run = capture(self.world, broken)
        self.assertEqual(run.returncode, 1, run.stderr)
        self.assertEqual(self.frames(), frames)
        self.assertIn(cause, run.stderr)

    def test_saves_no_frame_of_a_banner_that_did_not_expand(self):
        self.failed_after("never-expands", STATES[:1], "the force-expanded chat banner")

    def test_saves_no_lock_frame_that_shows_details_that_are_off(self):
        self.failed_after("leaks-details", STATES[:3], "name both apps without details")

    def test_saves_no_frame_with_the_excluded_app_listed(self):
        self.failed_after("keeps-excluded", STATES[:5], "the excluded app stayed")


def gnome_dump(tuna):
    """The GNOME dump showing what a Tuna state JSON shows."""
    actors = []
    if tuna["banner_layer"]:
        actors.append({"class": "message notification-banner", "rect": [400, 36, 440, 100]})
    else:
        actors.append({"class": "unlock-dialog-notification-source", "rect": [428, 300, 425, 60]})
    ox, oy = (tuna["banner_layer"] or [0, 0])[:2]
    for n in tuna["nodes"]:
        if n["role"] != "alert":
            x, y, w, h = n["bounds"]
            actors.append({"class": "message-title", "rect": [x + ox, y + oy, w, h], "text": n["name"]})
    return actors


class Compare(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory()
        world = pathlib.Path(cls.temp.name)
        run = capture(world)
        assert run.returncode == 0, run.stderr
        cls.states = {s: json.loads((world / f"out/{s}.json").read_text()) for s in STATES}

    @classmethod
    def tearDownClass(cls):
        cls.temp.cleanup()

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.dir = pathlib.Path(temp.name)
        for side in ("gnome", "tuna"):
            (self.dir / side).mkdir()
            for state in STATES:
                (self.dir / side / f"{state}.png").write_text("frame")
        for state, tuna in self.states.items():
            self.write("tuna", state, tuna)
            self.write("gnome", state, gnome_dump(tuna))
        (self.dir / "python").write_text('#!/bin/sh\nshift 4\necho "compared $*"\n')
        (self.dir / "python").chmod(0o755)

    def write(self, side, state, value):
        (self.dir / side / f"{state}.json").write_text(json.dumps(value))

    def compare(self):
        env = dict(os.environ, TUNA_COMPARE_PYTHON=str(self.dir / "python"),
                   GITHUB_STEP_SUMMARY=str(self.dir / "summary"))
        return subprocess.run(
            [str(LIB / "tuna-notifications-compare"), str(self.dir / "gnome"),
             str(self.dir / "tuna"), str(self.dir / "out")],
            env=env, capture_output=True, text=True, timeout=60)

    def test_a_matching_pair_passes_and_is_reported(self):
        run = self.compare()
        self.assertEqual(run.returncode, 0, run.stderr)
        report = (self.dir / "out/comparison.txt").read_text()
        for state in STATES:
            self.assertIn(state, report)
        self.assertIn("compared 26-notify-collapsed 26-notify-collapsed:400,36,440,100", report)
        self.assertIn("expanded: GNOME 51 no, Tuna Desktop no", report)
        self.assertIn(report, (self.dir / "summary").read_text())

    def test_geometry_and_expansion_differences_are_reported_without_failing(self):
        tuna = json.loads(json.dumps(self.states["26-notify-collapsed"]))
        tuna["nodes"].append({"role": "push button", "name": "Reply", "showing": True,
                              "bounds": [1, 2, 3, 4]})
        self.write("tuna", "26-notify-collapsed", tuna)
        run = self.compare()
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("expanded: GNOME 51 no, Tuna Desktop yes  DIFFERS", run.stdout)
        self.assertIn("card: GNOME 51 400,36,440,100, Tuna Desktop 420,36,300,20  DIFFERS", run.stdout)

    def test_a_missing_or_empty_side_fails(self):
        (self.dir / "tuna/27-notify-lock.png").write_text("")
        (self.dir / "gnome/26c-notify-critical.json").unlink()
        self.write("gnome", "27b-notify-lock-details", [])
        self.write("tuna", "27c-notify-lock-excluded", {"banner_layer": None, "nodes": []})
        run = self.compare()
        self.assertEqual(run.returncode, 1)
        for message in ("tuna/27-notify-lock.png is missing or empty",
                        "gnome/26c-notify-critical.json is missing or empty",
                        "gnome/27b-notify-lock-details.json holds no notification",
                        "tuna/27c-notify-lock-excluded.json holds no notification"):
            self.assertIn(message, run.stderr)

    def leak(self, state, text):
        tuna = json.loads(json.dumps(self.states[state]))
        tuna["nodes"].append({"role": "label", "name": text, "showing": True, "bounds": [1, 2, 3, 4]})
        self.write("tuna", state, tuna)

    def test_text_gnome_hides_on_the_lock_screen_fails(self):
        self.leak("27-notify-lock", "mail normal body: long")
        run = self.compare()
        self.assertEqual(run.returncode, 1)
        self.assertIn("27-notify-lock: privacy: Tuna Desktop shows 'mail normal body:'", run.stderr)
        self.assertIn("DIFFERS", run.stdout)

    def test_an_excluded_app_listed_fails_even_if_gnome_lists_it(self):
        self.leak("27c-notify-lock-excluded", "Tuna Capture Chat")
        self.write("gnome", "27c-notify-lock-excluded", gnome_dump(
            json.loads((self.dir / "tuna/27c-notify-lock-excluded.json").read_text())))
        run = self.compare()
        self.assertEqual(run.returncode, 1)
        self.assertIn("27c-notify-lock-excluded: privacy: the excluded app is listed", run.stderr)


class Client(unittest.TestCase):
    def test_the_sender_stays_on_the_bus_after_it_sends(self):
        """GNOME drops a notification with its sender, and GIO closes the
        shared bus connection with its last reference (#3278)."""
        seen = {}

        class Connection:
            def call_sync(self, *_args):
                return types.SimpleNamespace(unpack=lambda: (7,))

        def bus_get_sync(*_args):
            connection = Connection()
            seen["bus"] = weakref.ref(connection)
            return connection

        def run():
            seen["on the bus"] = seen["bus"]() is not None

        repository = types.ModuleType("gi.repository")
        repository.Gio = types.SimpleNamespace(
            bus_get_sync=bus_get_sync, BusType=types.SimpleNamespace(SESSION=None),
            DBusCallFlags=types.SimpleNamespace(NONE=0))
        repository.GLib = types.SimpleNamespace(
            Variant=lambda *args: args,
            MainLoop=lambda: types.SimpleNamespace(run=run))
        modules = {"gi": types.ModuleType("gi"), "gi.repository": repository}
        with unittest.mock.patch.dict(sys.modules, modules):
            client = runpy.run_path(str(LIB / "tuna-notify-capture-client.py"))
            with contextlib.redirect_stdout(io.StringIO()) as out:
                client["send"]("mail", "critical")
        self.assertEqual(out.getvalue(), "7\n")
        self.assertTrue(seen["on the bus"], "the client left the bus after sending")


class Wiring(unittest.TestCase):
    def test_the_capture_script_takes_the_flag(self):
        script = (ROOT / "scripts/tuna-parity-capture").read_text()
        for part in ("--notifications-only) NOTIFY_ONLY=1", "tuna-parity-notifications.sh",
                     "notify_capture", 'tuna-notify-capture-client.py" apps'):
            self.assertIn(part, script)
        usage = subprocess.run([str(ROOT / "scripts/tuna-parity-capture"), "--help"],
                               env=dict(os.environ, TUNA_PARITY_PRIVATE_BUS="1"),
                               capture_output=True, text=True, check=True).stdout
        self.assertIn("--notifications-only", usage)
        self.assertNotIn("set -eu", usage)

    def test_the_workflow_takes_and_compares_both_sides(self):
        workflow = (ROOT / ".github/workflows/gnome-reference-capture.yml").read_text()
        steps = {s.split("\n", 1)[0]: s for s in workflow.split("\n      - ")}
        for name in ("name: Use the Ubuntu archive for GTK dependencies",
                     "name: Install the build and capture dependencies",
                     "name: Install gtk4-layer-shell", "name: Build the compositor and shell"):
            self.assertIn("inputs.mode == 'notifications'", steps[name], name)
        order = ["scripts/tuna-gnome-reference --notifications",
                 "scripts/ci-install-gtk4-layer-shell",
                 "scripts/tuna-parity-capture --notifications-only",
                 "scripts/lib/tuna-notifications-compare target/gnome-reference target/tuna-parity "
                 "target/parity-compare", "name: gnome51-notifications"]
        self.assertEqual(sorted(order, key=workflow.index), order)
        upload = workflow[workflow.index("name: gnome51-notifications"):].split("retention-days")[0]
        for path in ("target/gnome-reference/2[67]*", "target/gnome-reference/*.txt",
                     "target/tuna-parity/", "target/parity-compare/"):
            self.assertIn(path, upload)


if __name__ == "__main__":
    unittest.main()
