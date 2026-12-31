#!/usr/bin/env python3
"""Offline tests for scripts/tuna-beta-plan's rules (local git only, no gh)."""

import importlib.machinery
import importlib.util
import pathlib
import re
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


if __name__ == "__main__":
    unittest.main()
