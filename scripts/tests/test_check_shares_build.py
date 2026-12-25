#!/usr/bin/env python3
"""check's later `cargo test` commands reuse the workspace test build (#3231).

`-p <package>` unifies features over that package alone, so cargo builds most
of the dependency tree again. `--workspace --test <name>` builds nothing new.
"""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def check_commands():
    """Each command line of the check job, and of the scripts it runs."""
    ci = (ROOT / ".github/workflows/ci.yml").read_text()
    job = re.search(r"^  check:\n(.*?)^  check-scripts:\n", ci, re.M | re.S).group(1)
    lines = [line for line in job.splitlines() if not line.lstrip().startswith("#")]
    for script in re.findall(r"run: (scripts/tuna-[\w-]+)$", "\n".join(lines), re.M):
        text = (ROOT / script).read_text()
        lines += [line for line in text.splitlines() if not line.lstrip().startswith("#")]
    return lines


class CheckSharesBuild(unittest.TestCase):
    def test_cargo_tests_select_the_workspace(self):
        commands = [line.strip() for line in check_commands() if re.search(r"\bcargo test -", line)]
        # The workspace run, the proofs in ci.yml and those in the scripts.
        self.assertGreater(len(commands), 8)
        self.assertEqual([c for c in commands if "--workspace" not in c.split()], [])


if __name__ == "__main__":
    unittest.main()
