#!/usr/bin/env python3
"""Every `sh` script parses in dash, CI's /bin/sh.

Fedora's sh is bash, so `read x < <(…)` in a proof runs there and stops a CI
lane at that line, with every later gate unrun. The libraries it sources often
have no shebang of their own, and CI lints the proof without following them, so
they are shellchecked as sh here. The proof's `fail()` also names the failed gate in a
GitHub error annotation.
"""
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def is_sh_library(name, first):
    """Whether a script is a scripts/lib/*.sh that sh sources: all but bash's own."""
    return Path(name).match("scripts/lib/*.sh") and not (first.startswith(b"#!") and b"bash" in first)


def sh_scripts(libraries_only=False):
    tracked = subprocess.run(["git", "ls-files", "-z", "scripts"], cwd=ROOT, check=True,
                             capture_output=True, text=True).stdout.split("\0")
    for name in filter(None, tracked):
        path = ROOT / name
        if not path.is_file():
            continue
        with path.open("rb") as script:
            first = script.readline().strip()
        if is_sh_library(name, first) or \
                not libraries_only and first in (b"#!/bin/sh", b"#!/usr/bin/env sh"):
            yield name


@unittest.skipUnless(shutil.which("dash"), "dash is not installed")
class ShSyntax(unittest.TestCase):
    def test_sh_scripts_parse_in_dash(self):
        scripts = list(sh_scripts())
        self.assertIn("scripts/tuna-gtk-shell-proof", scripts)
        self.assertIn("scripts/lib/tuna-gtk-shell-proof-part-3.sh", scripts)
        for name in scripts:
            with self.subTest(name):
                parsed = subprocess.run(["dash", "-n", name], cwd=ROOT, capture_output=True, text=True)
                self.assertEqual(parsed.returncode, 0, parsed.stderr)


@unittest.skipUnless(shutil.which("shellcheck"), "shellcheck is not installed")
class ShLibraryLint(unittest.TestCase):
    """The sourced libraries pass shellcheck as sh, one file at a time.

    Following the proof's sources in one run needs over 24 GB. Alone, a library
    neither sees the variables its parent sets (SC2154) nor the parent's use of
    the ones it sets (SC2034), so those two checks are off.
    """

    def lint(self, path):
        return subprocess.run(["shellcheck", "-s", "sh", "-S", "warning", "-e", "SC2154,SC2034", path],
                              cwd=ROOT, capture_output=True, text=True)

    def test_sourced_libraries_lint_as_sh(self):
        libraries = list(sh_scripts(libraries_only=True))
        for name in ("tuna-gtk-shell-proof-part-3.sh", "tuna-dock-proof.sh", "tuna-night-light-proof.sh"):
            self.assertIn(f"scripts/lib/{name}", libraries)
        self.assertNotIn("scripts/lib/tuna-gnome-reference-tests.sh", libraries)
        for name in libraries:
            with self.subTest(name):
                # A `shell=` directive wins over `-s sh`, and would hide bash syntax.
                shells = re.findall(r"^\s*#\s*shellcheck\s.*\bshell=(\w+)", (ROOT / name).read_text(), re.M)
                self.assertLessEqual(set(shells), {"sh"})
                linted = self.lint(name)
                self.assertEqual(linted.returncode, 0, linted.stdout + linted.stderr)

    def test_bash_only_syntax_is_reported(self):
        for code, line in (("SC3011", 'read -r x y <<< "$rect"'), ("SC3001", "read -r x y < <(jq . state)"),
                           ("SC3003", "name=$'a'")):
            with self.subTest(code), tempfile.TemporaryDirectory() as directory:
                library = Path(directory, "part.sh")
                library.write_text(f'# Sourced by a proof.\n{line}\necho "$x $y $name"\n')
                linted = self.lint(library)
                self.assertNotEqual(linted.returncode, 0)
                self.assertIn(code, linted.stdout)


class GateFailureAnnotation(unittest.TestCase):
    """The proof's own `fail()`, run by `sh` with a temporary log and assertions."""

    def run_fail(self, gate, reason, actions=None, log="last log line\n"):
        proof = (ROOT / "scripts/tuna-gtk-shell-proof").read_text()
        functions = "".join(re.findall(r"^(?:annotation_\w+|fail)\(\) \{\n.*?^\}\n", proof, re.M | re.S))
        self.assertIn("\nfail() {", "\n" + functions)
        env = {name: value for name, value in os.environ.items() if name != "GITHUB_ACTIONS"}
        if actions is not None:
            env["GITHUB_ACTIONS"] = actions
        with tempfile.TemporaryDirectory() as directory:
            env.update(ASSERTIONS=f"{directory}/assertions.txt", LOG=f"{directory}/nested.log")
            if log is not None:
                Path(env["LOG"]).write_text(log)
            ran = subprocess.run(["sh", "-c", f'set -eu\n{functions}\nfail "$1" "$2"\necho survived', "sh", gate, reason],
                                 env=env, capture_output=True)
            assertions = Path(env["ASSERTIONS"]).read_bytes().decode()
        # Decoded by hand: text mode would turn the CR LF under test into LF.
        stdout, stderr = ran.stdout.decode(), ran.stderr.decode()
        self.assertEqual(ran.returncode, 1, stderr)
        self.assertEqual(stdout, "")
        self.assertEqual(assertions, f"{gate} fail {reason}\n")
        self.assertTrue(stderr.startswith(f"tuna-gtk-shell-proof: {gate} FAIL: {reason}\n"), stderr)
        return stderr, [line for line in stderr.split("\n") if line.startswith("::error ")]

    def test_actions_failure_is_one_escaped_annotation(self):
        # The log's last line has no newline: the annotation still starts its own.
        _, annotations = self.run_fail("G-A:B,C%", "50% off\r\n::error::forged, a: b", "true", log="cut short")
        self.assertEqual(annotations, ["::error title=G-A%3AB%2CC%25::50%25 off%0D%0A::error::forged, a: b"])

    def test_long_reason_is_bounded_before_escaping(self):
        _, annotations = self.run_fail("G-LONG", "%" * 5000, "true")
        self.assertEqual(annotations, ["::error title=G-LONG::" + "%25" * 2000])

    def test_no_annotation_outside_actions(self):
        for actions in (None, "false"):
            with self.subTest(actions):
                stderr, _ = self.run_fail("G-GATE", "broken", actions)
                self.assertEqual(stderr, "tuna-gtk-shell-proof: G-GATE FAIL: broken\nlast log line\n")

    def test_missing_log_still_annotates(self):
        _, annotations = self.run_fail("G-GATE", "broken", "true", log=None)
        self.assertEqual(annotations, ["::error title=G-GATE::broken"])


if __name__ == "__main__":
    unittest.main()
