#!/usr/bin/env python3
"""Run scripts/ci-prepare-artifacts on real trees and check the gtk-shell upload contract.

The script tests use actual FIFOs, sockets, symlinks and executables in a
temporary directory. The workflow test reads ci.yml; it does not upload
anything and does not substitute for the gtk-shell job.
"""
import hashlib
import os
from pathlib import Path
import re
import socket
import subprocess
import tempfile
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/ci-prepare-artifacts"
WORKFLOW = ROOT / ".github/workflows/ci.yml"


def run(*arguments, cwd):
    # A blocking open of a FIFO would hang here instead of failing.
    return subprocess.run([str(SCRIPT), *arguments], cwd=cwd, text=True, capture_output=True, timeout=30)


class RemoveUnzippableEntries(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.tree = self.root / "artifacts"
        (self.tree / "home/.cache/ibus").mkdir(parents=True)
        (self.tree / "nested.log").write_text("log\n")

    def tearDown(self):
        self.temporary.cleanup()

    def test_fifo_socket_and_dangling_symlink_are_removed_and_named(self):
        os.mkfifo(self.tree / "audio-events")
        listener = socket.socket(socket.AF_UNIX)
        self.addCleanup(listener.close)
        listener.bind(str(self.tree / "home/.cache/ibus/dbus-test"))
        (self.tree / "dangling").symlink_to("missing-target")
        (self.tree / "alias.log").symlink_to("nested.log")

        result = run("artifacts", cwd=self.root)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, "")
        self.assertEqual(sorted(path.relative_to(self.tree).as_posix()
                                for path in self.tree.rglob("*") if not path.is_dir()),
                         ["alias.log", "ci-removed-entries.txt", "nested.log"])
        self.assertEqual(sorted((self.tree / "ci-removed-entries.txt").read_text().splitlines()),
                         ["fifo\taudio-events", "socket\thome/.cache/ibus/dbus-test",
                          "symbolic link\tdangling"])
        self.assertIn("removed 3 non-regular entries from artifacts", result.stdout)

    def test_clean_tree_is_left_alone(self):
        result = run("artifacts", cwd=self.root)
        self.assertEqual((result.returncode, result.stdout, result.stderr), (0, "", ""))
        self.assertEqual([path.name for path in self.tree.iterdir() if path.is_file()], ["nested.log"])

    def test_missing_directory_does_not_stop_the_later_ones(self):
        os.mkfifo(self.tree / "audio-events")
        result = run("never-created", "artifacts", cwd=self.root)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("never-created absent, skipping", result.stdout)
        self.assertFalse((self.tree / "audio-events").exists())


