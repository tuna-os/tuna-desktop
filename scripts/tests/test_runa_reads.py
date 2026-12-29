#!/usr/bin/env python3
"""What the scripts in runa/ read of a session, run against a stand-in `agent` (#3671).

Two ways a read lies. Under pipefail, `grep -q` leaves at the first match and breaks the writer, so
what is there reads as absent. And a read that failed is empty, so it passes for "gone".
"""
import pathlib
import re
import subprocess
import unittest

RUNA = pathlib.Path(__file__).resolve().parents[2] / "runa"
SCRIPTS = {path.name: path.read_text() for path in sorted(RUNA.iterdir())
           if path.is_file() and re.match(rb"#!.*bash", path.read_bytes()[:64])}
# More than a pipe holds, so a reader that leaves at the first match breaks the writer every time.
LONG = "printf 'button \"Capture\"\\nlayer tuna-webcam x\\n'; head -c 1000000 /dev/zero | tr '\\0' '\\n'"
FAILED = "return 1"
HERE = "'button \"Capture\"'"


def function(script, name):
    """The definition of a function, on one line (maybe continued) or closed by a brace of its own; None without one."""
    found = re.search(rf"^([ \t]*){name}\(\) \{{(?:(?:.*\\\n)*.*\}}$|\n(?:.*\n)*?\1\}}$)", SCRIPTS[script], re.M)
    return found and found[0]


def run(script, names, expression, agent=None, setup=""):
    definitions = [function(script, name) for name in names]
    lines = ["set -euo pipefail", setup, f"agent() {{ {agent}; }}" if agent else "",
             *filter(None, definitions), expression]
    return subprocess.run(["bash", "-c", "\n".join(lines)], stderr=subprocess.DEVNULL).returncode


class Screen(unittest.TestCase):
    NAMES = ("has", "both", "shows", "hides")

    def scripts(self, name):
        found = [script for script in SCRIPTS if function(script, name)]
        self.assertGreater(len(found), 25, f"the scripts that define {name}")
        return found

    def test_what_is_there_is_found_in_a_long_answer(self):
        for script in self.scripts("shows"):
            with self.subTest(script):
                self.assertEqual(run(script, self.NAMES, f"shows {HERE}", LONG), 0)

    def test_what_is_there_is_never_said_to_be_gone(self):
        for script in self.scripts("hides"):
            with self.subTest(script):
                self.assertNotEqual(run(script, self.NAMES, f"hides {HERE}", LONG), 0)

    def test_what_is_not_there_is_gone(self):
        for script in self.scripts("hides"):
            with self.subTest(script):
                self.assertEqual(run(script, self.NAMES, f"hides {HERE}", "echo frame"), 0)

    def test_no_answer_is_not_gone(self):
        for script in self.scripts("hides"):
            with self.subTest(script):
                self.assertNotEqual(run(script, self.NAMES, f"hides {HERE}", FAILED), 0)


class Others(unittest.TestCase):
    def test_no_answer_is_not_gone(self):
        for script, names, expression in (
                ("recording", ("bubble", "no_bubble"), "no_bubble"),
                ("programs", ("rests",), "rests"),
                ("settings", ("gone",), "question=x; gone"),
                ("settings", ("off",), "off"),
                ("matrix", ("has", "call", "owned", "gone"), "gone"),
                ("wellbeing", ("gone",), "id() { return 1; }; gone x"),
                ("wellbeing", ("loud",), "id() { echo 1; }; loud x"),
                ("aids", ("unfocused",), "plain=0; light() { return 1; }; unfocused"),
                ("locks", ("not_red",), "work=/; red() { return 2; }; not_red"),
                ("docks", ("hasnt",), "has() { return 2; }; hasnt"),
                ("monitors", ("hasnt",), "has() { return 2; }; hasnt"),
                ("wellbeing", ("coloured",), "gray() { return 2; }; coloured"),
                ("docks", ("same",), "differs() { return 2; }; same"),
                ("lock-monitors", ("no_card",), "card() { return 2; }; no_card 1"),
                ("screenshot-windows", ("window_buttons", "offers"), "offers 0")):
            with self.subTest(script=script, expression=expression):
                self.assertIsNotNone(function(script, names[-1]))
                self.assertNotEqual(run(script, names, expression, FAILED), 0)

    def test_nothing_is_piped_into_a_grep_that_leaves_early(self):
        early = re.compile(r"\|\s*grep\b[^|;&]*?(\s-[a-zA-Z]*q|>\s*/dev/null)")
        found = [f"runa/{script}:{number}: {line.strip()}"
                 for script, text in SCRIPTS.items()
                 for number, line in enumerate(text.splitlines(), 1)
                 if not line.lstrip().startswith("#") and early.search(line)]
        self.assertEqual(found, [])


if __name__ == "__main__":
    unittest.main()
