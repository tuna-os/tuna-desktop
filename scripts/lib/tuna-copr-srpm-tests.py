"""Unit tests for scripts/tuna-copr-srpm: the source RPM COPR rebuilds,
with the release version written into its spec (#1365). A stub stands in
for rpmbuild; the fedora-package CI job runs the real one."""
import importlib.machinery
import importlib.util
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/tuna-copr-srpm"
SPEC = ROOT / "packaging/copr/tuna-desktop.spec"
MAKEFILE = ROOT / ".copr/Makefile"
GIT_ENV = {**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null",
           "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.invalid",
           "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.invalid"}

# Packs what `rpmbuild -bs` would (the spec and its source) as a tar.
RPMBUILD = f"""#!{sys.executable}
import sys, tarfile
from pathlib import Path
topdir = next(Path(a.split(" ", 1)[1]) for a in sys.argv if a.startswith("_topdir "))
assert "-bs" in sys.argv
(topdir / "SRPMS").mkdir(exist_ok=True)
with tarfile.open(topdir / "SRPMS/tuna-desktop-stub.src.rpm", "w") as srpm:
    srpm.add(sys.argv[-1], "spec")
    for source in (topdir / "SOURCES").iterdir():
        srpm.add(source, source.name)
"""


def load():
    loader = importlib.machinery.SourceFileLoader("tuna_copr_srpm", str(SCRIPT))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
    # No scripts/tuna-copr-srpmc beside the script.
    sys.dont_write_bytecode, before = True, sys.dont_write_bytecode
    try:
        loader.exec_module(module)
    finally:
        sys.dont_write_bytecode = before
    return module


m = load()


class StampedSpec(unittest.TestCase):
    def test_the_version_is_stamped(self):
        text = SPEC.read_text()
        stamped = m.stamp_spec(text, "1.2.3-rc.4")
        self.assertIn("\n%global semver 1.2.3-rc.4\n", stamped)
        # A rebuild has no define, so the spec must not look for one.
        self.assertNotIn("%{?tuna_semver}", stamped)
        changed = [new for old, new in zip(text.splitlines(), stamped.splitlines(), strict=True) if old != new]
        self.assertEqual(changed, ["%global semver 1.2.3-rc.4"])

    def test_a_missing_or_duplicated_semver_line_fails(self):
        text = SPEC.read_text()
        line = next(line for line in text.splitlines(True) if line.startswith("%global semver "))
        for broken in (text.replace(line, ""), text.replace(line, line * 2)):
            with self.subTest(count=broken.count(line)), self.assertRaisesRegex(ValueError, "semver"):
                m.stamp_spec(broken, "1.2.3")

    def test_versions(self):
        for good in ("1.0.0", "0.10.2", "1.0.0-beta.999", "1.0.0-rc.1"):
            with self.subTest(good=good):
                self.assertEqual(m.check_version(good), good)
        for bad in ("", "1.0", "v1.0.0", "01.0.0", "1.0.0-beta", "1.0.0-beta.01", "1.0.0-alpha.1", "0.0.0-ci",
                    "1.0.0-beta.4-12-gabc1234", "1.0.0+build", "1.0.0\n", "1.0.0 %(id)"):
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, "version"):
                m.check_version(bad)


class Requirements(unittest.TestCase):
    def test_event_sounds_reach_the_sound_server(self):
        # Fedora 45 split libcanberra's PulseAudio backend into a weak
        # dependency. Only that backend's streams follow the System Sounds
        # level of GNOME Settings (#2441).
        required = [line.split()[1] for line in SPEC.read_text().splitlines() if line.startswith("Requires:")]
        self.assertIn("libcanberra-gtk3", required)
        self.assertIn("libcanberra-backend-pulse", required)

    def test_the_dbus_filter_of_in_tree_extensions_is_required(self):
        # Extensions that declare dbus-talk do not start without it (#1903).
        required = [line.split()[1] for line in SPEC.read_text().splitlines() if line.startswith("Requires:")]
        self.assertIn("xdg-dbus-proxy", required)


class BuildFlags(unittest.TestCase):
    def test_no_debug_info_is_built_while_no_debug_package_ships_it(self):
        # Fat LTO with Fedora's -Cdebuginfo=2 had rustc killed on a 16 GB
        # builder (#3827), for debug info that rpm then strips.
        lines = SPEC.read_text().splitlines()
        self.assertIn("%global debug_package %{nil}", lines)
        self.assertIn("%global rustflags_debuginfo 0", lines)