class DetachBulkyEntries(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.tree = self.root / "gtk-shell-artifacts"
        self.files = {
            "bin/tuna-compositor": b"\x7fELF compositor" * 4096,
            "bin/tuna-shell-gtk": b"\x7fELF shell",
            "bin/nested/libgtk4-layer-shell.so.1": b"\x7fELF layer shell",
            "a11y/bin/gtk-tests": b"\x7fELF tests",
        }
        self.evidence = {
            "assertions.txt": b"G-PANEL pass\n",
            "a11y/assertions.txt": b"G-A11Y pass\n",
            "a11y/bin/build-admission.json": b"{}\n",
        }
        for name, data in {**self.files, **self.evidence}.items():
            path = self.tree / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        (self.tree / "bin/tuna-compositor").chmod(0o755)

    def tearDown(self):
        self.temporary.cleanup()

    def tree_files(self, base):
        return {path.relative_to(base).as_posix(): path.read_bytes()
                for path in base.rglob("*") if path.is_file()}

    def detach(self, *paths):
        return run("--detach", "gtk-shell-binaries", "gtk-shell-artifacts", *paths, cwd=self.root)

    def test_named_entries_move_and_the_evidence_records_their_hashes(self):
        result = self.detach("bin", "a11y/bin/gtk-tests")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, "")
        binaries = self.root / "gtk-shell-binaries"
        self.assertEqual(self.tree_files(binaries), self.files)
        self.assertTrue(os.access(binaries / "bin/tuna-compositor", os.X_OK))
        record = (self.tree / "ci-detached-entries.txt").read_text()
        self.assertEqual(self.tree_files(self.tree),
                         {**self.evidence, "ci-detached-entries.txt": record.encode()})
        # bin (sorted by path), then a11y/bin/gtk-tests: argument order.
        self.assertEqual(record.splitlines(), [
            f"{hashlib.sha256(self.files[name]).hexdigest()}  {name}"
            for name in ("bin/nested/libgtk4-layer-shell.so.1", "bin/tuna-compositor",
                         "bin/tuna-shell-gtk", "a11y/bin/gtk-tests")])
        checked = subprocess.run(["sha256sum", "--check", "--strict", str(self.tree / "ci-detached-entries.txt")],
                                 cwd=binaries, text=True, capture_output=True)
        self.assertEqual(checked.returncode, 0, checked.stdout + checked.stderr)
        self.assertIn("detached 4 files from gtk-shell-artifacts to gtk-shell-binaries", result.stdout)

    def test_absent_entry_is_skipped_and_the_rest_still_moves(self):
        (self.tree / "a11y/bin/gtk-tests").unlink()
        result = self.detach("bin", "a11y/bin/gtk-tests")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("gtk-shell-artifacts/a11y/bin/gtk-tests absent, skipping", result.stdout)
        self.assertFalse((self.tree / "bin").exists())
        self.assertFalse((self.root / "gtk-shell-binaries/a11y").exists())
        self.assertEqual(len((self.tree / "ci-detached-entries.txt").read_text().splitlines()), 3)

    def test_absent_directory_or_entries_create_nothing(self):
        before = self.tree_files(self.tree)
        for arguments in (("--detach", "gtk-shell-binaries", "never-created", "bin"),
                          ("--detach", "gtk-shell-binaries", "gtk-shell-artifacts", "target", "a11y/bin/missing")):
            with self.subTest(arguments=arguments):
                result = run(*arguments, cwd=self.root)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("absent, skipping", result.stdout)
                self.assertFalse((self.root / "gtk-shell-binaries").exists())
                self.assertEqual(self.tree_files(self.tree), before)

    def test_occupied_destination_fails_and_keeps_the_entry_with_the_evidence(self):
        (self.root / "gtk-shell-binaries/bin").mkdir(parents=True)
        (self.root / "gtk-shell-binaries/bin/earlier").write_text("kept\n")
        result = self.detach("bin", "a11y/bin/gtk-tests")
        self.assertEqual(result.returncode, 1)
        self.assertIn("could not detach gtk-shell-artifacts/bin to gtk-shell-binaries/bin", result.stderr)
        self.assertEqual(self.tree_files(self.tree / "bin"),
                         {name.removeprefix("bin/"): data for name, data in self.files.items()
                          if name.startswith("bin/")})
        self.assertEqual(self.tree_files(self.root / "gtk-shell-binaries"),
                         {"bin/earlier": b"kept\n", "a11y/bin/gtk-tests": self.files["a11y/bin/gtk-tests"]})
        self.assertEqual((self.tree / "ci-detached-entries.txt").read_text().splitlines(),
                         [f"{hashlib.sha256(self.files['a11y/bin/gtk-tests']).hexdigest()}  a11y/bin/gtk-tests"])

    def test_paths_outside_the_artifact_directory_and_short_usage_are_rejected(self):
        (self.root / "outside").write_text("not evidence\n")
        before = self.tree_files(self.root)
        for arguments in (("--detach", "gtk-shell-binaries", "gtk-shell-artifacts", "bin", "../outside"),
                          ("--detach", "gtk-shell-binaries", "gtk-shell-artifacts", str(self.root / "outside")),
                          ("--detach", "gtk-shell-binaries", "gtk-shell-artifacts", "a11y/../../outside"),
                          ("--detach", "gtk-shell-binaries", "gtk-shell-artifacts", "-delete"),
                          ("--detach", "gtk-shell-binaries", "gtk-shell-artifacts", ""),
                          ("--detach", "gtk-shell-binaries", "gtk-shell-artifacts"),
                          ("--detach",)):
            with self.subTest(arguments=arguments):
                result = run(*arguments, cwd=self.root)
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertEqual(self.tree_files(self.root), before)


