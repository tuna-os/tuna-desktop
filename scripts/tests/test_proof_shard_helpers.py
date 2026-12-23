#!/usr/bin/env python3
"""Every part of tuna-gtk-shell-proof can run alone.

--shard N sources part N without the parts before it, so a function that only
another part defines is "not found" there and its gate can never pass. A
shared function belongs in scripts/tuna-gtk-shell-proof, which every shard
loads.
"""
import re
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


class ShardHelpers(unittest.TestCase):
    def test_parts_call_only_their_own_and_shared_functions(self):
        self.assertEqual(missing(code(MAIN), {n: code(p) for n, p in PARTS.items()}), [])

    def test_a_call_into_another_part_is_found(self):
        parts = {1: "wait_for() {\n    :\n}\n", 3: "named() {\n    wait_for a b\n}\n"}
        self.assertEqual(missing("", parts), [(3, "wait_for", 1)])
        self.assertEqual(missing("wait_for() {\n    :\n}\n", parts), [])


if __name__ == "__main__":
    unittest.main()
