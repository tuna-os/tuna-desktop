#!/usr/bin/env python3
"""Offline tests for scripts/tuna-beta-plan's pure rules (no git, no gh)."""

import importlib.machinery
import importlib.util
import pathlib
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
    def green(self, *runs):
        """runs, newest first: (id, event, conclusion, check's conclusion)."""
        listed = [{"id": i, "event": event, "status": "completed", "conclusion": conclusion,
                   "created_at": f"2026-12-22T{23 - n:02}:00:00Z"}
                  for n, (i, event, conclusion, _) in enumerate(runs)]
        jobs = {str(i): [{"name": "check", "conclusion": check}, {"name": "ci-gate", "conclusion": "success"}]
                for i, _, _, check in runs}

        def gh_json(_, path):
            return {"workflow_runs": listed} if "/workflows/" in path else {"jobs": jobs[path.split("/")[5]]}
        with mock.patch.object(plan, "gh_json", gh_json):
            return plan.green_ci("a" * 40, "o/r")

    def test_a_skipped_nightly_yields_to_the_run_it_relied_on(self):
        # It proved nothing itself and holds no artifacts to review (#2105).
        self.assertEqual(self.green((2, "schedule", "success", "skipped"), (1, "push", "success", "success")),
                         (True, "1"))
        self.assertFalse(self.green((2, "schedule", "success", "skipped"), (1, "push", "failure", "success"))[0])
        self.assertFalse(self.green((2, "schedule", "success", "skipped"))[0])

    def test_a_nightly_that_ran_still_counts(self):
        self.assertEqual(self.green((2, "schedule", "success", "success"), (1, "push", "success", "success")),
                         (True, "2"))
        self.assertFalse(self.green((2, "schedule", "failure", "success"), (1, "push", "success", "success"))[0])


if __name__ == "__main__":
    unittest.main()
