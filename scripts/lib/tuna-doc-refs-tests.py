#!/usr/bin/env python3
"""Self-test for scripts/tuna-doc-refs (#1219): one fixture that must fail,
one that must pass, the allowlist, the changed-file scope and the CI wiring."""
import importlib.machinery
import importlib.util
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/tuna-doc-refs"
_loader = importlib.machinery.SourceFileLoader("tuna_doc_refs", str(SCRIPT))
_spec = importlib.util.spec_from_loader(_loader.name, _loader)
D = importlib.util.module_from_spec(_spec)
_loader.exec_module(D)

TOP = {"docs", "scripts", "crates", "README.md"}


def git(root, *argv):
    return subprocess.run(["git", "-C", str(root), *argv], check=True, capture_output=True, text=True)


class Fixture(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        for path in ("docs/real.md", "docs/sub/other.md", "docs/with space.md",
                     "scripts/real.sh", "crates/c/src/lib.rs", "README.md"):
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text("x\n")

    def problems(self, text, allowlist=None):
        page = self.root / "docs/page.md"
        page.write_text(text)
        return D.find_problems(page, self.root, allowlist, TOP)

    def test_broken_links_and_paths_fail_naming_file_line_and_reference(self):
        self.assertEqual(self.problems(
            "intro\n"
            "[gone](missing.md) and [anchored](sub/gone.md#part)\n"
            "![image](img/none.png) and `scripts/missing.sh`\n"
            "[label]: ../nowhere.md\n"
            "`crates/c/src/gone.rs:12-40` `docs/real.md/extra`\n"), [
            "docs/page.md:2: link 'missing.md' does not resolve",
            "docs/page.md:2: link 'sub/gone.md#part' does not resolve",
            "docs/page.md:3: link 'img/none.png' does not resolve",
            "docs/page.md:3: path 'scripts/missing.sh' does not resolve",
            "docs/page.md:4: link '../nowhere.md' does not resolve",
            "docs/page.md:5: path 'crates/c/src/gone.rs:12-40' does not resolve",
            "docs/page.md:5: path 'docs/real.md/extra' does not resolve",
        ])

    def test_resolvable_and_non_path_references_pass(self):
        self.assertEqual(self.problems(
            "[a](real.md#x) [b](#top) [c](https://x.invalid/y) [d](mailto:a@b.c)\n"
            "[e](sub/other.md) [f](../README.md) [g](/scripts/real.sh) [h](<with space.md>)\n"
            "[i](with%20space.md \"title\") ![j](real.md) [k [nested]](real.md)\n"
            "[label]: sub/other.md\n"
            "[^1]: a footnote, not a link\n"
            "`scripts/real.sh` `scripts/real.sh:3` `crates/c/src/lib.rs:10-20`\n"
            "`crates/c/src/lib.rs::item` `docs/real.md#anchor` `docs/sub/`\n"
            "`README.md` `unknowndir/file` `target/debug/tuna-compositor` `src/lib.rs`\n"
            "`docs/*.md` `docs/marlin/<date>/` `$XDG_RUNTIME_DIR/x` `docs/{a,b}.md`\n"
            "`scripts/missing.sh --flag` `/usr/bin/x` `../x/y` `docs/.../x.md`\n"
            "`[gone](missing.md)` inside a code span is not a link\n"
            "```sh\n[ignored](nope.md) `scripts/nope.sh`\n```\n"
            "~~~\n[ignored](nope.md)\n~~~\n"), [])

    def test_allowlisted_references_pass(self):
        self.assertEqual(self.problems("[gone](missing.md) `scripts/built.sh`\n",
                                       {"missing.md": "example", "scripts/built.sh": "build time"}), [])

    def test_allowlist_entries_need_a_reason(self):
        allowlist = self.root / "allow.txt"
        allowlist.write_text("# comment\n\nok/path | made at run time\n")
        self.assertEqual(D.load_allowlist(allowlist), {"ok/path": "made at run time"})
        for bad in ("some/path\n", "some/path | \n", " | reason only\n"):
            allowlist.write_text(bad)
            with self.subTest(entry=bad), self.assertRaises(ValueError):
                D.load_allowlist(allowlist)

    def test_the_repository_allowlist_loads_and_every_entry_has_a_reason(self):
        entries = D.load_allowlist()
        self.assertTrue(entries)
        self.assertTrue(all(reason for reason in entries.values()))

    def test_evidence_and_history_trees_are_not_living_docs(self):
        for path in (".spektacular/x.md", "docs/releases/v1.md", "docs/research/a.md",
                     "third-party/smithay/README.md", "docs/marlin/2026-10-30-corral-journey/notes.md",
                     "docs/perf/2026-10-04-x/report.md"):
            self.assertFalse(D.living(path), path)
        for path in ("docs/v1.md", "README.md", "docs/marlin/README.md", "docs/perf/README.md"):
            self.assertTrue(D.living(path), path)


class ChangedFiles(unittest.TestCase):
    """The command checks only the Markdown a change touches."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        (self.root / "scripts").mkdir()
        shutil.copy2(SCRIPT, self.root / "scripts/tuna-doc-refs")
        (self.root / "docs").mkdir()
        (self.root / "docs/old.md").write_text("[debt](gone.md)\n")
        (self.root / "docs/edited.md").write_text("fine\n")
        (self.root / "docs/doomed.md").write_text("[debt](gone.md)\n")
        git(self.root, "init", "-q", "-b", "main")
        git(self.root, "add", "-A")
        git(self.root, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base")
        self.base = git(self.root, "rev-parse", "HEAD").stdout.strip()

    def commit(self):
        git(self.root, "add", "-A")
        git(self.root, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "change")

    def run_script(self, *argv):
        return subprocess.run([str(self.root / "scripts/tuna-doc-refs"), *argv], cwd=self.root,
                              capture_output=True, text=True, timeout=60,
                              env={**os.environ, "GIT_CONFIG_NOSYSTEM": "1"})

    def test_unchanged_debt_does_not_fail_a_change_and_a_deleted_file_is_skipped(self):
        (self.root / "docs/edited.md").write_text("still fine, see [old](old.md)\n")
        (self.root / "docs/doomed.md").unlink()
        self.commit()
        result = self.run_script("--base", self.base)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("1 Markdown file(s) checked, 0 unresolved", result.stderr)

    def test_uncommitted_and_added_files_count_locally(self):
        (self.root / "docs/edited.md").write_text("[moved](moved.md)\n")
        (self.root / "docs/new.md").write_text("`scripts/gone`\n")
        git(self.root, "add", "docs/new.md")
        result = self.run_script("--base", self.base)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout.splitlines(), [
            "docs/edited.md:1: link 'moved.md' does not resolve",
            "docs/new.md:1: path 'scripts/gone' does not resolve",
        ])

    def test_a_broken_reference_in_a_changed_file_fails(self):
        (self.root / "docs/edited.md").write_text("fine\n\n[moved](moved.md) `scripts/gone`\n")
        self.commit()
        result = self.run_script("--base", self.base)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout.splitlines(), [
            "docs/edited.md:3: link 'moved.md' does not resolve",
            "docs/edited.md:3: path 'scripts/gone' does not resolve",
        ])

    def test_named_files_are_checked_whether_changed_or_not(self):
        result = self.run_script("docs/old.md")
        self.assertEqual((result.returncode, result.stdout),
                         (1, "docs/old.md:1: link 'gone.md' does not resolve\n"))

    def test_a_missing_base_falls_back_to_origin_main(self):
        # An ejected merge group's ref and commit are gone from the remote (#2143).
        git(self.root, "update-ref", "refs/remotes/origin/main", self.base)
        for missing in ("1" * 40, "origin/gh-readonly-queue/main/pr-2128-gone"):
            with self.subTest(base=missing):
                (self.root / "docs/edited.md").write_text("still fine\n")
                result = self.run_script("--base", missing)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn(f"base {missing} is missing; using origin/main", result.stderr)
                self.assertIn("1 Markdown file(s) checked, 0 unresolved", result.stderr)
                # The fallback still checks the change.
                (self.root / "docs/edited.md").write_text("[moved](moved.md)\n")
                result = self.run_script("--base", missing)
                self.assertEqual((result.returncode, result.stdout),
                                 (1, "docs/edited.md:1: link 'moved.md' does not resolve\n"))

    def test_no_base_and_no_origin_main_is_an_error_not_a_pass(self):
        result = self.run_script("--base", "no-such-revision")
        self.assertEqual(result.returncode, 2)
        self.assertIn("no-such-revision", result.stderr)
        self.assertIn("origin/main", result.stderr)

    def test_untracked_top_level_entries_are_not_repository_paths(self):
        (self.root / "target").mkdir()
        self.assertNotIn("target", D.top_level(self.root))
        self.assertIn("docs", D.top_level(self.root))


class TestingGuide(unittest.TestCase):
    """docs/testing.md indexes the topic files its sections moved to (#1303)."""
    INDEX = ROOT / "docs/testing.md"
    TOPICS = [ROOT / "docs/testing" / name for name in
              ("ci-lanes.md", "nested-proofs.md", "vm-proofs.md", "parity-and-performance.md")]

    @staticmethod
    def anchors(page):
        """GitHub's anchors for a page's headings, plus its explicit `<a id>`s."""
        lines = [line for _, line in D.prose_lines(page.read_text(encoding="utf-8"))]
        titles = [line.lstrip("#").strip().lower() for line in lines if re.match(r"#{2,6} ", line)]
        slugs = [re.sub(r"[^\w\- ]", "", title).replace(" ", "-") for title in titles]
        return slugs + re.findall(r'<a id="([^"]+)"></a>', "\n".join(lines))

    def test_the_index_anchors_and_links_every_topic_section(self):
        index = self.INDEX.read_text(encoding="utf-8")
        listed = re.findall(r'<a id="([^"]+)"></a>\[[^\]]+\]\(([^)]+)\)', index)
        expected = [(anchor, f"testing/{topic.name}#{anchor}")
                    for topic in self.TOPICS for anchor in self.anchors(topic)]
        self.assertCountEqual(listed, expected)
        self.assertEqual(len(set(self.anchors(self.INDEX))), len(self.anchors(self.INDEX)))

    def test_links_into_the_guide_name_an_existing_anchor(self):
        guide = {page: self.anchors(page) for page in [self.INDEX, *self.TOPICS]}
        pages = [ROOT / "README.md", ROOT / "AGENTS.md", ROOT / "CONTRIBUTING.md",
                 *(ROOT / "docs").rglob("*.md"), *(ROOT / "crates").glob("*/README.md")]
        broken = []
        for page in pages:
            if not D.living(page.relative_to(ROOT).as_posix()):
                continue
            for number, line in D.prose_lines(page.read_text(encoding="utf-8")):
                for target in D.link_targets(line):
                    path, _, anchor = target.partition("#")
                    if not anchor or D.SCHEME.match(target):
                        continue
                    linked = (page.parent / path).resolve() if path else page
                    if linked in guide and anchor not in guide[linked]:
                        broken.append(f"{page.relative_to(ROOT)}:{number}: {target}")
        self.assertEqual(broken, [])


class Wiring(unittest.TestCase):
    def test_check_job_runs_the_self_test_and_the_resolver_on_the_change(self):
        steps = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())["jobs"]["check-scripts"]["steps"]
        runs = [step.get("run", "").strip() for step in steps]
        self.assertIn("python3 scripts/lib/tuna-doc-refs-tests.py", runs)
        resolver = [step for step in steps if step.get("run", "").startswith("scripts/tuna-doc-refs")]
        self.assertEqual(len(resolver), 1)
        self.assertEqual(resolver[0]["run"].strip(), 'scripts/tuna-doc-refs --base "$DOC_REFS_BASE"')
        self.assertEqual(resolver[0]["env"]["DOC_REFS_BASE"],
                         "${{ github.event.pull_request.base.sha || github.event.merge_group.base_sha "
                         "|| github.event.before }}")

    def test_just_recipe_runs_the_resolver(self):
        self.assertIn("scripts/tuna-doc-refs --base", (ROOT / "justfile").read_text())


if __name__ == "__main__":
    unittest.main()
