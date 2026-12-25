#!/usr/bin/env python3
"""check's cargo tests reuse the workspace test build (#3231).

`-p <package>` unifies features over that package alone, so cargo builds most
of the dependency tree again. A proof selects `--workspace`, or runs the
program already built (scripts/tuna-prebuilt-test).
"""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def check_commands():
    """Each command line of the check job."""
    ci = (ROOT / ".github/workflows/ci.yml").read_text()
    job = re.search(r"^  check:\n(.*?)^  check-scripts:\n", ci, re.M | re.S).group(1)
    return [line.strip() for line in job.splitlines() if not line.lstrip().startswith("#")]


class CheckSharesBuild(unittest.TestCase):
    def test_cargo_tests_select_the_workspace(self):
        commands = [line for line in check_commands() if re.search(r"\bcargo test\b.* -", line)]
        # The workspace run, the program listing and the test list.
        self.assertGreaterEqual(len(commands), 3)
        self.assertEqual([c for c in commands if "--workspace" not in c.split()], [])

    def test_shortcut_proof_is_given_the_build(self):
        # Without it the script builds with -p, for runs by hand.
        calls = [line for line in check_commands() if "scripts/tuna-shortcut-proof" in line]
        self.assertEqual(len(calls), 1)
        self.assertIn('"$RUNNER_TEMP/test-build.json"', calls[0])


if __name__ == "__main__":
    unittest.main()
