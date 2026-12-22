#!/usr/bin/env python3
"""Sharded proofs merge back into one artifact, and the coverage check
fails on any gate the shards dropped, added or failed."""
import os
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

    def test_the_installed_run_lists_every_shared_gate(self):
        """gtk-shell-shard and journey-shard source the same proof parts, so a
        gate passes in both runs unless it needs a source build."""
        source_build_only = {"G-A11Y-MENU-CLOSE-STABLE", "G-A11Y-MENU-RESTART", "G-DECORATE-SHELL",
                             "G-EXTENSIONS", "G-EXTENSIONS-CRASH-GUARD", "G-SHELL-CAIRO"}
        entries = [line.split("\t") for line in MANIFEST.read_text().splitlines()
                   if line and not line.startswith("#")]
        source = {gate for artifact, path, gate in entries
                  if (artifact, path) == ("gtk-shell", "assertions.txt")}
        installed = {gate for artifact, path, gate in entries
                     if (artifact, path) == ("tuna-deb-installed-proof", "controls/assertions.txt")}
        self.assertEqual(source - installed, source_build_only)

    def test_the_aggregators_check_every_artifact_of_the_manifest(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        for argument in ("gtk-shell=gtk-shell-artifacts", "journey-shots=journey-artifacts",
                         "tuna-deb-installed-proof=package-artifacts/installed"):
            self.assertIn(argument, workflow)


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


class EdgeStretchGate(unittest.TestCase):
    """G-WS-EDGE-STRETCH's own lines, run against a model compositor whose
    state is only read every 300 ms, as cstate polls. The spring-back lasts
    122 ms, so the gate must hold the animation clock to see it."""

    # Clock, stretch and ease-out-cubic as in workspace_slide.rs.
    MODEL = r"""
set -eu
real=0 frozen= phase=idle start=0 position=0 feedback=false
now() { if [ -n "$frozen" ]; then echo "$frozen"; else echo "$real"; fi; }
publish() {
    jq -n --arg phase "$phase" --argjson t "$(($(now) - start))" --argjson from "$position" \
        --argjson feedback "$feedback" --argjson manual "$([ -n "$frozen" ] && echo true || echo false)" '
        (($from | fabs) / 0.002 * 3) as $ms
        | (if $phase == "easing" and $t < $ms then $from * (1 - $t / $ms | . * . * .) else $from end) as $at
        | {active_workspace: 0, motion_policy: "full", animation_clock_manual: $manual,
           workspace_slide: {edge_feedback: $feedback,
             history: ([{to: 0}] + if $phase == "easing" and $t >= $ms then
               [{gesture: true, motion: "slide", to: 0, duration_ms: ($ms | round), frames: 1}] else [] end),
             in_flight: (if $phase == "idle" or ($phase == "easing" and $t >= $ms) then null else
               {following: ($phase == "following"), position: $at, strip: [0, 1], to_slot: 0,
                from_slot: (if $phase == "following" then 0 else $from end),
                record: {gesture: true, motion: "slide", to: 0, duration_ms: ($ms | round)}} end)}}' >"$CSTATE"
}
cstate() {
    for _ in 1 2 3; do
        real=$((real + 300)); publish
        if jq -e "$1" "$CSTATE" >/dev/null; then return 0; fi
    done
    return 1
}
anim_clock() { frozen=$((1000000 + $1)); publish; }
real_clock() { frozen=; publish; }
swipe_at() {
    case "$1" in
        begin) phase=following position=0 ;;
        update) if [ "$feedback" = true ]; then position=-0.0811; fi ;;
        end) phase=easing start=$(now) ;;
    esac
    publish
}
slide_settled() { cstate ".workspace_slide.in_flight == null" "$2"; }
tuna_gsettings_set() { feedback=$3; publish; }
tuna_gsettings_reset() { feedback=false; publish; }
snapshot_state() { cp "$1" "$2"; }
fail() { echo "$1 fail $2" >&2; exit 1; }
pass() { echo "$1 pass"; }
publish
"""

    def test_the_spring_back_is_seen_however_slowly_the_state_is_polled(self):
        proof = (ROOT / "scripts/lib/tuna-gtk-shell-proof-part-3.sh").read_text()
        start = proof.index('edge_swipe_home="$(jq')
        gate = proof[start:proof.index("\n", proof.index("pass G-WS-EDGE-STRETCH", start)) + 1]
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run(
                ["bash", "-c", self.MODEL + gate], capture_output=True, text=True, timeout=60,
                env={**os.environ, "CSTATE": f"{directory}/state.json", "ARTIFACTS": directory})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "G-WS-EDGE-STRETCH pass\n")


if __name__ == "__main__":
    unittest.main()
