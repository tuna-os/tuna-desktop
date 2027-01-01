#!/usr/bin/env python3
"""Offline tests for scripts/tuna-changelog (local git and pictures only, no gh)."""

import argparse
import contextlib
import importlib.machinery
import importlib.util
import io
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import yaml
from PIL import Image

ROOT = Path(__file__).resolve().parents[2]
loader = importlib.machinery.SourceFileLoader("tuna_changelog", str(ROOT / "scripts/tuna-changelog"))
spec = importlib.util.spec_from_loader("tuna_changelog", loader)
changelog = importlib.util.module_from_spec(spec)
loader.exec_module(changelog)


def unit(title, files=("runa/src/dock.rs",), number=7, body=""):
    made = {"sha": "a" * 40, "title": title, "number": number, "files": list(files), "body": body}
    changelog.classify(made)
    return made


def png(color):
    image = Image.new("RGB", (100, 100), color)
    data = io.BytesIO()
    image.save(data, "PNG")
    return data.getvalue()


class Classify(unittest.TestCase):
    def test_kind_area_and_text_come_from_the_title(self):
        for title, kind, area, text in (
                ("feat(dock): show windows", "New", "Desktop shell", "Show windows"),
                ("\N{BUG} fix(lock): wait for GDM", "Fixed", "Lock screen, login and first start", "Wait for GDM"),
                ("perf(overview)!: draw less", "Faster", "Overview and search", "Draw less"),
                ("compositor: end a grab", "Other", "Windows and layouts", "End a grab"),
                ("Add opt-in corner tiling", "Other", "Desktop shell", "Add opt-in corner tiling")):
            with self.subTest(title):
                made = unit(title)
                self.assertEqual((made["kind"], made["area"], made["text"]), (kind, area, text))

    def test_what_nobody_can_notice_is_development(self):
        for title, files in (("fix(vm-lane): retry", ["crates/compositor/src/a.rs"]), ("ci: faster", [".github/x.yml"]),
                             ("test(runa): hold", ["runa/src/a.rs"]), ("fix(dock): say so", ["docs/dock.md"]),
                             ("fix(runa): check more", ["runa/docks", "crates/compositor/tests/a.rs"])):
            with self.subTest(title):
                self.assertIsNone(unit(title, files)["kind"])

    def test_a_feature_that_an_earlier_merge_brought_in_is_listed(self):
        self.assertEqual(unit("feat(dock): keys", [])["kind"], "New")

    def test_a_title_brings_no_markup_and_notifies_nobody(self):
        line = changelog.entry(unit("fix(dock): <img src=x> by @someone [a](b)"), "o/r")
        self.assertNotIn("<img", line)
        self.assertNotIn("@someone", line)
        self.assertNotIn("[a](b)", line)


class Batches(unittest.TestCase):
    def test_what_a_batch_landed_is_listed_in_its_place_once(self):
        batch = {"sha": "b", "title": "x", "number": 9, "files": ["runa/src/a.rs"], "body": ""}
        other = {"sha": "c", "title": "x", "number": 3, "files": ["runa/src/a.rs"], "body": ""}
        known = {9: {"title": "land: two of them", "body": ""}, 3: {"title": "fix(dock): three", "body": ""},
                 4: {"title": "feat(dock): four", "body": ""}}
        # 5 is an issue: GitHub lists no such pull request.
        with mock.patch.object(changelog, "inside", return_value={3, 4, 5}):
            units = changelog.unpack([batch, other], "o/r", known)
        self.assertEqual([u["number"] for u in units], [4, 9, 3])
        for u in units:
            changelog.classify(u)
        self.assertEqual([u["kind"] for u in units], ["New", None, "Fixed"])


