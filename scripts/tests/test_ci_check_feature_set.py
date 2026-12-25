#!/usr/bin/env python3
"""check's test commands keep the feature set its workspace test built.

`cargo test -p <crate>` resolves fewer features than `cargo test --workspace`,
so it rebuilds shared dependencies (smithay and the compositor among them)
while every merge waits for this job (#3234).
"""

import pathlib
import re
import unittest

WORKFLOW = pathlib.Path(__file__).resolve().parents[2] / ".github/workflows/ci.yml"


class CheckFeatureSet(unittest.TestCase):
    def test_every_cargo_test_in_check_selects_the_workspace(self):
        job = re.search(
            r"^  check:\n(.*?)(?=^  [\w-]+:$)", WORKFLOW.read_text(), re.M | re.S
        )
        self.assertIsNotNone(job, "ci.yml has no check job")
        commands = [
            line.strip()
            for line in job[1].splitlines()
            if "cargo test" in line
            and not line.lstrip().startswith(("#", "echo "))
            # The vendored crates are their own workspaces.
            and "--manifest-path" not in line
        ]
        self.assertTrue(commands, "check runs no cargo test")
        for command in commands:
            args = command[command.index("cargo test") :].split(" -- ")[0].split()
            self.assertIn("--workspace", args, command)
            self.assertNotIn("-p", args, command)


if __name__ == "__main__":
    unittest.main()
