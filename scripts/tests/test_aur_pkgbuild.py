#!/usr/bin/env python3
"""Tests for scripts/tuna-aur-pkgbuild."""
import importlib.machinery
import importlib.util
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/tuna-aur-pkgbuild"
_loader = importlib.machinery.SourceFileLoader("tuna_aur_pkgbuild", str(SCRIPT))
_spec = importlib.util.spec_from_loader(_loader.name, _loader)
m = importlib.util.module_from_spec(_spec)
_loader.exec_module(m)


class AurPkgbuildTests(unittest.TestCase):
    def test_renders_valid_git_pkgbuild_from_arch_pkgbuild(self):
        base = (ROOT / "packaging/arch/PKGBUILD").read_text(encoding="utf-8")
        rendered = m.render_aur_pkgbuild(base, tag="v1.0.0-beta.9")
        self.assertIn("pkgname=tuna-desktop-git\n", rendered)
        self.assertIn("conflicts=('tuna-desktop' 'roost')", rendered)  # tuna-rename: keep
        self.assertIn("provides=('tuna-desktop' 'roost')", rendered)  # tuna-rename: keep
        self.assertIn("_semver=1.0.0-beta.9\n", rendered)
        self.assertIn('source=("tuna::git+${url}.git")', rendered)
        self.assertIn("pkgver() {", rendered)
        self.assertNotIn("#tag=v${_semver}", rendered)

        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "aur"
            subprocess.run(
                [str(SCRIPT), "--out", str(out), "--tag", "v1.0.0-beta.9"],
                check=True,
                capture_output=True,
                text=True,
            )
            pkgbuild = out / "PKGBUILD"
            self.assertTrue(pkgbuild.is_file())
            subprocess.run(["bash", "-n", str(pkgbuild)], check=True)

    def test_pkgver_normalizes_prerelease_before_release(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo"
            repo.mkdir()
            subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
            subprocess.run(["git", "config", "user.email", "t@example.invalid"], cwd=repo, check=True)
            subprocess.run(["git", "config", "user.name", "Test"], cwd=repo, check=True)
            (repo / "README").write_text("hi\n", encoding="utf-8")
            subprocess.run(["git", "add", "README"], cwd=repo, check=True)
            subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, check=True)
            subprocess.run(["git", "tag", "v1.0.0-beta.3"], cwd=repo, check=True)
            (repo / "README").write_text("hi2\n", encoding="utf-8")
            subprocess.run(["git", "commit", "-am", "next", "-q"], cwd=repo, check=True)

            out = Path(tmp) / "aur"
            subprocess.run([str(SCRIPT), "--out", str(out)], check=True, capture_output=True)
            res = subprocess.run(
                [
                    "bash",
                    "-euc",
                    'export TUNA_LOCAL_SRC="$1"; srcdir="$2"; source "$3"; pkgver',
                    "pkgver-test",
                    str(repo),
                    str(tmp),
                    str(out / "PKGBUILD"),
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            self.assertRegex(res.stdout.strip(), r"^1\.0\.0beta\.3\.r1\.g[0-9a-f]+$")


if __name__ == "__main__":
    unittest.main()
