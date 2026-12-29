#!/usr/bin/env python3
"""What runa/recording reads of the session, run against a stand-in `agent` (#3671)."""
import pathlib
import re
import subprocess
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[2] / "runa" / "recording"
# More than a pipe holds, so a reader that leaves at the first match breaks the writer every time.
LONG = "printf 'button \"Capture\"\\nlayer tuna-webcam x\\n'; head -c 1000000 /dev/zero | tr '\\0' '\\n'"


def run(agent, expression):
    functions = re.findall(r"^(?:shows|hides|bubble|no_bubble)\(\) \{.*\}$", SCRIPT.read_text(), re.M)
    script = "\n".join(["set -euo pipefail", f"agent() {{ {agent}; }}", *functions, expression])
    return subprocess.run(["bash", "-c", script], stderr=subprocess.DEVNULL).returncode


class Reading(unittest.TestCase):
    def test_what_is_there_is_found_in_a_long_answer(self):
        self.assertEqual(run(LONG, "shows 'button \"Capture\"'"), 0)
        self.assertEqual(run(LONG, "bubble"), 0)

    def test_what_is_there_is_never_said_to_be_gone(self):
        self.assertEqual(run(LONG, "hides 'button \"Capture\"'"), 1)
        self.assertEqual(run(LONG, "no_bubble"), 1)

    def test_what_is_not_there_is_gone(self):
        self.assertEqual(run("echo frame", "hides 'button \"Capture\"'"), 0)
        self.assertEqual(run("echo frame", "no_bubble"), 0)

    def test_no_answer_is_not_gone(self):
        self.assertEqual(run("return 1", "hides 'button \"Capture\"'"), 1)
        self.assertEqual(run("return 1", "no_bubble"), 1)


if __name__ == "__main__":
    unittest.main()