class BoundNestedLogs(unittest.TestCase):
    """The full-proof nested.log is unbounded per-frame grid trace; the
    upload must stay under the maintained-media refresh's 512 MiB
    per-member bound (main's reached 645 MB and broke the refresh)."""

    BOUND = 64 * 1024 * 1024

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.tree = self.root / "artifacts"
        self.tree.mkdir(parents=True)

    def tearDown(self):
        self.temporary.cleanup()

    def write_log(self, name, size):
        """A log with a 1 MiB head, filler middle and 1 MiB tail, so a cut
        keeps exactly the last BOUND bytes: filler then tail."""
        path = self.tree / name
        path.parent.mkdir(parents=True, exist_ok=True)
        head, tail = b"H" * (1024 * 1024), b"T" * (1024 * 1024)
        chunk = b"m" * (1024 * 1024)
        with path.open("wb") as stream:
            stream.write(head)
            remaining = size - len(head) - len(tail)
            while remaining > 0:
                step = min(len(chunk), remaining)
                stream.write(chunk[:step])
                remaining -= step
            stream.write(tail)
        return path

    def test_oversized_nested_logs_keep_only_their_tail_and_name_the_cut(self):
        top = self.write_log("nested.log", 70 * 1024 * 1024)
        sub = self.write_log("proof/nested.log", 65 * 1024 * 1024)
        other = self.tree / "big.bin"
        other.write_bytes(b"x" * (70 * 1024 * 1024))

        result = run("artifacts", cwd=self.root)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, "")
        for path in (top, sub):
            kept = path.read_bytes()
            self.assertEqual(len(kept), self.BOUND)
            self.assertEqual(kept, b"m" * (self.BOUND - 1024 * 1024) + b"T" * (1024 * 1024))
        self.assertEqual(other.stat().st_size, 70 * 1024 * 1024)
        self.assertEqual(sorted((self.tree / "ci-truncated-entries.txt").read_text().splitlines()),
                         ["nested.log\t73400320\t67108864", "proof/nested.log\t68157440\t67108864"])
        self.assertIn("truncated artifacts/nested.log from 73400320 to 67108864 bytes", result.stdout)
        self.assertIn("truncated artifacts/proof/nested.log from 68157440 to 67108864 bytes", result.stdout)

    def test_a_log_at_the_bound_and_other_files_are_left_alone(self):
        log = self.write_log("nested.log", self.BOUND)
        small = self.tree / "proof/nested.log"
        small.parent.mkdir(parents=True)
        small.write_text("short\n")

        result = run("artifacts", cwd=self.root)

        self.assertEqual((result.returncode, result.stdout, result.stderr), (0, "", ""))
        self.assertEqual(log.stat().st_size, self.BOUND)
        self.assertEqual(small.read_text(), "short\n")
        self.assertFalse((self.tree / "ci-truncated-entries.txt").exists())

    def test_a_second_run_is_a_noop(self):
        self.write_log("nested.log", 70 * 1024 * 1024)
        first = run("artifacts", cwd=self.root)
        self.assertEqual(first.returncode, 0, first.stderr)
        record = (self.tree / "ci-truncated-entries.txt").read_text()
        kept = (self.tree / "nested.log").read_bytes()

        second = run("artifacts", cwd=self.root)

        self.assertEqual((second.returncode, second.stdout, second.stderr), (0, "", ""))
        self.assertEqual((self.tree / "ci-truncated-entries.txt").read_text(), record)
        self.assertEqual((self.tree / "nested.log").read_bytes(), kept)


