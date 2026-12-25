#!/usr/bin/env python3
"""scripts/ci-side-by-side: no failure or empty list passes, and commands overlap."""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

TOOL = Path(__file__).resolve().parents[1] / "ci-side-by-side"


def run(commands, jobs=4):
    return subprocess.run([TOOL], input=commands, capture_output=True, text=True,
                          env={**os.environ, "CI_JOBS": str(jobs)}, timeout=60)


class SideBySide(unittest.TestCase):
    def test_all_pass(self):
        done = run("echo one\n\necho two\n")
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertIn("one", done.stdout)
        self.assertIn("two", done.stdout)

    def test_one_failure_fails_and_the_others_still_run(self):
        done = run("echo broken; exit 3\necho after\n", jobs=1)
        self.assertEqual(done.returncode, 1)
        self.assertIn("after", done.stdout)
        self.assertIn("::error::exit 3: echo broken; exit 3", done.stdout)

    def test_a_command_killed_by_a_signal_fails(self):
        self.assertEqual(run("kill -9 $$\n").returncode, 1)

    def test_no_commands_fail(self):
        self.assertEqual(run("\n").returncode, 1)

    def test_commands_overlap(self):
        # Each side opens the pipe only when the other does.
        with tempfile.TemporaryDirectory() as tmp:
            os.mkfifo(f"{tmp}/pipe")
            self.assertEqual(run(f"echo x > {tmp}/pipe\nread -r _ < {tmp}/pipe\n").returncode, 0)


if __name__ == "__main__":
    unittest.main()
