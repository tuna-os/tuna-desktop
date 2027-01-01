"""Unit tests for scripts/tuna-aur-recipe: the tuna-desktop-git PKGBUILD
derived from packaging/arch/PKGBUILD (#1365)."""
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/tuna-aur-recipe"
RECIPE = ROOT / "packaging/arch/PKGBUILD"
UPSTREAM = "tuna::git+https://github.com/tuna-os/tuna-desktop.git"
GIT_ENV = {**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null",
           "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.invalid",
           "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.invalid"}


def generate(*args):
    return subprocess.run([str(SCRIPT), *map(str, args)], capture_output=True, text=True)


def bash(script, *args, cwd=None):
    return subprocess.run(["bash", "-euo", "pipefail", "-c", script, "test", *map(str, args)],
                          capture_output=True, text=True, cwd=cwd, env=GIT_ENV)


class AurRecipe(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)

    def recipe(self, *args):
        out = self.tmp / "out"
        result = generate(*args, out)
        self.assertEqual(result.returncode, 0, result.stderr)
        return out / "PKGBUILD"

    def evaluate(self, pkgbuild, expression):
        """What bash, and so makepkg, reads from the recipe."""
        result = bash(f'source "$1"; {expression}', pkgbuild)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout.splitlines()

    def array(self, pkgbuild, name):
        return self.evaluate(pkgbuild, f'for item in ${{{name}[@]+"${{{name}[@]}}"}}; do echo "$item"; done')

    def git_source(self, *tags_and_commits):
        """srcdir/tuna with a commit per step; a step's name, if any, is its tag."""
        tree = self.tmp / "src/tuna"
        tree.mkdir(parents=True)
        script = 'git init -q .; for tag in "$@"; do git commit -q --allow-empty -m x; [[ -z "$tag" ]] || git tag "$tag"; done'
        self.assertEqual(bash(script, *tags_and_commits, cwd=tree).returncode, 0)
        return tree

    def in_source(self, pkgbuild, command):
        return bash(f'srcdir="$2"; source "$1"; {command}', pkgbuild, self.tmp / "src")

    def test_ci_installs_every_dependency_of_the_recipe(self):
        # The arch-package job runs makepkg without --syncdeps: a dependency
        # missing from its pacman line fails the job before it builds (#2601).
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        job = workflow.split("\n  arch-package:\n", 1)[1]
        installed = set(next(line for line in job.splitlines() if "pacman -Syu" in line).split())
        # gtk4 depends on these; rust provides cargo.
        implied = {"libx11", "libxfixes", "libxi", "cargo"}
        wanted = set(self.array(RECIPE, "depends")) | set(self.array(RECIPE, "makedepends"))
        self.assertEqual(sorted(wanted - installed - implied), [])

    def test_name_and_relations(self):
        recipe = self.recipe()
        self.assertEqual(self.evaluate(recipe, 'echo "$pkgname"'), ["tuna-desktop-git"])
        for relation in ("provides", "conflicts"):
            former = self.array(RECIPE, relation)
            self.assertTrue(former)
            self.assertEqual(self.array(recipe, relation), ["tuna-desktop", *former])
        self.assertEqual(self.array(recipe, "replaces"), [])
        self.assertNotIn("replaces=", recipe.read_text())

    def test_source_is_the_untagged_repository(self):
        recipe = self.recipe()
        # The repository, then the models both recipes fetch.
        model = self.array(RECIPE, "noextract")
        sources = self.array(recipe, "source")
        self.assertEqual(sources[0], UPSTREAM)
        self.assertEqual([source.split("::")[0] for source in sources[1:]], model)
        sums = self.array(recipe, "sha256sums")
        self.assertEqual(sums[0], "SKIP")
        self.assertEqual(len(sums), len(sources))
        self.assertTrue(all(len(digest) == 64 for digest in sums[1:]))
        self.assertNotIn("TUNA_LOCAL_SRC", recipe.read_text())

    def test_the_recipes_name_the_model_the_script_checks(self):
        script = (ROOT / "scripts/tuna-dictation-model").read_text()
        commit = re.search(r"^commit=([0-9a-f]{40})$", script, re.MULTILINE)[1]
        sums = dict(re.findall(r'^    "(\S+) ([0-9a-f]{64})"$', script, re.MULTILINE))
        self.assertEqual(sorted(sums), ["en-es-it-pt.tzf", "silero_vad.onnx"])
        arch = RECIPE.read_text()
        spec = (ROOT / "packaging/copr/tuna-desktop.spec").read_text()
        self.assertIn(commit, arch)
        self.assertIn(commit, spec)
        for name, digest in sums.items():
            self.assertIn(digest, arch)
            self.assertIn(f"/{name}.gz", spec)

    def test_the_recipes_name_the_noise_model_the_script_checks(self):
        script = (ROOT / "scripts/tuna-mic-model").read_text()
        commit, digest = (re.search(rf"^{key}=([0-9a-f]+)$", script, re.MULTILINE)[1]
                          for key in ("commit", "sum"))
        arch = RECIPE.read_text()
        self.assertIn(digest, arch)
        self.assertIn(commit, arch)
        self.assertIn(commit, (ROOT / "packaging/copr/tuna-desktop.spec").read_text())
        flake = (ROOT / "flake.nix").read_text()
        self.assertIn(commit, flake)
        self.assertIn(digest, flake)
        self.assertIn(commit, (ROOT / "third-party/dpdfnet/README.md").read_text())

    def test_source_url_can_be_overridden(self):
        recipe = self.recipe("--source-url", "file:///srv/tuna#commit=abc123")
        self.assertEqual(self.array(recipe, "source")[0], "tuna::git+file:///srv/tuna#commit=abc123")

    def test_a_source_url_bash_would_expand_is_refused(self):
        for url in ("file:///$(id)", "file:///a'b", "file:///a b", ""):
            with self.subTest(url=url):
                self.assertNotEqual(generate("--source-url", url, self.tmp / "bad").returncode, 0)
                self.assertFalse((self.tmp / "bad/PKGBUILD").exists())

    def test_pkgver_comes_from_git_describe(self):
        recipe = self.recipe()
        for tags, prefix in ((["v1.0.0-beta.4", *[""] * 12], "1.0.0beta.4.r12.g"),
                             (["v1.0.0-beta.4", "", "v1.2.3", "nightly"], "1.2.3.r1.g"),
                             (["v1.2.3"], "1.2.3.r0.g")):
            with self.subTest(prefix=prefix):
                tree = self.git_source(*tags)
                result = self.in_source(recipe, "pkgver")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertRegex(result.stdout, rf"\A{prefix}[0-9a-f]{{7,}}\n?\Z")
                subprocess.run(["rm", "-rf", str(tree)], check=True)

    def test_pkgver_fails_without_a_release_tag(self):
        recipe = self.recipe()
        self.git_source("nightly")
        self.assertNotEqual(self.in_source(recipe, "pkgver").returncode, 0)

    def test_build_stamps_the_version_check_expects(self):
        recipe = self.recipe()
        tree = self.git_source("v1.0.0-beta.4", "")
        described = bash("git describe --long --tags", cwd=tree).stdout.strip()
        # The desktop's workspace, then Runa's.
        built = self.in_source(recipe, 'cargo() { echo "$TUNA_VERSION"; }; install() { :; }; build')
        self.assertEqual((built.returncode, built.stdout.split()), (0, [described] * 2), built.stderr)

        release = self.tmp / "src/target/release"
        release.mkdir(parents=True)
        names = self.evaluate(recipe, "declare -f check | sed -n 's/.*for bin in \\(.*\\);.*/\\1/p' | tr ' ' '\\n'")
        self.assertIn("tuna-compositor", names)
        for reported, ok in ((described[1:], True), ("1.0.0-beta.4", False)):
            for name in filter(None, names):
                (release / name).write_text(f"#!/bin/sh\necho {name} {reported}\n")
                (release / name).chmod(0o755)
            with self.subTest(reported=reported):
                checked = self.in_source(recipe, "unset CARGO_TARGET_DIR; check")
                self.assertEqual(checked.returncode == 0, ok, checked.stderr)

    def test_the_rest_is_the_arch_recipe(self):
        recipe = self.recipe()
        for name in ("arch", "license", "depends", "makedepends", "optdepends", "options", "backup"):
            self.assertEqual(self.array(recipe, name), self.array(RECIPE, name), name)
        self.assertEqual(self.evaluate(recipe, "declare -f package"), self.evaluate(RECIPE, "declare -f package"))
        # License and docs follow the package name.
        package = "\n".join(self.evaluate(recipe, "declare -f package"))
        self.assertIn("/usr/share/licenses/$pkgname/LICENSE", package)
        self.assertIn("/usr/share/doc/$pkgname/", package)
        self.assertNotIn("_semver", recipe.read_text())

    def test_a_missing_anchor_fails(self):
        text = RECIPE.read_text()
        for anchor in ("pkgname=tuna-desktop\n", "replaces=(", "conflicts=(", "provides=(", "_semver=",
                       "pkgver=${_semver/-/}\n", "    source=(\"tuna::", "_srcroot() {\n",
                       '    export TUNA_VERSION="v${_semver}"\n', '!= "$_semver"', "expected $_semver"):
            with self.subTest(anchor=anchor):
                self.assertEqual(text.count(anchor), 1)
                changed = self.tmp / "PKGBUILD.changed"
                changed.write_text(text.replace(anchor, "moved" + anchor.strip().replace("_semver", "_other") + "\n"))
                out = self.tmp / "broken"
                result = generate("--recipe", changed, out)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("tuna-aur-recipe:", result.stderr)
                self.assertFalse((out / "PKGBUILD").exists())

    def test_a_new_static_version_use_fails(self):
        changed = self.tmp / "PKGBUILD.changed"
        changed.write_text(RECIPE.read_text() + '\necho "$_semver"\n')
        result = generate("--recipe", changed, self.tmp / "broken")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("_semver", result.stderr)


if __name__ == "__main__":
    unittest.main()
