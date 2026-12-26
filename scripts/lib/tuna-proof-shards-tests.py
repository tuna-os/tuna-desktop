#!/usr/bin/env python3
"""Sharded proofs merge back into one artifact, and the coverage check
fails on any gate the shards dropped, added or failed."""
import re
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
        self.assertIn(["gtk-shell", "assertions.txt", "G-SCROLL-TABS"], entries)
        self.assertIn(["tuna-deb-installed-proof", "controls/assertions.txt", "G-SCROLL-TABS"], entries)
        self.assertIn(["tuna-deb-installed-proof", "controls/assertions.txt", "G-INSTALLED-START"], entries)

    def test_the_parental_limit_gate_is_required_from_source_and_installed_runs(self):
        """gtk-shell-shard and journey-shard source the same proof parts, so
        both runs must report the gate."""
        entries = [line.split("\t") for line in MANIFEST.read_text().splitlines()]
        self.assertIn(["gtk-shell", "assertions.txt", "G-WELLBEING-PARENTAL"], entries)
        self.assertIn(["tuna-deb-installed-proof", "controls/assertions.txt", "G-WELLBEING-PARENTAL"], entries)

    def test_the_lock_authentication_proofs_gates_are_the_manifests(self):
        """A case added to tuna-lock-auth-proof without its manifest line
        would only fail in the aggregator, after every shard ran."""
        proof = (ROOT / "scripts/tuna-lock-auth-proof").read_text()
        gates = dict(re.findall(r"^ +([A-Z])-\*\) echo (G-[A-Z-]+) ;;$", proof, re.M))
        cases = set(re.findall(r"^ *pass ([A-Z])-", proof, re.M))
        self.assertEqual(cases, set(gates))
        entries = [line.split("\t") for line in MANIFEST.read_text().splitlines()]
        self.assertEqual(sorted(gates.values()),
                         [entry[2] for entry in entries
                          if entry[:2] == ["gtk-shell", "lock-auth/assertions.txt"]])

    def test_the_aggregators_check_every_artifact_of_the_manifest(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        for argument in ("gtk-shell=gtk-shell-artifacts", "journey-shots=journey-artifacts",
                         "tuna-deb-installed-proof=package-artifacts/installed"):
            self.assertIn(argument, workflow)


class GateNames(unittest.TestCase):
    """A gate a proof script names needs its manifest line in the same pull
    request: only a full run would otherwise notice (#3368)."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        write(self.root, {
            "scripts/tuna-x-proof": 'pass G-OLD "old"\n',
            "manifest": "gtk-shell\tx/assertions.txt\tG-OLD\n",
            "elsewhere": "# comment\nscripts/tuna-drm\nG-ONLY-FAILS\n",
            "scripts/tuna-drm": "pass D-ELSEWHERE ok\n",
        })

    def names(self):
        return run("names", "--manifest", self.root / "manifest",
                   "--elsewhere", self.root / "elsewhere", "--root", self.root)

    def test_listed_and_excepted_gates_pass(self):
        write(self.root, {"scripts/lib/y.sh": '# G-COMMENT\nfail G-ONLY-FAILS "no"\nfail "$gate" x\n'
                                             'pass G-OLD-$n x\n',
                          "scripts/tests/test_y.py": '"G-FIXTURE pass"\n'})
        checked = self.names()
        self.assertEqual(checked.returncode, 0, checked.stdout + checked.stderr)

    def test_a_new_gate_fails_and_names_the_line_to_add(self):
        for line in ('pass G-NEW "new"', 'fail G-NEW "broke"', 'lines.append("G-NEW pass ok")',
                     'assert_state G-NEW .locked', 'kr_gate=G-NEW'):
            write(self.root, {"scripts/tuna-x-proof": f'pass G-OLD "old"\n    {line}\n'})
            checked = self.names()
            self.assertEqual(checked.returncode, 1, line)
            self.assertIn("gtk-shell\tx/assertions.txt\tG-NEW", checked.stdout, line)
            self.assertIn("scripts/tuna-x-proof", checked.stdout)

    def test_a_new_script_is_checked(self):
        write(self.root, {"scripts/tuna-new-proof": "pass G-NEW ok\n"})
        checked = self.names()
        self.assertEqual(checked.returncode, 1)
        self.assertIn("<ARTIFACT>\t<FILE>\tG-NEW", checked.stdout)

    def test_the_checked_in_tree_is_in_step(self):
        checked = run("names", "--manifest", MANIFEST, "--elsewhere",
                      ROOT / "scripts/lib/tuna-proof-gates-elsewhere.txt", "--root", ROOT)
        self.assertEqual(checked.returncode, 0, checked.stdout + checked.stderr)

    def test_the_pull_request_check_runs_these_tests(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        job = workflow.split("\n  check-scripts:\n")[1].split("\n  check-lint:\n")[0]
        self.assertIn("python3 scripts/lib/tuna-proof-shards-tests.py", job)


class MediaSourceMerge(unittest.TestCase):
    """A re-run of failed jobs re-runs only the failed shard, so the shards'
    media records can come from earlier attempts of the same run."""

    def setUp(self):
        sys.path.insert(0, str(ROOT / "scripts/lib"))
        import gtk_media_source
        self.merge = gtk_media_source.merge_shards
        self.base = {"merged_commit": "a" * 40, "capture_commit": "b" * 40, "capture_tree": "c" * 40,
                     "built_commit": "b" * 40, "built_tree": "c" * 40,
                     "required_source_inputs_sha256": "d" * 64, "run_id": "50275485601"}

    def record(self, attempt):
        return dict(self.base, run_attempt=str(attempt))

    def launch(self, attempt):
        return dict(self.record(attempt), environment="nested-gtk", tracked_source_clean=True,
                    launched_elfs={"tuna-compositor": {"pid": 1}, "tuna-shell-gtk": {"pid": 2}})

    def test_a_rerun_shard_merges_under_this_attempt(self):
        attempts = [1, 1, 2, 1]
        current, merged = self.merge(self.record(2), [f"gtk-shell-shard-{n}" for n in range(1, 5)],
                                     [self.record(a) for a in attempts], [self.launch(a) for a in attempts])
        self.assertEqual(current["run_attempt"], "2")
        self.assertEqual(merged["run_attempt"], "2")
        self.assertEqual([shard["run_attempt"] for shard in merged["shards"]], ["1", "1", "2", "1"])

    def test_other_source_run_or_later_attempt_is_refused(self):
        for build in (dict(self.record(1), built_tree="e" * 40), dict(self.record(1), run_id="1"),
                      self.record(3)):
            with self.assertRaisesRegex(ValueError, "clean source"):
                self.merge(self.record(2), ["gtk-shell-shard-1"], [build], [self.launch(1)])

    def test_launch_must_match_its_own_shard_build(self):
        with self.assertRaisesRegex(ValueError, "launch evidence"):
            self.merge(self.record(2), ["gtk-shell-shard-1"], [self.record(2)], [self.launch(1)])


if __name__ == "__main__":
    unittest.main()
