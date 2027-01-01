#!/usr/bin/env python3
"""Offline tests for scripts/tuna-beta-plan's rules (local git only, no gh)."""

import datetime as dt
import importlib.machinery
import importlib.util
import json
import os
import pathlib
import re
import subprocess
import tempfile
import unittest
from unittest import mock

PATH = pathlib.Path(__file__).resolve().parents[1] / "tuna-beta-plan"
loader = importlib.machinery.SourceFileLoader("tuna_beta_plan", str(PATH))
spec = importlib.util.spec_from_loader("tuna_beta_plan", loader)
plan = importlib.util.module_from_spec(spec)
loader.exec_module(plan)


class Tags(unittest.TestCase):
    def test_next_beta_and_rc(self):
        self.assertEqual(plan.next_tag("v1.0.0-beta.4"), "v1.0.0-beta.5")
        self.assertEqual(plan.next_tag("v1.0.0-rc.1"), "v1.0.0-rc.2")

    def test_final_release_ends_the_automatic_track(self):
        self.assertIsNone(plan.next_tag("v1.0.0"))
        self.assertIsNone(plan.next_tag("v0.0.0-ci"))

    def test_ordering(self):
        tags = ["v1.0.0-beta.10", "v1.0.0-beta.9", "v1.0.0-rc.1", "v0.9.0", "v0.0.0-ci", "baseline-gnome51"]
        valid = [t for t in tags if plan.tag_key(t)]
        self.assertEqual(max(valid, key=plan.tag_key), "v1.0.0-rc.1")
        self.assertEqual(sorted(["v1.0.0", "v1.0.0-rc.1", "v1.0.0-beta.10"], key=plan.tag_key)[-1], "v1.0.0")
        self.assertGreater(plan.tag_key("v1.0.0-beta.10"), plan.tag_key("v1.0.0-beta.9"))


class UserFacing(unittest.TestCase):
    def counts(self, path):
        return bool(plan.USER_FACING.match(path)) and not plan.NOT_USER_FACING.search(path)

    def test_shipped_paths_count(self):
        for path in ("crates/compositor/src/overview.rs", "share/wayland-sessions/tuna.desktop",
                     "packaging/arch/PKGBUILD", "Cargo.lock", "third-party/x/src/lib.rs",
                     "scripts/tuna-release"):
            self.assertTrue(self.counts(path), path)

    def test_docs_ci_and_tests_do_not(self):
        for path in ("docs/release.md", ".github/workflows/ci.yml", "crates/shell-gtk/README.md",
                     "crates/compositor/tests/overview.rs", "scripts/ci-select-lanes", "tests/protocols/x.tsv"):
            self.assertFalse(self.counts(path), path)

    def test_skip_trailer(self):
        self.assertTrue(plan.SKIP_TRAILER.search("fix: x\n\nRelease: skip\n"))
        self.assertTrue(plan.SKIP_TRAILER.search("fix: x\n\nrelease:skip"))
        self.assertFalse(plan.SKIP_TRAILER.search("fix: do not release: skip this"))


