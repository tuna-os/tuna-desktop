#!/usr/bin/env python3
"""Every part of tuna-gtk-shell-proof can run alone.

--shard N sources part N without the parts before it, so a function that only
another part defines is "not found" there and its gate can never pass. A
shared function belongs in scripts/tuna-gtk-shell-proof, which every shard
loads.
"""
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MAIN = ROOT / "scripts/tuna-gtk-shell-proof"
PARTS = {n: ROOT / f"scripts/lib/tuna-gtk-shell-proof-part-{n}.sh" for n in range(1, 5)}
DEFINITION = re.compile(r"^[ \t]*([a-z_][a-z0-9_]*)\(\)", re.M)


def code(path):
    """The script without its comment lines."""
    return "\n".join(line for line in path.read_text().splitlines() if not line.lstrip().startswith("#"))


def missing(main, parts):
    """(part, function, defining part) for each call that a lone shard cannot resolve."""
    shared = set(DEFINITION.findall(main))
    defined = {n: set(DEFINITION.findall(text)) for n, text in parts.items()}
    found = []
    for n, text in parts.items():
        for other, names in defined.items():
            for name in sorted(names - defined[n] - shared) if other != n else ():
                # In command position: first on its line, or after a separator or a keyword.
                call = rf"(?:^|[;&|({{!]|\b(?:if|then|else|do|until|while)\b)[ \t]*{name}(?=[ \t;)]|$)"
                if re.search(call, text, re.M):
                    found.append((n, name, other))
    return found


def function(name):
    """The source of one of the main script's functions."""
    return re.search(rf"^{name}\(\) \{{\n.*?^\}}\n", MAIN.read_text(), re.M | re.S).group(0)


class FailureEvidence(unittest.TestCase):
    """What a failed notification gate leaves behind (#2385)."""

    def run_sh(self, script, tools=()):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            for name, body in tools:
                tool = tmp / name
                tool.write_text(f"#!/bin/sh\n{body}\n")
                tool.chmod(0o755)
            # An aborted shell, then more of the next one's lines than fail prints.
            (tmp / "log").write_text(
                "(tuna-shell-gtk:7): GLib-ERROR **: 12:10:48.768: g_variant_new: expected '(so)'\n"
                "tuna-compositor: shell supervision: ShellExited { code: None }\n"
                + "tuna-shell-gtk: starting\n" * 40)
            (tmp / "state.json").write_text('{"overview_open": true}\n')
            env = {**os.environ, "PATH": f"{tmp}:{os.environ['PATH']}", "GITHUB_ACTIONS": "",
                   "ARTIFACTS": td, "ASSERTIONS": f"{td}/assertions.txt", "LOG": f"{td}/log",
                   "CSTATE": f"{td}/state.json", "ROOT": str(ROOT), "PY": "fake-py"}
            run = subprocess.run(["sh", "-euc", script], env=env, capture_output=True, text=True, timeout=30)
            return run, {f.name: f.read_text() for f in tmp.iterdir() if f.is_file()}

    def test_a_failed_gate_keeps_the_screen_tree_and_state(self):
        script = "".join(map(function, ("annotation_error", "fail", "notify_fail"))) + "notify_fail G-X 'no button'"
        scrot = 'for out; do :; done; echo picture >"$out"'
        run, files = self.run_sh(script, [("scrot", scrot), ("fake-py", 'echo tree >"$3"')])
        self.assertEqual(run.returncode, 1)
        self.assertEqual(files["G-X-fail.png"], "picture\n")
        self.assertEqual(files["G-X-fail-a11y.json"], "tree\n")
        self.assertIn("overview_open", files["G-X-fail-state.json"])
        self.assertEqual(files["assertions.txt"], "G-X fail no button\n")
        # A press that fails because the shell died says so.
        for text in (files["G-X-fail-shell.log"], run.stderr):
            self.assertIn("GLib-ERROR", text)
            self.assertIn("ShellExited", text)
        self.assertNotIn("starting", files["G-X-fail-shell.log"])
        # Evidence that cannot be had does not hide the failure itself.
        run, files = self.run_sh(script, [("scrot", "exit 1"), ("fake-py", "exit 1")])
        self.assertEqual(run.returncode, 1)
        self.assertEqual(files["assertions.txt"], "G-X fail no button\n")
        self.assertIn("G-X FAIL: no button", run.stderr)

    def test_every_notification_gate_keeps_it(self):
        self.assertEqual(re.findall(r"(?<!notify_)fail G-NOTIFY.*", code(PARTS[1])), [])

    def test_a_printed_state_says_what_was_awaited(self):
        run, _ = self.run_sh(function("cstate") + "cstate '.overview_open | not' 'search closed' 0")
        self.assertEqual(run.returncode, 1)
        self.assertRegex(run.stderr, r"\d\d:\d\d:\d\d waiting for search closed; compositor state was:")
        self.assertIn("overview_open", run.stderr)


class ShardHelpers(unittest.TestCase):
    def test_parts_call_only_their_own_and_shared_functions(self):
        self.assertEqual(missing(code(MAIN), {n: code(p) for n, p in PARTS.items()}), [])

    def test_a_call_into_another_part_is_found(self):
        parts = {1: "wait_for() {\n    :\n}\n", 3: "named() {\n    wait_for a b\n}\n"}
        self.assertEqual(missing("", parts), [(3, "wait_for", 1)])
        self.assertEqual(missing("wait_for() {\n    :\n}\n", parts), [])


if __name__ == "__main__":
    unittest.main()