class Pictures(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.dir = Path(folder.name)
        self.media = changelog.Media(self.dir / "media", "https://example.invalid/m")

    def screens(self, which, **pictures):
        folder = self.dir / which / "runa"
        folder.mkdir(parents=True)
        for name, data in pictures.items():
            (folder / f"{name}.png").write_bytes(data)
        return changelog.screens(folder.parent)

    def test_only_new_and_visibly_changed_screens_are_shown(self):
        def screen(*boxes):
            image = Image.new("RGB", (1280, 800), "navy")
            for box in boxes:
                image.paste("white", box)
            data = io.BytesIO()
            image.save(data, "PNG")
            return data.getvalue()

        title = (600, 688, 679, 734)
        old = self.screens("old", same=screen(), clock=screen(), noise=screen(), title=screen())
        new = self.screens("new", same=screen(), clock=screen((560, 0, 720, 30)), noise=screen((0, 100, 20, 110)),
                           title=screen(title), fresh=screen())
        self.assertEqual(changelog.compare(old, new), (["fresh"], {"title": title}))
        text = "\n".join(changelog.screen_section(old, new, set(), self.media, "v1"))
        self.assertEqual({f.stem for f in self.media.folder.iterdir()}, {"title-after", "title-before", "fresh"})
        self.assertIn("| v1 | Now |", text)
        # Only the part around the change, which would be too small to see.
        with Image.open(self.media.folder / "title-after.jpg") as image:
            self.assertEqual(image.size, (640, 400))

    def test_the_part_around_a_change_stays_in_the_picture(self):
        for box in ((0, 0, 5, 5), (1270, 790, 1280, 800), (0, 0, 1280, 800), (10, 300, 900, 310)):
            with self.subTest(box):
                left, top, right, bottom = changelog.around(box, (1280, 800))
                self.assertTrue(0 <= left <= box[0] and 0 <= top <= box[1])
                self.assertTrue(box[2] <= right <= 1280 and box[3] <= bottom <= 800)

    def test_a_screen_the_highlights_show_is_not_shown_twice(self):
        new = self.screens("new", dock=png("red"))
        self.assertEqual(changelog.screen_section({}, new, {"dock"}, self.media, "v1"), [])

    def test_pictures_come_only_from_where_github_keeps_them(self):
        body = ("![a](https://gist.githubusercontent.com/x/1.png) ![b](https://example.com/2.png) "
                "![c](http://gist.githubusercontent.com/3.png) ![d](https://github.com/o/r/issues/4) "
                "![before and after](https://gist.githubusercontent.com/x/before-after.png) "
                '<img width="3" src="https://github.com/user-attachments/assets/5" alt="e">')
        self.assertEqual(changelog.pull_pictures({"body": body}), [
            "https://gist.githubusercontent.com/x/before-after.png", "https://gist.githubusercontent.com/x/1.png",
            "https://github.com/user-attachments/assets/5"])

    def test_a_picture_that_is_gone_or_no_picture_leaves_the_page(self):
        body = "![a](https://gist.githubusercontent.com/x/1.png) ![b](https://gist.githubusercontent.com/x/2.png)"
        for answer in (OSError("gone"), [b"<html>"]):
            with self.subTest(answer), contextlib.redirect_stderr(io.StringIO()):
                get = mock.Mock(side_effect=answer if isinstance(answer, OSError) else answer * 2)
                self.assertEqual(changelog.pull_section([unit("fix(dock): x", body=body)], self.media, "o/r", get), [])
        lines = changelog.pull_section([unit("fix(dock): x", body=body)], self.media, "o/r", lambda _: png("#023c88"))
        self.assertEqual("\n".join(lines).count("<img"), 2)

    def test_a_picture_of_someones_own_desktop_stays_off_the_page(self):
        def session(wallpaper, window=(0, 0, 100, 97)):
            image = Image.new("RGB", (100, 100), wallpaper)
            image.paste("white", window)
            data = io.BytesIO()
            image.save(data, "PNG")
            return data.getvalue()

        host = "https://gist.githubusercontent.com/x/"
        pictures = {f"{host}laptop.png": session("#8fb4d9"), f"{host}test.png": session("#023c88"),
                    f"{host}shade.png": session((1, 31, 69)), f"{host}third.png": session("#023c88")}
        body = " ".join(f"![a]({address})" for address in pictures)
        errors = io.StringIO()
        with contextlib.redirect_stderr(errors):
            text = "\n".join(changelog.pull_section([unit("fix(dock): x", body=body)], self.media, "o/r", pictures.get))
        # The next pictures take its place, up to the limit.
        self.assertEqual({f.stem for f in self.media.folder.iterdir()}, {"pr-7-2", "pr-7-3"})
        self.assertEqual(text.count("<img"), 2)
        self.assertIn("laptop.png", errors.getvalue())


class Page(unittest.TestCase):
    """The whole page, from a repository with one release and a few merges."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.dir = Path(folder.name)
        self.repo = self.dir / "repo"
        self.repo.mkdir()
        self.git("init", "-q")
        self.write("docs/parity/P-A-01.md", Limitations.ROW.format("P-A-01", "partial"))
        self.commit("start")
        self.git("tag", "v1.0.0-beta.1")
        (self.dir / "screens/runa").mkdir(parents=True)
        (self.dir / "screens/runa/59-dock.png").write_bytes(png("red"))

    def git(self, *argv):
        return subprocess.run(["git", "-C", self.repo, "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                               "-c", "commit.gpgsign=false", *argv], check=True, capture_output=True, text=True).stdout

    def write(self, name, data):
        path = self.repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data if isinstance(data, bytes) else data.encode())

    def commit(self, subject):
        self.git("add", "-A")
        self.git("commit", "-qm", subject)

    def build(self, pulls):
        (self.dir / "pulls.json").write_text(json.dumps(pulls))
        args = argparse.Namespace(tag="v1.0.0-beta.2", sha=self.git("rev-parse", "HEAD").strip(), prev="v1.0.0-beta.1",
                                  frames=str(self.dir / "screens"), previous_frames=None, out=str(self.dir / "out"),
                                  repo="o/r", pulls=str(self.dir / "pulls.json"), no_pull_pictures=True)
        with contextlib.chdir(self.repo), contextlib.redirect_stdout(io.StringIO()), \
                contextlib.redirect_stderr(io.StringIO()):
            changelog.build(args)
        return (self.dir / "out/notes.md").read_text(), (self.dir / "out/CHANGELOG.md").read_text()

    def test_without_highlights_the_page_has_pictures_changes_and_limitations(self):
        self.write("runa/src/a.rs", "1")
        self.commit("Merge pull request #5 from o/x")
        self.write("tests/b", "1")
        self.commit("test: b (#6)")
        page, full = self.build({5: {"title": "feat(dock): windows", "body": ""}})
        self.assertIn("release-media/v1.0.0-beta.2/59-dock.jpg", page)
        self.assertIn("- Windows (#5)", page)
        self.assertNotIn("(#6)", page)
        self.assertIn("- P-A-01 (partial)", page)
        self.assertIn("- B (#6)", full)

    def test_highlights_show_this_releases_screens_and_link_to_the_repository(self):
        self.write("docs/releases/v1.0.0-beta.2/59-dock.png", png("blue"))
        self.write("docs/releases/v1.0.0-beta.2/fix.png", png("blue"))
        self.write("docs/releases/v1.0.0-beta.2.md", "# T\n\n![D](v1.0.0-beta.2/59-dock.png)\n"
                   "![F](v1.0.0-beta.2/fix.png)\n[v1](../v1.md#bar) [out](https://x.invalid/)\n")
        self.commit("docs: highlights")
        page, _ = self.build({})
        head = self.git("rev-parse", "HEAD").strip()
        self.assertIn(f"[v1](https://github.com/o/r/blob/{head}/docs/v1.md#bar) [out](https://x.invalid/)", page)
        for name, color in (("59-dock", (254, 0, 0)), ("fix", (0, 0, 254))):
            self.assertIn(f"release-media/v1.0.0-beta.2/{name}.jpg)", page)
            with Image.open(self.dir / f"out/media/{name}.jpg") as image:
                self.assertEqual(image.getpixel((50, 50)), color)

    def test_a_list_too_long_for_github_moves_to_the_file(self):
        self.write("runa/src/a.rs", "1")
        self.commit("feat(dock): " + "long " * 300)
        with mock.patch.object(changelog, "BODY_LIMIT", 1900):
            page, full = self.build({})
        self.assertNotIn("Long long", page)
        self.assertIn("Long long", full)

    def test_no_screens_is_an_error_not_a_page_without_pictures(self):
        (self.dir / "screens/runa/59-dock.png").unlink()
        with self.assertRaises(SystemExit):
            self.build({})


class Limitations(unittest.TestCase):
    ROW = "# {0}\n\n**Behavior:** Does {0}\n\n**Status:** {1}\n\n**Owner:** —\n\n**Tests:**\n\n**Evidence:**\n\nx\n"

    def limitations(self, files):
        """The rows limitations() lists at a commit that holds `files`."""
        with tempfile.TemporaryDirectory() as tmp:
            def git(*argv):
                return subprocess.run(["git", "-C", tmp, "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                                       "-c", "commit.gpgsign=false", *argv],
                                      check=True, capture_output=True, text=True).stdout.strip()
            git("init", "-q")
            for name, text in files.items():
                (Path(tmp) / name).parent.mkdir(parents=True, exist_ok=True)
                (Path(tmp) / name).write_text(text)
            git("add", "-A")
            git("commit", "-qm", "ledger")
            for name in files:  # the commit is read, not the checkout
                (Path(tmp) / name).unlink()
            with contextlib.chdir(tmp):
                return changelog.limitations(git("rev-parse", "HEAD"))

    def test_rows_that_are_not_pass_come_from_the_row_files(self):
        self.assertEqual(self.limitations({
            "docs/parity-ledger.md": "# Parity ledger\n",
            "docs/parity/P-A-01.md": self.ROW.format("P-A-01", "pass"),
            "docs/parity/P-A-02.md": self.ROW.format("P-A-02", "pass (nested)"),
            "docs/parity/P-EX-B.md": self.ROW.format("P-EX-B", "partial"),
        }), ["- P-A-02 (pass (nested)): Does P-A-02", "- P-EX-B (partial): Does P-EX-B"])

    def test_a_commit_from_before_the_row_files_still_lists_its_table(self):
        self.assertEqual(self.limitations({"docs/parity-ledger.md": (
            "| ID | GNOME 51 behavior | Tuna Desktop status | Tests | Evidence / notes | Deviation and owner |\n"
            "|---|---|---|---|---|---|\n| P-A-01 | One | partial | | x | — |\n| P-A-02 | Two | pass | cargo:t | x | — |\n")}),
            ["- P-A-01 (partial): One"])

    def test_no_rows_is_an_error_not_a_release_without_limitations(self):
        with self.assertRaises(SystemExit):
            self.limitations({"docs/parity-ledger.md": "# Parity ledger\n"})


class MergedBack(unittest.TestCase):
    def test_a_release_branch_merged_back_is_not_listed_again(self):
        with tempfile.TemporaryDirectory() as tmp:
            git = lambda *a: subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.org", "-C", tmp, *a],
                                            check=True, capture_output=True, text=True)
            commit = lambda text: git("commit", "-q", "--allow-empty", "-m", text)
            git("init", "-q", "-b", "main")
            commit("start")
            git("switch", "-q", "-c", "release")
            commit("fix: in the release (#1)")
            git("tag", "v1")
            git("switch", "-q", "main")
            commit("feat: on main (#2)")
            git("merge", "-q", "--no-ff", "-m", "Merge pull request #3 from o/release", "release")
            git("switch", "-q", "-c", "topic")
            commit("topic")
            git("switch", "-q", "main")
            git("merge", "-q", "--no-ff", "-m", "Merge pull request #4 from o/topic", "topic")
            here = os.getcwd()
            try:
                os.chdir(tmp)
                self.assertEqual([u["number"] for u in changelog.merged("v1", "main")], [2, 4])
            finally:
                os.chdir(here)


class Workflow(unittest.TestCase):
    """beta-release.yml publishes only with a page, and only what the page's job made."""

    def setUp(self):
        load = lambda name: yaml.safe_load((ROOT / ".github/workflows" / name).read_text())["jobs"]
        self.jobs, self.runa = load("beta-release.yml"), load("runa.yml")

    def test_a_release_waits_for_its_page(self):
        self.assertIn("page", self.jobs["publish"]["needs"])
        self.assertIn("needs.page.result == 'success'", self.jobs["publish"]["if"])
        self.assertIn("needs.build.result == 'success'", self.jobs["publish"]["if"])

    def test_the_tag_goes_on_the_branch_that_was_planned(self):
        self.assertEqual(self.jobs["publish"]["env"]["BRANCH"], "${{ needs.plan.outputs.branch }}")
        create = self.jobs["publish"]["steps"][-1]["run"]
        self.assertLess(create.index("compare/$SHA...$BRANCH"), create.index("gh release create"))

    def test_the_job_that_reads_pull_requests_cannot_write(self):
        self.assertEqual(set(self.jobs["page"]["permissions"].values()), {"read"})

    def test_the_screens_are_the_releases_own(self):
        self.assertEqual(self.jobs["screens"]["uses"], "$/.github/workflows/runa.yml")
        self.assertEqual(self.jobs["screens"]["with"]["ref"], "${{ needs.plan.outputs.sha }}")
        # On beta-release.yml's schedule, github.event_name in runa.yml is "schedule".
        self.assertIn("inputs.screens_only", self.runa["runa"]["if"])
        uploaded = {step["with"]["name"] for step in self.runa["runa"]["steps"] if "upload-artifact" in step.get("uses", "")}
        self.assertIn("runa-parity", uploaded)


if __name__ == "__main__":
    unittest.main()