class GreenCi(unittest.TestCase):
    # Jobs that succeeded in each kind of run. Skipped jobs are listed too.
    FULL = {"check", "parity-ledger", "ci-gate"}
    LIGHT = {"check", "ci-gate"}  # a batched push (#2062)
    SKIPPED = {"ci-gate"}  # a nightly whose commit already passed (#2105)

    def green(self, *runs):
        """runs, newest first: (id, event, conclusion, jobs that succeeded)."""
        listed = [{"id": i, "event": event, "status": "completed", "conclusion": conclusion,
                   "created_at": f"2026-12-22T{23 - n // 60:02}:{59 - n % 60:02}:00Z"}
                  for n, (i, event, conclusion, _) in enumerate(runs)]
        jobs = {str(i): [{"name": name, "conclusion": "success" if name in passed else "skipped"}
                         for name in ("check", "ci-gate", "parity-ledger")]
                for i, _, _, passed in runs}

        def gh_json(*args):
            path = args[-1]
            if "/workflows/" in path:
                size = int(re.search(r"per_page=(\d+)", path).group(1))
                pages = [{"workflow_runs": listed[at:at + size]} for at in range(0, len(listed), size)]
                return pages if "--slurp" in args else pages[0]
            rows = jobs[path.split("/")[5]]
            if "--slurp" in args:  # every page; without it, only the first
                return [{"jobs": rows[:2]}, {"jobs": rows[2:]}]
            return {"jobs": rows[:2]}
        with mock.patch.object(plan, "gh_json", gh_json):
            return plan.green_ci("a" * 40, "o/r")

    def test_a_skipped_nightly_yields_to_the_run_it_relied_on(self):
        # It proved nothing itself and holds no artifacts to review (#2105).
        nightly = (3, "schedule", "success", self.SKIPPED)
        self.assertEqual(self.green(nightly, (1, "push", "success", self.FULL)), (True, "1"))
        self.assertFalse(self.green(nightly, (1, "push", "failure", self.LIGHT))[0])
        self.assertFalse(self.green(nightly)[0])

    def test_a_full_run_behind_pages_of_skipped_nightlies_still_counts(self):
        # An unchanged main skips one nightly a day; the runs API returns at
        # most 100 runs a page.
        nightlies = [(n, "schedule", "success", self.SKIPPED) for n in range(251, 1, -1)]
        self.assertEqual(self.green(*nightlies, (1, "push", "success", self.FULL)), (True, "1"))
        self.assertFalse(self.green(*nightlies, (1, "push", "failure", self.LIGHT))[0])

    def test_a_light_push_is_never_the_run_to_review(self):
        # Its ci-gate is green, but it ran no proof lane.
        nightly = (3, "schedule", "success", self.SKIPPED)
        light = (2, "push", "success", self.LIGHT)
        full = (1, "workflow_dispatch", "success", self.FULL)
        self.assertEqual(self.green(nightly, light, full), (True, "1"))
        self.assertEqual(self.green(light, full), (True, "1"))
        self.assertFalse(self.green(nightly, light)[0])
        self.assertFalse(self.green(light)[0])

    def test_a_full_run_still_needs_a_green_ci_gate(self):
        self.assertFalse(self.green((1, "push", "success", self.FULL - {"ci-gate"}))[0])

    def test_a_nightly_that_ran_still_counts(self):
        push = (1, "push", "success", self.FULL)
        self.assertEqual(self.green((2, "schedule", "success", self.FULL), push), (True, "2"))
        self.assertFalse(self.green((2, "schedule", "failure", self.LIGHT), push)[0])