class GtkShellUploadContract(unittest.TestCase):
    """#1063: the required evidence must not wait behind the executables.

    The gtk-shell lane runs as gtk-shell-shard jobs whose evidence the
    gtk-shell job merges and uploads as the gtk-shell artifact. Shard 1
    detaches the nested binaries; the gtk-shell job, which builds the
    admitted GTK test executable, detaches it and uploads both as
    gtk-shell-binaries.
    """

    def setUp(self):
        jobs = yaml.safe_load(WORKFLOW.read_text())["jobs"]
        self.job = jobs["gtk-shell-shard"]
        self.steps = self.job["steps"]
        self.aggregator = jobs["gtk-shell"]
        self.merged_steps = self.aggregator["steps"]

    def upload(self, name, steps=None):
        steps = self.steps if steps is None else steps
        found = [(index, step) for index, step in enumerate(steps)
                 if "upload-artifact" in step.get("uses", "") and step["with"]["name"] == name]
        self.assertEqual(len(found), 1, name)
        return found[0]

    def test_evidence_is_prepared_detached_then_uploaded_before_the_executables(self):
        prepared = [index for index, step in enumerate(self.steps)
                    if "scripts/ci-prepare-artifacts" in step.get("run", "")]
        self.assertEqual(len(prepared), 1)
        prepare = self.steps[prepared[0]]
        self.assertEqual(prepare["if"], "always()")
        self.assertEqual(prepare["run"].split("\n"), [
            "scripts/ci-prepare-artifacts gtk-shell-artifacts",
            "scripts/ci-prepare-artifacts --detach gtk-shell-binaries gtk-shell-artifacts bin",
            ""])
        evidence_index, evidence = self.upload("gtk-shell-shard-${{ matrix.shard }}")
        binaries_index, binaries = self.upload("gtk-shell-shard-1-binaries")
        self.assertEqual([evidence_index, binaries_index], [prepared[0] + 1, prepared[0] + 2])
        self.assertEqual(binaries_index, len(self.steps) - 1)
        self.assertEqual(evidence["with"]["path"], "gtk-shell-artifacts/")
        self.assertEqual(binaries["with"]["path"], "gtk-shell-binaries/")
        # The gtk-shell job adds the GTK test executable, then uploads the
        # evidence before the executables.
        detach = [index for index, step in enumerate(self.merged_steps)
                  if "ci-prepare-artifacts --detach" in step.get("run", "")]
        self.assertEqual(len(detach), 1)
        self.assertEqual(self.merged_steps[detach[0]]["run"],
                         "scripts/ci-prepare-artifacts --detach gtk-shell-binaries gtk-shell-artifacts a11y/bin/gtk-tests")
        download = self.merged_steps[detach[0] - 1]
        self.assertIn("download-artifact", download["uses"])
        self.assertEqual(download["with"], {"name": "gtk-shell-shard-1-binaries", "path": "gtk-shell-binaries"})
        merged_index, _ = self.upload("gtk-shell", self.merged_steps)
        all_index, _ = self.upload("gtk-shell-binaries", self.merged_steps)
        self.assertEqual([merged_index, all_index], [detach[0] + 1, detach[0] + 2])
        self.assertEqual(all_index, len(self.merged_steps) - 1)

    def test_both_uploads_are_required_and_bounded_inside_the_job_deadline(self):
        _, evidence = self.upload("gtk-shell-shard-${{ matrix.shard }}")
        _, shard_binaries = self.upload("gtk-shell-shard-1-binaries")
        _, merged = self.upload("gtk-shell", self.merged_steps)
        _, binaries = self.upload("gtk-shell-binaries", self.merged_steps)
        # The evidence always uploads; the executables (~300 MB) upload when
        # the job failed and on every push, schedule and dispatch run, not
        # on a passing pull request.
        self.assertEqual(evidence["if"], "always()")
        self.assertEqual(merged["if"], "always()")
        self.assertEqual(shard_binaries["if"],
                         "${{ matrix.shard == 1 && (failure() || github.event_name != 'pull_request') }}")
        self.assertEqual(binaries["if"], "${{ failure() || github.event_name != 'pull_request' }}")
        for step in (evidence, shard_binaries, merged, binaries):
            self.assertEqual(step["with"]["if-no-files-found"], "error")
            self.assertNotIn("continue-on-error", step)
        self.assertEqual((evidence["timeout-minutes"], shard_binaries["timeout-minutes"]), (5, 10))
        self.assertLess(evidence["timeout-minutes"] + shard_binaries["timeout-minutes"], self.job["timeout-minutes"])
        self.assertEqual((merged["timeout-minutes"], binaries["timeout-minutes"]), (5, 10))
        self.assertLess(merged["timeout-minutes"] + binaries["timeout-minutes"], self.aggregator["timeout-minutes"])

    def test_a_failed_shard_skips_only_the_media_seal(self):
        """#2623: the seal rejects a failed shard's assertions, so it must
        not keep the GTK proofs from running; the job still ends red."""
        def index(name):
            found = [i for i, step in enumerate(self.merged_steps) if step.get("name", "").startswith(name)]
            self.assertEqual(len(found), 1, name)
            return found[0]

        merge = self.merged_steps[index("Merge the shards' evidence")]
        self.assertEqual(merge["env"], {"SHARDS": "${{ needs.gtk-shell-shard.result }}"})
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            receipt = root / "shards/gtk-shell-shard-1/media-source.json"
            receipt.parent.mkdir(parents=True)
            receipt.write_text("{}")
            stub = 'python3() { echo "ran $1 $2"; }\n'
            for result in ("success", "failure"):
                ran = subprocess.run(["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", stub + merge["run"]],
                                     cwd=root, env={**os.environ, "SHARDS": result},
                                     text=True, capture_output=True, timeout=30)
                self.assertEqual(ran.returncode, 0, ran.stderr)
                self.assertIn("ran scripts/lib/tuna-proof-shards.py merge", ran.stdout)
                self.assertEqual("ran scripts/lib/gtk_media_source.py merge" in ran.stdout, result == "success")
                self.assertEqual("provenance not sealed" in ran.stdout, result != "success")
        proofs = index("Prove real GTK OSD fade-out")
        for name in ("Require every gate of a full unsharded run", "Require every gtk-shell shard to have passed"):
            required = index(name)
            self.assertGreater(required, proofs)
            self.assertNotIn("if", self.merged_steps[required])
            self.assertNotIn("continue-on-error", self.merged_steps[required])

    def test_the_parity_ledger_still_reads_the_evidence_upload(self):
        _, evidence = self.upload("gtk-shell", self.merged_steps)
        self.assertEqual(evidence["id"], "gtk_artifact")
        self.assertEqual(self.aggregator["outputs"]["proof_artifact_id"],
                         "${{ steps.gtk_artifact.outputs.artifact-id }}")
        # The executables the proofs ran from are still produced inside the evidence tree.
        self.assertIn("gtk-shell-artifacts/a11y/bin/gtk-tests",
                      "\n".join(step.get("run", "") for step in self.merged_steps))
        self.assertIn("mkdir -p gtk-shell-artifacts/bin",
                      "\n".join(step.get("run", "") for step in self.steps))


