#!/usr/bin/env python3
"""Sharded proofs merge back into one artifact, and the coverage check
fails on any gate the shards dropped, added or failed."""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/lib/tuna-proof-shards.py"
MANIFEST = ROOT / "scripts/lib/tuna-proof-shards.manifest"


def run(*args):
    return subprocess.run([sys.executable, str(SCRIPT), *map(str, args)],
                          capture_output=True, text=True, timeout=60)


def write(root, files):
    for rel, text in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)


class Shards(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)
        self.full = self.root / "full"
        write(self.full, {
            "assertions.txt": "G-A pass one\nG-B pass two\nG-C pass three\n",
            "a11y/assertions.txt": "A11Y-X pass x\n",
        })
        listed = run("manifest", f"gtk-shell={self.full}")
        self.assertEqual(listed.returncode, 0, listed.stderr)
        self.manifest = self.root / "manifest"
        self.manifest.write_text(listed.stdout)

    def tearDown(self):
        self.directory.cleanup()

    def shards(self, one, two):
        for name, files in (("gtk-shell-shard-1", one), ("gtk-shell-shard-2", two)):
            write(self.root / name, files)
        merged = run("merge", "--out", self.root / "merged",
                     self.root / "gtk-shell-shard-1", self.root / "gtk-shell-shard-2")
        self.assertEqual(merged.returncode, 0, merged.stderr)
        return self.root / "merged"

    def check(self, directory):
        return run("check", "--manifest", self.manifest, f"gtk-shell={directory}")

    def test_manifest_lists_every_gate_by_artifact_and_file(self):
        lines = [line for line in self.manifest.read_text().splitlines() if not line.startswith("#")]
        self.assertEqual(lines, ["gtk-shell\ta11y/assertions.txt\tA11Y-X",
                                 "gtk-shell\tassertions.txt\tG-A", "gtk-shell\tassertions.txt\tG-B",
                                 "gtk-shell\tassertions.txt\tG-C"])

    def test_manifest_refuses_a_run_with_a_failure(self):
        write(self.full, {"assertions.txt": "G-A pass one\nG-B fail two\n"})
        listed = run("manifest", f"gtk-shell={self.full}")
        self.assertNotEqual(listed.returncode, 0)
        self.assertIn("G-B fail two", listed.stderr)

    def test_disjoint_shards_merge_to_the_full_coverage(self):
        merged = self.shards({"assertions.txt": "G-A pass one\nG-B pass two\n", "01.png": "a"},
                             {"assertions.txt": "G-C pass three\n", "a11y/assertions.txt": "A11Y-X pass x\n"})
        self.assertEqual((merged / "assertions.txt").read_text(),
                         "G-A pass one\nG-B pass two\nG-C pass three\n")
        self.assertEqual((merged / "01.png").read_text(), "a")
        checked = self.check(merged)
        self.assertEqual(checked.returncode, 0, checked.stdout + checked.stderr)
        self.assertIn("coverage matches", checked.stdout)
        self.assertIn("4 gates in 2 assertions files", checked.stdout)

    def test_a_dropped_gate_fails_and_is_named(self):
        merged = self.shards({"assertions.txt": "G-A pass one\n"},
                             {"assertions.txt": "G-C pass three\n", "a11y/assertions.txt": "A11Y-X pass x\n"})
        checked = self.check(merged)
        self.assertEqual(checked.returncode, 1)
        self.assertIn("MISSING     gtk-shell\tassertions.txt\tG-B", checked.stdout)
        self.assertIn("regenerate the manifest", checked.stderr)

    def test_an_unexpected_or_moved_gate_fails(self):
        merged = self.shards({"assertions.txt": "G-A pass one\nG-B pass two\nG-NEW pass new\n"},
                             {"assertions.txt": "G-C pass three\n", "other/assertions.txt": "A11Y-X pass x\n"})
        checked = self.check(merged)
        self.assertEqual(checked.returncode, 1)
        self.assertIn("UNEXPECTED  gtk-shell\tassertions.txt\tG-NEW", checked.stdout)
        # The same gate in another assertions file is not the same coverage.
        self.assertIn("MISSING     gtk-shell\ta11y/assertions.txt\tA11Y-X", checked.stdout)
        self.assertIn("UNEXPECTED  gtk-shell\tother/assertions.txt\tA11Y-X", checked.stdout)

    def test_a_recorded_failure_fails_even_with_every_gate_passed(self):
        merged = self.shards({"assertions.txt": "G-A pass one\nG-B pass two\n"},
                             {"assertions.txt": "G-C pass three\nG-D fail broke\n",
                              "a11y/assertions.txt": "A11Y-X pass x\n"})
        checked = self.check(merged)
        self.assertEqual(checked.returncode, 1)
        self.assertIn("FAILED      gtk-shell/assertions.txt:4: G-D fail broke", checked.stdout)

    def test_files_shards_wrote_differently_are_kept_per_shard(self):
        merged = self.shards({"assertions.txt": "G-A pass one\n", "nested.log": "one\n", "same": "x"},
                             {"assertions.txt": "G-B pass two\n", "nested.log": "two\n", "same": "x"})
        self.assertFalse((merged / "nested.log").exists())
        self.assertEqual((merged / "shards/gtk-shell-shard-1/nested.log").read_text(), "one\n")
        self.assertEqual((merged / "shards/gtk-shell-shard-2/nested.log").read_text(), "two\n")
        self.assertEqual((merged / "same").read_text(), "x")
        self.assertFalse((merged / "shards/gtk-shell-shard-1/same").exists())

    def test_named_shards_keep_their_names(self):
        write(self.root / "a/journey-artifacts", {"x.log": "a"})
        write(self.root / "b/journey-artifacts", {"x.log": "b"})
        merged = run("merge", "--out", self.root / "m",
                     f"journey-shard-1={self.root / 'a/journey-artifacts'}",
                     f"journey-shard-2={self.root / 'b/journey-artifacts'}")
        self.assertEqual(merged.returncode, 0, merged.stderr)
        self.assertEqual((self.root / "m/shards/journey-shard-2/x.log").read_text(), "b")
        clash = run("merge", "--out", self.root / "n", f"s={self.root / 'a'}", f"s={self.root / 'b'}")
        self.assertNotEqual(clash.returncode, 0)

    def test_check_refuses_an_artifact_the_manifest_does_not_know(self):
        checked = run("check", "--manifest", self.manifest, f"journey-shots={self.full}")
        self.assertNotEqual(checked.returncode, 0)
        self.assertIn("no gates for journey-shots", checked.stderr)


class CheckedInManifest(unittest.TestCase):
    """The manifest CI checks against is well formed and covers every
    artifact the aggregators check."""

    def test_manifest_parses_and_names_each_checked_artifact(self):
        entries = [line.split("\t") for line in MANIFEST.read_text().splitlines()
                   if line and not line.startswith("#")]
        self.assertTrue(all(len(entry) == 3 and all(entry) for entry in entries))
        self.assertEqual(len({tuple(entry) for entry in entries}), len(entries))
        self.assertEqual({entry[0] for entry in entries},
                         {"gtk-shell", "journey-shots", "tuna-deb-installed-proof"})
        self.assertIn(["gtk-shell", "assertions.txt", "G-SHELL-STABLE"], entries)
        self.assertIn(["tuna-deb-installed-proof", "controls/assertions.txt", "G-INSTALLED-START"], entries)

    def test_the_aggregators_check_every_artifact_of_the_manifest(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        for argument in ("gtk-shell=gtk-shell-artifacts", "journey-shots=journey-artifacts",
                         "tuna-deb-installed-proof=package-artifacts/installed"):
            self.assertIn(argument, workflow)


if __name__ == "__main__":
    unittest.main()
