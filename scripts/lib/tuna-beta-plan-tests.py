#!/usr/bin/env python3
"""Offline tests for scripts/tuna-beta-plan's pure rules (no git, no gh)."""

import importlib.machinery
import importlib.util
import pathlib
import unittest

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


if __name__ == "__main__":
    unittest.main()
