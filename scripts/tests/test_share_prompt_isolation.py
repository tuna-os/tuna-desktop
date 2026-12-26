#!/usr/bin/env python3
"""The helpers of G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION and -SERVICE, without a session: where the
XTEST clicks go, and what the accessibility client records and accepts."""
import importlib.util
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]


def load_client():
    """tuna-share-prompt-a11y.py over a stand-in gi."""
    repository = types.ModuleType("gi.repository")
    repository.Gio = mock.MagicMock()
    repository.GLib = mock.MagicMock()
    repository.GLib.Error = type("Error", (Exception,), {})
    spec = importlib.util.spec_from_file_location(
        "share_prompt_a11y", ROOT / "scripts/lib/tuna-share-prompt-a11y.py")
    module = importlib.util.module_from_spec(spec)
    with mock.patch.dict(sys.modules, {"gi": types.ModuleType("gi"), "gi.repository": repository}):
        spec.loader.exec_module(module)
    return module


class PosixShell(unittest.TestCase):
    def test_the_slice_has_no_bash_only_strings(self):
        # The proof is #!/bin/sh: dash stops at `<<<` and keeps `$'...'` as
        # text. Where sh is bash, the test below passes all the same.
        text = (ROOT / "scripts/lib/tuna-share-prompt-isolation-proof.sh").read_text()
        found = [number for number, line in enumerate(text.splitlines(), 1)
                 # `$'` opens a word; `'^name$'` only ends a pattern.
                 if not line.lstrip().startswith("#") and re.search(r"<<<|(?<![^\s=(])\$'", line)]
        self.assertEqual(found, [], "bash-only <<< or $'...' in a POSIX sh library")


class Points(unittest.TestCase):
    def test_points_are_placed_by_size_against_the_centred_card(self):
        # A 480x300 card, centred on 1280x720, 24px padding, two 210x43
        # buttons. The origins are GTK 4.22's, which leave the padding out.
        found = {"card": {"bounds": [0, 0, 480, 300]},
                 "cancel": {"bounds": [0, 203, 210, 43]},
                 "share": {"bounds": [222, 203, 210, 43]}}
        state = {"layers": [{"namespace": "tuna-share-prompt", "rect": [0, 0, 1280, 720]}]}
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "found.json").write_text(json.dumps(found))
            (Path(tmp) / "state.json").write_text(json.dumps(state))
            out = subprocess.run(
                ["sh", "-c", '. "$1"; sp_points "$2" "$3"', "sh",
                 str(ROOT / "scripts/lib/tuna-share-prompt-isolation-proof.sh"),
                 f"{tmp}/found.json", f"{tmp}/state.json"],
                capture_output=True, text=True)
        self.assertEqual(out.returncode, 0, out.stderr)
        self.assertEqual(out.stdout.split(), ["751,464", "529,464"])


class Changes(unittest.TestCase):
    def run_helper(self, lines, seen, *expected):
        with tempfile.TemporaryDirectory() as tmp:
            changes = Path(tmp) / "requests.changes"
            if lines is not None:
                changes.write_text("".join(f"{line}\n" for line in lines))
            return subprocess.run(
                ["sh", "-c", '. "$1"; shift; sp_changes_are "$@"', "sh",
                 str(ROOT / "scripts/lib/tuna-share-prompt-isolation-proof.sh"),
                 str(changes), str(seen), *expected]).returncode == 0

    def test_only_the_expected_changes_after_the_seen_ones_pass(self):
        post = "POST /shares path=a&shareType=0&shareWith=b&permissions=1"
        self.assertTrue(self.run_helper(None, 0))
        self.assertTrue(self.run_helper([post], 1))
        self.assertTrue(self.run_helper([post], 0, post))
        self.assertTrue(self.run_helper([post, "DELETE /shares/8"], 1, "DELETE /shares/8"))
        self.assertFalse(self.run_helper([post], 0))
        self.assertFalse(self.run_helper([post, post], 0, post))
        self.assertFalse(self.run_helper([post + "&expireDate="], 0, post))
        self.assertFalse(self.run_helper([post], 0, post, "DELETE /shares/8"))


class Gate(unittest.TestCase):
    def test_the_helpers_fail_the_gate_that_uses_them(self):
        # The DRM proof sources them: a failure must name its own gate.
        for setting, gate in (("", "G-CLOUDDRIVE-SHARE-PROMPT-SERVICE"),
                              ("SP_GATE=G-OTHER", "G-OTHER")):
            with tempfile.TemporaryDirectory() as tmp:
                out = subprocess.run(
                    ["sh", "-c", '. "$1"; fail() { echo "$1"; exit 1; }; ' + setting + """
                     SP_REPLY="$2/reply"; echo ok >"$SP_REPLY"; true & SP_CALL_PID=$!
                     sp_declined Escape""", "sh",
                     str(ROOT / "scripts/lib/tuna-share-prompt-isolation-proof.sh"), tmp],
                    capture_output=True, text=True)
            self.assertEqual(out.stdout.split(), [gate], out.stderr)