class VisualReviewUploads(unittest.TestCase):
    """#1762: the frames a release's visual review compares, as small artifacts.

    The gtk-shell artifact is too large to hand to a reviewer.
    """

    FRAMES = {
        "gtk-shell": ("gtk-shell-artifacts", (
            "03-quick-settings.png", "08-tile-preview.png", "08b-switcher.png",
            "08d-window-switcher-all-workspaces.png", "09-overview-shell.png", "10-search.png",
            "12-banner.png", "23b-lock-background.png", "24-unlock-prompt.png",
            "24f-workspace-popup.png")),
        "journey": ("journey-artifacts", ("04-after-enter.png", "04b-probe-window.png")),
    }

    def setUp(self):
        self.jobs = yaml.safe_load(WORKFLOW.read_text())["jobs"]

    def upload(self, job):
        found = [(index, step) for index, step in enumerate(self.jobs[job]["steps"])
                 if step.get("with", {}).get("name") == f"visual-review-{job}"]
        self.assertEqual(len(found), 1, job)
        return found[0]

    def test_each_upload_lists_only_the_review_frames(self):
        for job, (root, frames) in self.FRAMES.items():
            _, step = self.upload(job)
            self.assertIn("upload-artifact@", step["uses"])
            self.assertEqual(step["if"], "always()")
            self.assertEqual(step["timeout-minutes"], 5)
            self.assertEqual(step["with"]["if-no-files-found"], "warn")
            self.assertIn("&& 7 || 14", step["with"]["retention-days"])
            expected = [f"{root}/assertions.txt"]
            for frame in frames:
                expected += [f"{root}/{frame}", f"{root}/shards/*/{frame}"]
            self.assertEqual(sorted(step["with"]["path"].split()), sorted(expected))

    def test_the_gtk_shell_frames_upload_before_the_binaries_download(self):
        index, _ = self.upload("gtk-shell")
        download = [i for i, step in enumerate(self.jobs["gtk-shell"]["steps"])
                    if step.get("with", {}).get("name") == "gtk-shell-shard-1-binaries"]
        self.assertEqual(len(download), 1)
        self.assertLess(index, download[0])

    def test_every_listed_frame_is_still_taken(self):
        sources = {
            "gtk-shell": [ROOT / "scripts/tuna-gtk-shell-proof",
                          *(ROOT / "scripts/lib").glob("tuna-gtk-shell-proof-part-*.sh")],
            "journey": [ROOT / "scripts/tuna-journey"],
        }
        for job, (_, frames) in self.FRAMES.items():
            text = "\n".join(path.read_text() for path in sources[job])
            for frame in frames:
                self.assertRegex(text, rf'(scrot (-o )?"\$ARTIFACTS/|shot "){re.escape(frame)}"')


