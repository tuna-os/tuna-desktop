#!/usr/bin/env python3
"""Every `sh` script parses in dash, CI's /bin/sh.

Fedora's sh is bash, so `read x < <(…)` in a proof runs there and stops a CI
lane at that line, with every later gate unrun. The proof's sourced parts have
no shebang of their own.
"""
import shutil
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def sh_scripts():
    tracked = subprocess.run(["git", "ls-files", "-z", "scripts"], cwd=ROOT, check=True,
                             capture_output=True, text=True).stdout.split("\0")
    for name in filter(None, tracked):
        path = ROOT / name
        if not path.is_file():
            continue
        with path.open("rb") as script:
            first = script.readline().strip()
        if first in (b"#!/bin/sh", b"#!/usr/bin/env sh") or \
                path.match("scripts/lib/tuna-gtk-shell-proof-part-*.sh"):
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


if __name__ == "__main__":
    unittest.main()