class DrmCleanup(unittest.TestCase):
    def test_cleanup_returns_with_the_service_and_a_call_running(self):
        # #3088: the keyboard exits at the end of its fifo, so nothing started
        # after `exec 7>` may hold that open while cleanup waits for it. The
        # call is made by sp_request, whose `7>&-` this test covers.
        script = (ROOT / "scripts/tuna-share-prompt-drm-proof").read_text()
        functions = "".join(re.findall(r"^(?:stop|cleanup)\(\) \{\n.*?^\}\n", script, re.M | re.S))
        with tempfile.TemporaryDirectory() as tmp:
            service = Path(tmp) / "service/tuna-clouddrive"
            service.parent.mkdir()
            service.write_text("#!/bin/sh\nexec sleep 30\n")
            service.chmod(0o755)
            (Path(tmp) / "service/home/Nextcloud").mkdir(parents=True)
            # The accessibility client: finds a dialog at once.
            finder = Path(tmp) / "find"
            finder.write_text("#!/bin/sh\necho '{\"texts\": [\"t\"]}' >\"$4\"\n")
            finder.chmod(0o755)
            run = '''. "$1"; eval "$2"; ARTIFACTS="$3"; SP_DIR="$3/service"
                SEATD_PID=; SYSTEM_SEATD=; COMP_PID=; AT_SPI_PID=; STUBS_PID=
                SYSTEM_BUS_PID=; SESSION_BUS_PID=; RUNTIME=
                fail() { echo "$1: $2" >&2; exit 1; }
                PY="$3/find"; ROOT=.; AT_SPI_BUS_ADDRESS=unix:path=x; sp_shot() { :; }
                mkfifo "$3/fifo"; cat "$3/fifo" >/dev/null & KEYBOARD_PID=$!
                exec 7>"$3/fifo"; KEYBOARD_OPEN=1
                sp_service_call() { case "$1" in GetState) echo "'synced'" ;; *) sleep 30 ;; esac; }
                sp_service_start
                sp_request t Share t Request
                cleanup'''
            # A new session, so a hang can be killed with all its children.
            process = subprocess.Popen(
                ["sh", "-c", run, "sh",
                 str(ROOT / "scripts/lib/tuna-share-prompt-isolation-proof.sh"),
                 functions, tmp],
                start_new_session=True)
            try:
                self.assertEqual(process.wait(timeout=10), 0)
            finally:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                process.wait()


class Client(unittest.TestCase):
    def test_find_records_the_card(self):
        client = load_client()
        nodes = {"app": ("tuna-shell-gtk", "application", [0, 0, 0, 0]),
                 "window": ("Share", "window", [0, 0, 1280, 720]),
                 "card": ("Share", "alert", [0, 0, 480, 300]),
                 "title": ("Share", "label", [0, 0, 40, 20]),
                 "cancel": ("Cancel", "button", [0, 203, 210, 43]),
                 "share": ("Share", "button", [222, 203, 210, 43])}
        tree = {"app": ["window"], "window": ["card"], "card": ["title", "cancel", "share"]}

        def call(_bus, name, path, _interface, member, _args=None):
            if member == "ListNames":
                return ([":1.1"],)
            if member == "GetChildren":
                if path == client.ROOT and name == client.REGISTRY:
                    return ([(":1.1", "app")],)
                return ([(name, child) for child in tree.get(path, [])],)
            label, role, bounds = nodes[path]
            return {"Get": (label,), "GetRoleName": (role,),
                    "GetState": ([1 << client.SHOWING, 0],), "GetExtents": (bounds,)}[member]

        with mock.patch.object(client, "call", call):
            found = client.find(None)
        self.assertEqual(found["card"]["bounds"], [0, 0, 480, 300])
        self.assertEqual(found["share"]["path"], "share")
        # The labels below the card, as the service gate reads them.
        self.assertEqual(found["texts"], ["Share"])

        # A dialog whose confirming button has another label.
        nodes["card"] = nodes["window"] = ("Remove Access", "alert", [0, 0, 480, 300])
        nodes["title"] = ("Remove Access", "label", [0, 0, 40, 20])
        nodes["share"] = ("Remove Access", "button", [222, 203, 210, 43])
        with mock.patch.object(client, "call", call):
            found = client.find(None, "Remove Access")
        self.assertEqual(found["share"]["path"], "share")
        self.assertEqual(found["texts"], ["Remove Access"])

    def test_focused_fails_unless_the_button_has_focus(self):
        # #3088: on the DRM backend Tab must have moved focus before Return.
        client = load_client()
        with tempfile.TemporaryDirectory() as tmp:
            found = Path(tmp) / "found.json"
            found.write_text(json.dumps({"share": {"bus": ":1.1", "path": "/share"},
                                         "cancel": {"bus": ":1.1", "path": "/cancel"}}))

            def call(_bus, _name, path, *_args):
                return ([1 << 12 if path == "/cancel" else 0, 0],)

            with mock.patch.object(client, "connect"), mock.patch.object(client, "call", call):
                with mock.patch.object(sys, "argv",
                                       ["a11y", "focused", "unix:path=x", str(found), "cancel"]):
                    client.main()
                with mock.patch.object(sys, "argv",
                                       ["a11y", "focused", "unix:path=x", str(found), "share"]):
                    with self.assertRaises(SystemExit) as failed:
                        client.main()
        self.assertTrue(failed.exception.code)

    def test_press_fails_unless_the_action_was_performed(self):
        client = load_client()
        with tempfile.TemporaryDirectory() as tmp:
            found = Path(tmp) / "found.json"
            found.write_text(json.dumps({"share": {"bus": ":1.1", "path": "/share"}}))
            with mock.patch.object(client, "connect"), \
                    mock.patch.object(sys, "argv", ["a11y", "press", "unix:path=x", str(found)]):
                with mock.patch.object(client, "call", return_value=(True,)):
                    client.main()
                with mock.patch.object(client, "call", return_value=(False,)):
                    with self.assertRaises(SystemExit) as failed:
                        client.main()
        self.assertTrue(failed.exception.code)


if __name__ == "__main__":
    unittest.main()
