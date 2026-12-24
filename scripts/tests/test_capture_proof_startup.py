"""No-GPU controls for how two capture proofs start and wait (#2639)."""
import ast
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest


SCRIPTS = Path(__file__).resolve().parents[1]
EXCLUSION = ast.parse((SCRIPTS / "tuna-capture-exclusion-proof").read_text())
SUN_PATH = 108  # sockaddr_un.sun_path, its closing NUL included


class CaptureExclusionWaits(unittest.TestCase):
    """The proof's own wait_state, by_app and dialog_of, on a state file."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.state = Path(directory.name) / "state.json"
        self.names = {"json": json, "time": time, "state": self.state, "art": directory.name,
                      "secret": {"id": 7}}
        wanted = {"wait_state", "by_app", "dialog_of", "showing", "menu_item"}
        functions = [node for node in ast.walk(EXCLUSION)
                     if isinstance(node, ast.FunctionDef) and node.name in wanted]
        self.assertEqual({node.name for node in functions}, wanted)
        exec(compile(ast.Module(functions, []), "tuna-capture-exclusion-proof", "exec"), self.names)

    def write(self, *windows):
        self.state.write_text(json.dumps({"windows": windows}))

    def test_a_missing_window_is_a_timeout_that_names_it(self):
        self.write({"app_id": "tuna-test-secret", "parent_window_id": None})
        with self.assertRaisesRegex(AssertionError, "timed out: Other.*tuna-test-other"):
            self.names["wait_state"](lambda d: self.names["by_app"](d, "tuna-test-other"), "Other", timeout=.2)

    def test_a_missing_dialog_is_a_timeout_that_names_its_window(self):
        self.write({"app_id": "tuna-test-secret", "parent_window_id": None})
        with self.assertRaisesRegex(AssertionError, "timed out: dialog.*window 7"):
            self.names["wait_state"](self.names["dialog_of"], "dialog", timeout=.2)

    def test_a_window_that_opens_later_is_waited_for(self):
        self.write()
        sleeps = []

        def sleep(_seconds):
            sleeps.append(1)
            if len(sleeps) == 2:
                self.write({"app_id": "tuna-test-other", "parent_window_id": 7})

        self.names["time"] = type("Clock", (), {"monotonic": staticmethod(time.monotonic),
                                                "sleep": staticmethod(sleep)})
        found = self.names["wait_state"](lambda d: self.names["by_app"](d, "tuna-test-other"), "Other")
        self.assertEqual(found["windows"][0]["app_id"], "tuna-test-other")
        self.assertEqual(len(sleeps), 2)

    def test_a_menu_item_is_the_button_and_not_the_label_in_it(self):
        def node(role, name, showing=True):
            return {"role": role, "name": name, "showing": showing}

        button = node("button", "Hide from Screen Sharing")
        tree = [node("button", "Hide"), button, node("label", "Hide from Screen Sharing")]
        self.assertIs(self.names["menu_item"](tree, "Hide from Screen Sharing"), button)
        for wrong in (tree + [button], [tree[2]], [node("button", "Hide from Screen Sharing", False)]):
            with self.assertRaises(AssertionError):
                self.names["menu_item"](wrong, "Hide from Screen Sharing")


class ScreenshotFlashRuntime(unittest.TestCase):
    def test_sockets_fit_below_a_deep_artifacts_directory(self):
        """The real proof up to its display, on stand-in tools: its runtime
        directory must leave room for the compositor's control socket."""
        with tempfile.TemporaryDirectory() as directory:
            top = Path(directory)
            tools, modules = top / "tools", top / "modules"
            tools.mkdir()
            (modules / "PIL").mkdir(parents=True)
            (modules / "PIL/__init__.py").write_text("Image = None\n")
            seen = top / "runtime.txt"
            bus = tools / "dbus-daemon"
            bus.write_text(f'#!/bin/sh\nprintf %s "$XDG_RUNTIME_DIR" > "{seen}"\n: > "$XDG_RUNTIME_DIR/bus"\n')
            bus.chmod(0o755)
            artifacts = top / ("a" * 60) / ("b" * 60) / "screenshot-flash"
            env = dict(os.environ)
            env.update(PATH=f"{tools}:{env['PATH']}", PYTHONPATH=str(modules),
                       TUNA_PROOF_SESSION="capture-proof-startup-test",
                       TUNA_XVFB_FIRST="none")  # not a number: tuna-xvfb exits at once
            result = subprocess.run(
                [sys.executable, str(SCRIPTS / "tuna-screenshot-flash-proof"), "--compositor", "/bin/true",
                 "--codec", "/bin/true", "--artifacts", str(artifacts)],
                env=env, capture_output=True, text=True, timeout=60)
            self.assertIn("private display closed before readiness", result.stderr)
            runtime = Path(seen.read_text())
            socket = runtime / "tuna-tuna-flash-proof.control"
            self.assertLess(len(os.fsencode(socket)), SUN_PATH, socket)
            self.assertFalse(runtime.exists(), "the runtime directory outlived the proof")

    def test_a_missing_or_resampled_gnome_reference_stops_the_proof(self):
        name = "tests/gnome-reference/desktop-motion-reference.json"
        resampled = json.loads((SCRIPTS.parent / name).read_text())
        resampled["families"]["flash-screen"]["samples"].pop()
        for text, message in ((None, "cannot read the GNOME 51 flash"),
                              ("{}", "cannot read the GNOME 51 flash"),
                              (json.dumps(resampled), "sampled at [0, 125, 250, 375] ms")):
            with self.subTest(message=message), tempfile.TemporaryDirectory() as directory:
                top = Path(directory)
                (top / "modules/PIL").mkdir(parents=True)
                (top / "modules/PIL/__init__.py").write_text("Image = None\n")
                (top / "scripts").mkdir()
                proof = top / "scripts/tuna-screenshot-flash-proof"
                shutil.copy(SCRIPTS / proof.name, proof)
                if text is not None:
                    (top / name).parent.mkdir(parents=True)
                    (top / name).write_text(text)
                result = subprocess.run(
                    [sys.executable, str(proof), "--compositor", "/bin/true", "--codec", "/bin/true",
                     "--artifacts", str(top / "artifacts")],
                    env=dict(os.environ, PYTHONPATH=str(top / "modules"),
                             TUNA_PROOF_SESSION="capture-proof-startup-test"),
                    capture_output=True, text=True, timeout=60)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
                self.assertFalse((top / "artifacts").exists(), "the proof started anyway")


if __name__ == "__main__":
    unittest.main()