class SourceRpm(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.out = self.tmp / "out"
        self.repo = self.tmp / "repo"
        for path in (SCRIPT, SPEC, MAKEFILE):
            copy = self.repo / path.relative_to(ROOT)
            copy.parent.mkdir(parents=True)
            shutil.copy(path, copy)
        self.git("init", "-q", ".")
        self.git("add", ".")
        self.git("commit", "-q", "-m", "x")
        # The model downloaders, without the network.
        for name, file in (("tuna-dictation-model", "model.gz"), ("tuna-mic-model", "model.f32")):
            model = self.repo / "scripts" / name
            model.write_text(f'#!/bin/sh\n[ "$1" = --download ] && touch "$2/{file}"\n')
            model.chmod(0o755)
        self.git("add", ".")
        self.git("commit", "-q", "-m", "model stub")
        stub = self.tmp / "bin/rpmbuild"
        stub.parent.mkdir()
        stub.write_text(RPMBUILD)
        stub.chmod(0o755)

    def git(self, *args):
        subprocess.run(["git", "-c", "tag.gpgSign=false", *args], cwd=self.repo, env=GIT_ENV, check=True)

    def run_stubbed(self, *command, **inherited):
        env = {**GIT_ENV, "PATH": f"{self.tmp / 'bin'}:{os.environ['PATH']}", **inherited}
        return subprocess.run(command, cwd=self.repo, capture_output=True, text=True, env=env, check=False)

    def srpm(self, *args, **inherited):
        return self.run_stubbed(str(self.repo / "scripts/tuna-copr-srpm"), str(self.out), *args, **inherited)

    def make(self, *args, **inherited):
        return self.run_stubbed("make", "-f", ".copr/Makefile", "srpm", *args, **inherited)

    def assert_built(self, result, semver):
        self.assertEqual(result.returncode, 0, result.stderr)
        built = list(self.out.iterdir())
        self.assertEqual([path.name for path in built], ["tuna-desktop-stub.src.rpm"])
        with tarfile.open(built[0]) as srpm:
            source = f"tuna-desktop-{semver}.tar.gz"
            self.assertEqual(sorted(srpm.getnames()), ["model.f32", "model.gz", "spec", source])
            self.assertIn(f"\n%global semver {semver}\n", srpm.extractfile("spec").read().decode())
            with tarfile.open(fileobj=srpm.extractfile(source)) as tree:
                self.assertIn(f"tuna-desktop-{semver}/packaging/copr/tuna-desktop.spec", tree.getnames())
        # The checked-in spec is not edited.
        self.assertEqual((self.repo / SPEC.relative_to(ROOT)).read_text(), SPEC.read_text())

    def assert_refused(self, result, message):
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(message, result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        self.assertFalse(self.out.exists())

    def test_a_tagged_head_gives_the_tags_version(self):
        # Betas are tagged by `gh release create`, which makes lightweight tags.
        self.git("tag", "nightly")
        self.git("tag", "v1.2.3-beta.7")
        self.assert_built(self.srpm(), "1.2.3-beta.7")

    def test_an_annotated_tag_works_too(self):
        self.git("tag", "-a", "-m", "x", "v1.2.3")
        self.assert_built(self.srpm(), "1.2.3")

    def test_an_untagged_head_fails_without_a_version(self):
        self.git("tag", "v1.2.3")
        self.git("commit", "-q", "--allow-empty", "-m", "after the release")
        self.assert_refused(self.srpm(), "not exactly on a release tag")
        self.assert_built(self.srpm("--version", "1.0.0-beta.999"), "1.0.0-beta.999")

    def test_an_invalid_version_writes_nothing(self):
        self.assert_refused(self.srpm("--version", "1.0"), "version")
        self.assert_refused(self.srpm("--version", ""), "version")
        self.git("tag", "v0.0.0-ci")
        self.assert_refused(self.srpm(), "version")

    def test_a_failed_rpmbuild_writes_nothing(self):
        (self.tmp / "bin/rpmbuild").write_text("#!/bin/sh\nexit 1\n")
        self.assert_refused(self.srpm("--version", "1.2.3"), "rpmbuild")

    def test_an_inherited_git_dir_does_not_change_the_version(self):
        # Git hooks export GIT_DIR, for one; the tag and source are this checkout's.
        self.git("tag", "v1.2.3")
        other = self.tmp / "other"
        self.git("clone", "-q", str(self.repo), str(other))
        self.git("-C", str(other), "tag", "-d", "v1.2.3")
        self.git("-C", str(other), "tag", "v9.9.9")
        self.assert_built(self.srpm(GIT_DIR=str(other / ".git")), "1.2.3")

    def test_make_ignores_an_inherited_version(self):
        self.git("tag", "v1.2.3")
        self.assert_built(self.make(f"outdir={self.out}", VERSION="9.9.9"), "1.2.3")

    def test_make_takes_a_version_from_its_command_line(self):
        self.git("tag", "v1.2.3")
        self.assert_built(self.make(f"outdir={self.out}", "VERSION=1.0.0-beta.999", VERSION="9.9.9"),
                          "1.0.0-beta.999")

    def test_make_ignores_an_inherited_outdir(self):
        self.git("tag", "v1.2.3")
        self.assert_refused(self.make(outdir=str(self.out)), "usage:")


if __name__ == "__main__":
    unittest.main()