class ReleaseBranch(unittest.TestCase):
    """plan() on a clone, with GitHub's runs made up: release/<next tag> replaces main."""

    BRANCH = "release/v1.0.0-beta.2"

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.addCleanup(os.chdir, os.getcwd())
        os.chdir(tmp.name)
        names = {f"GIT_{who}_{what}": "t@example.org" for who in ("AUTHOR", "COMMITTER") for what in ("NAME", "EMAIL")}
        env = mock.patch.dict(os.environ, {**names, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull})
        env.start()
        self.addCleanup(env.stop)
        self.git("init", "-q", "-b", "main")
        self.commit("crates/a", "beta 1")
        self.git("tag", "v1.0.0-beta.1")
        self.commit("docs/reviews/v1.0.0-beta.2.md", "review")
        self.cut = self.commit("crates/b", "feature")
        self.stress: dict[str, str] = {}  # commit -> the branch its green stress run was on
        self.ci: set[str] = set()

    def git(self, *args):
        return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, path, text):
        pathlib.Path(path).parent.mkdir(parents=True, exist_ok=True)
        pathlib.Path(path).write_text(text)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", text)
        return self.git("rev-parse", "HEAD")

    def green(self, sha, branch):
        self.stress = {sha: branch, **self.stress}
        self.ci.add(sha)

    def plan(self):
        for branch in self.git("for-each-ref", "--format=%(refname:short)", "refs/heads").splitlines():
            self.git("update-ref", f"refs/remotes/origin/{branch}", branch)

        def gh_json(*args):
            path = args[-1]
            if "stress.yml" in path:
                rows = [{"event": "workflow_dispatch", "head_sha": sha, "id": 7} for sha, branch in self.stress.items()
                        if f"head_sha={sha}&" in path or f"branch={branch}&" in path]
                return {"workflow_runs": rows}
            return []  # a commit's pull requests

        real = subprocess.run

        def run(args, **kwargs):
            if args[:3] == ["gh", "release", "view"]:
                return subprocess.CompletedProcess(args, 0, json.dumps({"publishedAt": "2026-12-01T00:00:00Z"}), "")
            return real(args, **kwargs)
        with mock.patch.object(plan, "gh_json", gh_json), mock.patch.object(plan.subprocess, "run", run), \
                mock.patch.object(plan, "green_ci", lambda sha, repo: (sha in self.ci, "1")):
            return plan.plan("o/r", 0, dt.datetime(2027, 1, 1, tzinfo=dt.timezone.utc))[0]

    def test_without_one_main_is_released(self):
        self.green(self.cut, "main")
        self.commit("crates/c", "not tested yet")
        out = self.plan()
        self.assertEqual((out["action"], out["branch"], out["sha"]), ("release", "main", self.cut))

    def test_a_branch_of_another_tag_changes_nothing(self):
        self.git("branch", "release/v1.0.0-beta.1")
        self.green(self.cut, "main")
        self.assertEqual(self.plan()["branch"], "main")

    def test_the_commit_it_was_cut_at_keeps_its_runs_from_main(self):
        self.git("branch", self.BRANCH)
        self.green(self.cut, "main")
        self.green(self.commit("crates/c", "newer on main"), "main")
        out = self.plan()
        self.assertEqual((out["action"], out["branch"], out["sha"]), ("release", self.BRANCH, self.cut))

    def test_an_untested_fix_is_waited_for(self):
        self.green(self.cut, "main")
        self.git("switch", "-q", "-c", self.BRANCH)
        fix = self.commit("crates/b", "fix")
        self.assertEqual(self.plan()["action"], "nothing")
        self.stress[fix] = self.BRANCH
        self.assertEqual(self.plan()["action"], "nothing")  # its ci run is not green
        self.ci.add(fix)
        out = self.plan()
        self.assertEqual((out["action"], out["sha"]), ("release", fix))

    def test_it_needs_its_visual_review_too(self):
        self.git("switch", "-q", "-c", self.BRANCH)
        self.green(self.commit("docs/reviews/v1.0.0-beta.2.md", "TBD"), self.BRANCH)
        self.assertEqual(self.plan()["action"], "needs-review")

    def released(self):
        """beta.2 is out from its branch with a fix, and main has moved on."""
        self.git("switch", "-q", "-c", self.BRANCH)
        self.commit("crates/b", "fix")
        self.git("tag", "v1.0.0-beta.2")
        self.git("switch", "-q", "main")
        self.commit("docs/reviews/v1.0.0-beta.3.md", "review")

    def test_the_next_beta_waits_for_the_merge_back(self):
        self.released()
        self.green(self.commit("crates/c", "next"), "main")
        out = self.plan()
        self.assertEqual(out["action"], "stop")
        self.assertIn(self.BRANCH, out["reason"])

    def test_the_merge_back_alone_is_nothing_to_release(self):
        self.released()
        self.git("merge", "-q", "--no-ff", "-m", "Merge pull request #9 from o/release", self.BRANCH)
        self.green(self.git("rev-parse", "HEAD"), "main")
        self.assertEqual(self.plan()["action"], "nothing")
        self.green(self.commit("crates/c", "next"), "main")
        out = self.plan()
        self.assertEqual((out["action"], out["tag"], out["changes"]), ("release", "v1.0.0-beta.3", "1"))


if __name__ == "__main__":
    unittest.main()