class GtkShellBinaryCollection(unittest.TestCase):
    """#1124: an earlier failure must stay the job's reported failure.

    Runs the workflow's own collection script under the runner's default
    shell options, with /usr/local/lib pointed at a temporary tree.
    """

    BINARIES = ("tuna-compositor", "tuna-shell-gtk", "tuna-wallpaper-svg", "tuna-x11-frames")
    LIBRARIES = ("libgtk4-layer-shell.so", "libgtk4-layer-shell.so.0")
    EXAMPLE = "examples/tuna-bell-client"

    def setUp(self):
        steps = yaml.safe_load(WORKFLOW.read_text())["jobs"]["gtk-shell-shard"]["steps"]
        found = [step for step in steps if "mkdir -p gtk-shell-artifacts/bin" in step.get("run", "")]
        self.assertEqual(len(found), 1)
        self.step = found[0]
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.lib = self.root / "usr-local-lib"
        (self.root / "target/debug").mkdir(parents=True)
        (self.lib / "x86_64-linux-gnu").mkdir(parents=True)

    def tearDown(self):
        self.temporary.cleanup()

    def build(self, *names, libraries=LIBRARIES, example=False):
        for name in names:
            (self.root / "target/debug" / name).write_text(name)
        for name in libraries:
            (self.lib / "x86_64-linux-gnu" / name).write_text(name)
        if example:
            (self.root / "target/debug/examples").mkdir()
            (self.root / "target/debug/examples/tuna-bell-client").write_text("bell")

    def collect(self, job_status):
        script = self.step["run"].replace("/usr/local/lib", str(self.lib))
        return subprocess.run(["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", script],
                              cwd=self.root, env={**os.environ, "JOB_STATUS": job_status},
                              text=True, capture_output=True, timeout=30)

    def collected(self):
        # Files only: the step always creates bin/examples, even when it is empty.
        bin_dir = self.root / "gtk-shell-artifacts/bin"
        return sorted(path.relative_to(bin_dir).as_posix() for path in bin_dir.rglob("*") if path.is_file())

    def test_step_always_runs_and_reads_the_job_status(self):
        # In shard 1, whose binaries the gtk-shell job uploads.
        self.assertEqual(self.step["if"], "${{ matrix.shard == 1 && always() }}")
        self.assertEqual(self.step["env"]["JOB_STATUS"], "${{ job.status }}")

    def test_everything_built_collects_every_binary_and_library(self):
        self.build(*self.BINARIES, example=True)
        result = self.collect("success")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.collected(), sorted(self.BINARIES + self.LIBRARIES + (self.EXAMPLE,)))
        self.assertNotIn("::warning::", result.stdout)

    def test_unversioned_library_directory_is_the_fallback(self):
        self.build(*self.BINARIES, libraries=(), example=True)
        (self.lib / "libgtk4-layer-shell.so.0").write_text("flat")
        result = self.collect("success")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.collected(),
                         sorted(self.BINARIES + ("libgtk4-layer-shell.so.0", self.EXAMPLE)))

    def test_after_an_earlier_failure_what_exists_is_collected_without_a_new_failure(self):
        self.build("tuna-compositor", "tuna-shell-gtk")
        result = self.collect("failure")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.collected(), sorted(("tuna-compositor", "tuna-shell-gtk") + self.LIBRARIES))
        self.assertIn("::warning::not collected, never built or installed: target/debug/tuna-wallpaper-svg",
                      result.stdout)
        self.assertIn("::warning::not collected, never built or installed: target/debug/examples/tuna-bell-client",
                      result.stdout)

    def test_failure_before_any_build_or_install_still_succeeds(self):
        self.build(libraries=())
        result = self.collect("failure")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.collected(), [])
        # Four binaries, the layer-shell library's literal fallback path, and the bell example.
        self.assertEqual(result.stdout.count("::warning::"), 6)

    def test_a_missing_binary_fails_the_step_when_nothing_failed_before(self):
        self.build("tuna-compositor", "tuna-shell-gtk")
        result = self.collect("success")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("target/debug/tuna-wallpaper-svg", result.stdout)


if __name__ == "__main__":
    unittest.main()
