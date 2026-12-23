#!/usr/bin/env python3
"""Policy and actual ZIP/tar byte tests; no compiler or image execution."""
import importlib.util
import io
import json
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import textwrap
import threading
import unittest
import zipfile
from http.server import BaseHTTPRequestHandler, HTTPServer
from urllib.parse import parse_qs, urlsplit

spec = importlib.util.spec_from_file_location("payload", Path(__file__).with_name("tuna-perf-payload.py"))
payload = importlib.util.module_from_spec(spec)
spec.loader.exec_module(payload)


class PayloadTests(unittest.TestCase):
    REPO = "tuna-os/tuna-desktop"

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        # An existing genuine system ELF gives real loader/program-header bytes;
        # these controlled package fixtures do not claim to be Tuna Desktop builds.
        self.binary = Path(shutil.which("true")).read_bytes()
        self.run = {"id": 12, "head_branch": "main", "event": "push", "status": "completed",
                    "conclusion": "success", "path": ".github/workflows/ci.yml", "head_sha": "a" * 40,
                    "repository": {"id": 3, "full_name": self.REPO},
                    "head_repository": {"id": 3, "full_name": self.REPO}}
        self.artifact = {"id": 14, "name": "tuna-arch", "expired": False, "size_in_bytes": 1,
                         "digest": None, "workflow_run": {"id": 12, "head_sha": "a" * 40,
                         "head_branch": "main", "repository_id": 3}}

    def tearDown(self):
        self.temporary.cleanup()

    def archive(self, missing=None, duplicate=None, link=None, nonelf=None, noexec=None,
                late_alias=None, leading_dot=False, directories=False, session_name=b"Tuna Desktop"):
        output = io.BytesIO()
        with tarfile.open(fileobj=output, mode="w") as archive:
            if directories:
                for name in ("./", "./usr/", "./usr/bin/"):
                    info = tarfile.TarInfo(name)
                    info.type = tarfile.DIRTYPE
                    archive.addfile(info)
            for name in (".PKGINFO",) + payload.REQUIRED:
                if name == missing:
                    continue
                data = (b"pkgname = tuna-desktop\npkgver = 0.1.0-1\narch = x86_64\nsize = 100000\n"
                        if name == ".PKGINFO" else self.binary if name in payload.BINS else
                        b"[Desktop Entry]\nName=" + session_name + b"\n" if name.endswith("tuna.desktop") else b"receipt\n")
                if name == nonelf:
                    data = b"not ELF"
                info = tarfile.TarInfo("./" + name if leading_dot else name)
                info.size = len(data)
                info.mode = 0o644 if name == noexec or name not in payload.BINS else 0o755
                if name == link:
                    info.type, info.linkname, info.size = tarfile.SYMTYPE, "other", 0
                archive.addfile(info, io.BytesIO(data) if info.isfile() else None)
                if name == duplicate:
                    archive.addfile(info, io.BytesIO(data))
            if late_alias:
                info = tarfile.TarInfo(late_alias)
                data = b"would overwrite the already validated executable"
                info.mode, info.size = 0o755, len(data)
                archive.addfile(info, io.BytesIO(data))
        return output.getvalue()

    def inspect(self, **kwargs):
        return payload.inspect_tar(io.BytesIO(self.archive(**kwargs)))

    def candidate(self, run_id=12, created="2026-10-07T06:13:11Z", **updates):
        return {**self.run, "id": run_id, "created_at": created, "status": "completed",
                "path": ".github/workflows/ci.yml", "repository": {"full_name": "tuna-os/tuna-desktop"},
                "head_repository": {"full_name": "tuna-os/tuna-desktop"}, **updates}

    def candidates(self, *runs):
        return {"total_count": len(runs), "workflow_runs": list(runs)}

    def test_newest_main_selection_is_independent_of_response_order(self):
        import itertools
        runs = [self.candidate(371, "2026-10-03T14:01:27Z"),
                self.candidate(375, "2026-10-07T06:13:11Z"),
                self.candidate(376, "2026-10-06T22:26:47Z")]
        for order in itertools.permutations(runs):
            selected = payload.latest_run([self.candidates(*order)], "tuna-os/tuna-desktop")
            self.assertEqual(selected["run_id"], 375)
            self.assertEqual(selected["candidate_count"], 3)
            self.assertEqual([v["run_id"] for v in selected["candidates"]], [v["id"] for v in order])

    def test_same_creation_time_tie_selects_highest_original_id(self):
        selected = payload.latest_run([self.candidates(self.candidate(12), self.candidate(13))],
                                      "tuna-os/tuna-desktop")
        self.assertEqual(selected["run_id"], 13)

    def test_wrong_candidate_identity_or_trust_refuses_entire_page(self):
        invalid = [{"head_branch": "pull"}, {"event": "pull_request"},
                   {"event": "pull_request_target"}, {"event": None}, {"status": "in_progress"},
                   {"path": ".github/workflows/other.yml"}, {"repository": None},
                   {"repository": {"full_name": "other/repo"}},
                   {"head_repository": {"full_name": "fork/repo"}},
                   {"id": True}, {"id": 0}, {"head_sha": "bad"},
                   {"created_at": "2026-02-30T06:13:11Z"},
                   {"created_at": "2026-10-07T06:13:11+00:00"}]
        for update in invalid:
            with self.subTest(update=update), self.assertRaises(payload.Refusal):
                payload.latest_run([self.candidates(self.candidate(11), self.candidate(**update))],
                                   "tuna-os/tuna-desktop")

    def test_candidate_page_bounds_duplicates_and_repository_refused(self):
        for response in (None, [], {}, self.candidates(),
                         {"total_count": 1, "workflow_runs": []},
                         {"total_count": True, "workflow_runs": [self.candidate()]},
                         {"total_count": 0, "workflow_runs": [self.candidate()]},
                         self.candidates(self.candidate(), self.candidate()),
                         self.candidates(*(self.candidate(i+1) for i in range(payload.MAX_RUN_CANDIDATES+1)))):
            with self.subTest(response=response), self.assertRaises(payload.Refusal):
                payload.latest_run([response], "tuna-os/tuna-desktop")
        for repository in (None, "", "repo", "owner/repo/extra"):
            with self.subTest(repository=repository), self.assertRaises(payload.Refusal):
                payload.latest_run([self.candidates(self.candidate())], repository)

    def test_newest_of_every_event_page_is_selected_whatever_its_conclusion(self):
        push = self.candidates(self.candidate(11, "2026-10-03T14:01:27Z"))
        for event in ("schedule", "workflow_dispatch"):
            for conclusion in ("success", "failure", "cancelled"):
                newer = self.candidate(12, event=event, conclusion=conclusion)
                with self.subTest(event=event, conclusion=conclusion):
                    selected = payload.latest_run([push, self.candidates(newer), self.candidates()], self.REPO)
                    self.assertEqual((selected["run_id"], selected["event"], selected["run_conclusion"]),
                                     (12, event, conclusion))
                    self.assertEqual(selected["candidate_count"], 2)

    def test_every_page_is_validated_and_the_union_must_hold_distinct_runs(self):
        good = self.candidates(self.candidate(11))
        for name, pages in (("no page", []), ("empty union", [self.candidates()] * 3),
                            ("duplicate across pages", [good, good]), ("malformed page", [good, {}]),
                            ("untrusted page", [good, self.candidates(self.candidate(12, head_branch="x"))])):
            with self.subTest(name), self.assertRaises(payload.Refusal):
                payload.latest_run(pages, self.REPO)

    def test_latest_run_cli_retains_original_candidates_and_failure_receipt(self):
        import sys
        original = self.root / "runs.json"
        output = self.root / "selection.json"
        command = [sys.executable, str(Path(payload.__file__)), "latest-run", "--runs", str(original),
                   "--repository", "tuna-os/tuna-desktop", "--out", str(output)]
        original.write_text(json.dumps(self.candidates(self.candidate(11, "2026-10-03T14:01:27Z"),
                                                      self.candidate(12))))
        result = subprocess.run(command, text=True, capture_output=True, timeout=60)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "12\n")
        receipt = json.loads(output.read_text())
        self.assertTrue(receipt["qualified"])
        self.assertEqual(receipt["candidate_count"], 2)
        original.write_text(json.dumps(self.candidates(self.candidate(head_repository=None))))
        result = subprocess.run(command, text=True, capture_output=True, timeout=60)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")
        self.assertEqual(result.stderr.strip(), "payload provenance refused")
        self.assertFalse(json.loads(output.read_text())["qualified"])

    def test_skipping_the_newest_run_selects_and_records_the_next_newest(self):
        page = self.candidates(self.candidate(11, "2026-10-03T14:01:27Z"),
                               self.candidate(13, "2026-10-07T06:13:11Z"),
                               self.candidate(12, "2026-10-06T22:26:47Z"))
        self.assertEqual(payload.latest_run([page], "tuna-os/tuna-desktop")["skipped_without_package"], [])
        selected = payload.latest_run([page], "tuna-os/tuna-desktop", [13])
        self.assertEqual(selected["run_id"], 12)
        self.assertEqual(selected["skipped_without_package"], [13])
        self.assertEqual(selected["candidate_count"], 3)
        self.assertEqual(payload.latest_run([page], "tuna-os/tuna-desktop", [13, 12])["run_id"], 11)

    def test_skipping_every_run_or_an_unknown_run_refused(self):
        page = self.candidates(self.candidate(11), self.candidate(12))
        for skipped, message in (([11, 12], "no workflow run candidate"), ([99], "not on a candidate page"),
                                 ([12, 99], "not on a candidate page")):
            with self.subTest(skipped=skipped), self.assertRaisesRegex(payload.Refusal, message):
                payload.latest_run([page], "tuna-os/tuna-desktop", skipped)

    def test_runs_with_a_failed_package_job_are_skipped_and_recorded_apart(self):
        page = self.candidates(self.candidate(11), self.candidate(12), self.candidate(13))
        selected = payload.latest_run([page], self.REPO, [13], [12])
        self.assertEqual(selected["run_id"], 11)
        self.assertEqual(selected["skipped_without_package"], [13])
        self.assertEqual(selected["skipped_failed_package_job"], [12])
        with self.assertRaisesRegex(payload.Refusal, "not on a candidate page"):
            payload.latest_run([page], self.REPO, [], [99])

    def test_untrusted_candidate_refuses_the_page_even_when_skipped(self):
        page = self.candidates(self.candidate(11), self.candidate(12, event="pull_request"))
        with self.assertRaisesRegex(payload.Refusal, "MAIN ci run"):
            payload.latest_run([page], "tuna-os/tuna-desktop", [12])

    def test_latest_run_cli_accepts_repeated_skips_and_a_full_page_over_one_mebibyte(self):
        import sys
        original = self.root / "runs.json"
        output = self.root / "selection.json"
        runs = [self.candidate(i + 1, padding="x" * 20000) for i in range(60)]
        original.write_text(json.dumps(self.candidates(*runs)))
        self.assertGreater(original.stat().st_size, 1024 * 1024)
        command = [sys.executable, str(Path(payload.__file__)), "latest-run", "--runs", str(original),
                   "--repository", "tuna-os/tuna-desktop", "--out", str(output),
                   "--skip-run", "60", "--skip-run", "59"]
        result = subprocess.run(command, text=True, capture_output=True, timeout=60)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "58\n")
        self.assertEqual(json.loads(output.read_text())["skipped_without_package"], [60, 59])

    def test_original_run_and_artifact_metadata(self):
        self.assertEqual(payload.metadata(self.run, self.artifact, 12, self.REPO)["head_sha"], "a" * 40)

    def test_wrong_run_head_branch_and_repository_refused(self):
        for field, value in (("id", 13), ("head_sha", "b" * 40),
                             ("head_branch", "pull"), ("repository_id", 4)):
            artifact = json.loads(json.dumps(self.artifact))
            artifact["workflow_run"][field] = value
            with self.subTest(field=field), self.assertRaises(payload.Refusal):
                payload.metadata(self.run, artifact, 12, self.REPO)
        for field, value in (("head_branch", "other"), ("event", "pull_request"),
                             ("status", "in_progress"), ("path", ".github/workflows/other.yml"),
                             ("repository", {"id": 3, "full_name": "other/repo"}),
                             ("head_repository", {"id": 4, "full_name": "fork/repo"}),
                             ("head_repository", None), ("head_sha", "invalid")):
            run = dict(self.run, **{field: value})
            with self.subTest(field=field), self.assertRaises(payload.Refusal):
                payload.metadata(run, self.artifact, 12, self.REPO)

        for repository in (None, "", "tuna-os", "other/repo"):
            with self.subTest(repository=repository), self.assertRaises(payload.Refusal):
                payload.metadata(self.run, self.artifact, 12, repository)

    def test_red_main_run_metadata_is_accepted_and_recorded(self):
        for event in ("push", "schedule", "workflow_dispatch"):
            with self.subTest(event=event):
                run = dict(self.run, event=event, conclusion="failure")
                receipt = payload.metadata(run, self.artifact, 12, self.REPO)
                self.assertEqual((receipt["event"], receipt["run_conclusion"]), (event, "failure"))
                self.assertNotIn("acquisition_mode", receipt)

    def test_dispatched_candidate_still_requires_a_successful_run(self):
        run = dict(self.run, event="workflow_dispatch", head_branch="topic")
        artifact = dict(self.artifact, digest="sha256:" + "b" * 64,
                        workflow_run=dict(self.artifact["workflow_run"], head_branch="topic"))
        receipt = payload.metadata(run, artifact, 12, self.REPO, "a" * 40)
        self.assertEqual(receipt["acquisition_mode"], "explicit-dispatched-candidate")
        for update in ({"conclusion": "failure"}, {"event": "push"}, {"event": "schedule"}):
            with self.subTest(update=update), self.assertRaisesRegex(payload.Refusal, "successful exact-source"):
                payload.metadata(dict(run, **update), artifact, 12, self.REPO, "a" * 40)

    def jobs(self, *conclusions, **updates):
        jobs = [{"id": 1, "name": "check", "status": "completed", "conclusion": "failure"}]
        jobs += [{"id": i, "name": "arch-package", "status": "completed", "conclusion": value}
                 for i, value in enumerate(conclusions, 2)]
        return {"total_count": len(jobs), "jobs": jobs, **updates}

    def test_one_successful_arch_package_job_in_a_complete_listing_is_required(self):
        payload.require_arch_package([self.jobs("success")])
        whole = self.jobs("success")
        split = [dict(whole, jobs=whole["jobs"][:1]), dict(whole, jobs=whole["jobs"][1:])]
        payload.require_arch_package(split)
        for conclusion in ("failure", "skipped", "cancelled"):
            self.assertEqual(payload.arch_package_conclusion([self.jobs(conclusion)]), conclusion)
            with self.subTest(conclusion), self.assertRaisesRegex(payload.Refusal, "did not succeed"):
                payload.require_arch_package([self.jobs(conclusion)])
        running = self.jobs("success")
        running["jobs"][1]["status"] = "in_progress"
        prefixed = self.jobs("success")
        prefixed["jobs"][1]["name"] = "package / arch-package"
        for name, pages in {
                "missing": [self.jobs()], "unfinished": [self.jobs(None)], "running": [running],
                "duplicated": [self.jobs("success", "success")], "other name": [prefixed],
                "one of two failed": [self.jobs("success", "failure")],
                "incomplete": [self.jobs("success", total_count=3)], "first page only": split[:1],
                "repeated page": [split[1], split[1]], "no count": [self.jobs("success", total_count=None)],
                "counts differ": [split[0], dict(split[1], total_count=3)],
                "empty": [{"total_count": 0, "jobs": []}], "no page": [], "not an object": [[]],
                "malformed job": [{"total_count": 1, "jobs": ["arch-package"]}],
                "no list": [{"total_count": 1, "jobs": None}],
                "too many pages": split + [dict(whole, jobs=[])] * payload.MAX_JOB_PAGES}.items():
            with self.subTest(name), self.assertRaises(payload.Refusal):
                payload.arch_package_conclusion(pages)

    def test_select_cli_refuses_a_main_run_without_jobs_evidence(self):
        import sys
        paths = {name: self.root / (name + ".json") for name in ("run", "artifact", "jobs", "out")}
        paths["run"].write_text(json.dumps(dict(self.run, conclusion="failure")))
        paths["artifact"].write_text(json.dumps(self.artifact))
        command = [sys.executable, str(Path(payload.__file__)), "select", "--run-id", "12",
                   "--repository", self.REPO, "--run", str(paths["run"]),
                   "--artifact", str(paths["artifact"]), "--out", str(paths["out"])]
        for listing, extra, status in ((self.jobs("success"), ("--jobs", str(paths["jobs"])), 0),
                                       (self.jobs("failure"), ("--jobs", str(paths["jobs"])), 1),
                                       (self.jobs("success"), (), 1)):
            with self.subTest(listing=listing, extra=extra):
                paths["jobs"].write_text(json.dumps(listing))
                result = subprocess.run(command + list(extra), text=True, capture_output=True, timeout=60)
                self.assertEqual(result.returncode, status, result.stderr)
                self.assertEqual(json.loads(paths["out"].read_text())["qualified"], status == 0)

    def test_unexpected_api_container_types_refused_without_attribute_errors(self):
        for unexpected in (None, [], "object", 1, False):
            for run, artifact in ((unexpected, self.artifact), (self.run, unexpected),
                    (dict(self.run, repository=unexpected), self.artifact),
                    (self.run, dict(self.artifact, workflow_run=unexpected))):
                with self.subTest(unexpected=unexpected, run=run), self.assertRaises(payload.Refusal):
                    payload.metadata(run, artifact, 12, self.REPO)

    def test_expired_or_wrong_artifact_refused(self):
        for field, value in (("expired", True), ("name", "wrong"), ("size_in_bytes", 0),
                             ("digest", "sha256:invalid")):
            with self.subTest(field=field), self.assertRaises(payload.Refusal):
                payload.metadata(self.run, dict(self.artifact, **{field: value}), 12, self.REPO)

    def test_real_tar_and_elf_loader_receipt(self):
        report = self.inspect()
        self.assertEqual(set(report["required_members"]), set(payload.REQUIRED))
        self.assertEqual(report["pkginfo"]["pkgver"], "0.1.0-1")
        self.assertTrue(report["required_members"][payload.BINS[0]]["elf"]["interpreter"].startswith("/"))

    def test_missing_symlink_duplicate_nonelf_and_nonexecutable_refused(self):
        for key in ("missing", "link", "duplicate", "nonelf", "noexec"):
            with self.subTest(key=key), self.assertRaises(payload.Refusal):
                self.inspect(**{key: payload.BINS[3]})

    def test_preview_branding_accepts_pre_rename_session_name_only(self):
        desktop = "usr/share/wayland-sessions/tuna.desktop"
        preview = hashlib.sha256(b"[Desktop Entry]\nName=Tuna Desktop (preview)\n").hexdigest()
        for name in (b"Tuna Desktop", b"Roost"):
            rule = self.inspect(session_name=name)["required_members"][desktop]["preview_install"]
            self.assertEqual(rule["sha256"], preview)
            self.assertEqual(rule["rule"], "Name=" + name.decode() + " -> Name=Tuna Desktop (preview)")
        with self.assertRaises(payload.Refusal):
            self.inspect(session_name=b"Something Else")

    def test_late_tar_alias_cannot_overwrite_validated_required_binary(self):
        for alias in ("usr//bin/tuna-shell-gtk", "usr/./bin/tuna-shell-gtk",
                      "usr/bin/../bin/tuna-shell-gtk", "././usr/bin/tuna-shell-gtk",
                      "/usr/bin/tuna-shell-gtk", "./usr/bin/tuna-shell-gtk"):
            with self.subTest(alias=alias), self.assertRaises(payload.Refusal):
                self.inspect(late_alias=alias)

    def test_legitimate_directories_and_one_leading_dot_are_accepted(self):
        report = self.inspect(leading_dot=True, directories=True)
        self.assertEqual(set(report["required_members"]), set(payload.REQUIRED))

    def test_wrong_elf_machine_or_program_bounds_refused(self):
        for offset, replacement in ((18, b"\xb7\x00"), (54, b"\x01\x00"), (56, b"\xff\xff")):
            data = bytearray(self.binary)
            data[offset:offset + len(replacement)] = replacement
            with self.subTest(offset=offset), self.assertRaises(payload.Refusal):
                payload.elf(data)

    def zip(self, names=("tuna-desktop-0.1.0-1-x86_64.pkg.tar.zst",), symlink=False):
        path = self.root / "artifact.zip"
        with zipfile.ZipFile(path, "w") as archive:
            for name in names:
                info = zipfile.ZipInfo(name)
                info.external_attr = (0o120777 if symlink else 0o100644) << 16
                archive.writestr(info, b"controlled package bytes")
        selection = payload.metadata(self.run, dict(self.artifact, size_in_bytes=path.stat().st_size), 12, self.REPO)
        return path, selection

    def test_real_zip_selects_one_original_regular_package(self):
        archive, selection = self.zip()
        receipt = payload.unpack(archive, self.root / "package", selection)
        self.assertEqual((self.root / "package").read_bytes(), b"controlled package bytes")
        self.assertEqual(receipt["artifact"]["size"], selection["artifact_size"])

    def test_zip_wrong_digest_size_missing_ambiguous_or_symlink_refused(self):
        archive, selection = self.zip()
        for update in ({"artifact_size": 1}, {"artifact_digest": "sha256:" + "0" * 64}):
            with self.subTest(update=update), self.assertRaises(payload.Refusal):
                payload.unpack(archive, self.root / "unused", dict(selection, **update))
        for names, link in ((("other",), False),
                            (("tuna-desktop-1.pkg.tar.zst", "tuna-desktop-2.pkg.tar.zst"), False),
                            (("tuna-desktop-1.pkg.tar.zst",), True)):
            archive, selection = self.zip(names, link)
            with self.subTest(names=names, link=link), self.assertRaises(payload.Refusal):
                payload.unpack(archive, self.root / "unused", selection)

    def test_copy_hash_and_size_require_exact_original_bytes(self):
        path = self.root / "copy"
        path.write_bytes(b"original")
        report = {"package": payload.regular(path, 100)[1]}
        payload.copy_check(path, report)
        for replacement in (b"replaced", b"different length"):
            path.write_bytes(replacement)
            with self.assertRaises(payload.Refusal):
                payload.copy_check(path, report)

    def test_regular_reader_refuses_symlink_and_empty_file(self):
        path = self.root / "file"
        path.write_bytes(b"original")
        link = self.root / "link"
        link.symlink_to(path)
        with self.assertRaises(OSError):
            payload.regular(link, 100)
        path.write_bytes(b"")
        with self.assertRaises(payload.Refusal):
            payload.regular(path, 100)

    def test_installed_version_bytes_and_elf_checked_independently(self):
        report = self.inspect()
        for name in payload.REQUIRED:
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(self.binary if name in payload.BINS else
                             b"[Desktop Entry]\nName=Tuna Desktop (preview)\n" if name.endswith("tuna.desktop") else b"receipt\n")
            path.chmod(0o755 if name in payload.BINS else 0o644)
        inventory = "".join("tuna-desktop /" + name + "\n" for name in payload.REQUIRED)
        self.assertEqual(len(payload.installed(self.root, report, "tuna-desktop 0.1.0-1\n", inventory)), len(payload.REQUIRED))
        for changed in (inventory.replace("tuna-desktop /usr/bin/tuna-shell-gtk\n", ""),
                        inventory + "tuna-desktop /usr/bin/tuna-shell-gtk\n"):
            with self.assertRaises(payload.Refusal):
                payload.installed(self.root, report, "tuna-desktop 0.1.0-1\n", changed)
        with self.assertRaises(payload.Refusal):
            payload.installed(self.root, report, "tuna-desktop 0.2.0-1\n", inventory)
        (self.root / payload.BINS[3]).write_bytes(b"changed")
        with self.assertRaises(payload.Refusal):
            payload.installed(self.root, report, "tuna-desktop 0.1.0-1\n", inventory)

    def test_all_four_runtime_versions_include_gtk_and_reject_mismatch(self):
        report = self.inspect()
        for name in payload.BINS:
            binary = name.rsplit("/", 1)[1]
            (self.root / (binary + ".version")).write_text(binary + " 0.1.0\n")
            (self.root / (binary + ".status")).write_text("0\n")
        self.assertEqual(len(payload.runtime(self.root, report)), len(payload.BINS))
        (self.root / "tuna-shell-gtk.status").write_text("127\n")
        with self.assertRaises(payload.Refusal):
            payload.runtime(self.root, report)
        (self.root / "tuna-shell-gtk.status").write_text("0\n")
        (self.root / "tuna-shell-gtk.version").write_text("tuna-shell-gtk 0.2.0\n")
        with self.assertRaises(payload.Refusal):
            payload.runtime(self.root, report)

    def test_prerelease_runtime_version_matches_its_pacman_pkgver(self):
        report = self.inspect()
        report["pkginfo"]["pkgver"] = "1.0.0beta.1-1"
        for name in payload.BINS:
            binary = name.rsplit("/", 1)[1]
            (self.root / (binary + ".version")).write_text(binary + " 1.0.0-beta.1\n")
            (self.root / (binary + ".status")).write_text("0\n")
        self.assertEqual(len(payload.runtime(self.root, report)), len(payload.BINS))
        for version in ("1.0.0-beta.2", "1.0.0", "1.0.0beta.1-1"):
            (self.root / "tuna-shell-gtk.version").write_text("tuna-shell-gtk " + version + "\n")
            with self.assertRaises(payload.Refusal):
                payload.runtime(self.root, report)

    def test_actual_container_hash_guard_refuses_before_mutation_in_and_context(self):
        container = Path(__file__).resolve().parents[2] / "packaging/marlin/Containerfile"
        guard = container.read_text().split("RUN set -eux; \\\n", 1)[1].split(
            '    && case "$PERF_PINNED_BASELINE"', 1)[0].replace("\\\n", " ")
        package = self.root / "package"
        package.write_bytes(b"original")
        guard = guard.replace("/tmp/tuna.pkg.tar.zst", str(package))
        digest = hashlib.sha256(package.read_bytes()).hexdigest()
        for supplied, pinned, allowed in ((digest, "true", True), ("0" * 64, "true", False),
                ("", "true", False), ("z" * 64, "true", False), ("a", "true", False),
                ("", "false", True), (None, "false", True), (None, "true", False)):
            marker = self.root / "mutation"
            marker.unlink(missing_ok=True)
            env = dict(os.environ, PERF_PINNED_BASELINE=pinned)
            if supplied is None:
                env.pop("TUNA_PKG_SHA256", None)
            else:
                env["TUNA_PKG_SHA256"] = supplied
            result = subprocess.run(["sh", "-c", 'set -eu; ' + guard + ' && touch "' + str(marker) + '"'],
                                    env=env, capture_output=True, timeout=60)
            with self.subTest(supplied=supplied, pinned=pinned):
                self.assertEqual(result.returncode == 0, allowed)
                self.assertEqual(marker.exists(), allowed)

    @unittest.skipUnless(shutil.which("zstd"), "zstd must be installed by CI preflight")
    def test_cli_failure_retains_original_zip_and_unpacked_package_identity(self):
        compressed = subprocess.run(["zstd", "-c"], input=self.archive(missing=payload.BINS[3]),
                                    check=True, capture_output=True, timeout=60).stdout
        archive = self.root / "actual.zip"
        with zipfile.ZipFile(archive, "w") as output:
            output.writestr("tuna-desktop-1.pkg.tar.zst", compressed)
        selection = payload.metadata(self.run, dict(self.artifact, size_in_bytes=archive.stat().st_size), 12, self.REPO)
        report = self.root / "selection.json"
        report.write_text(json.dumps(selection))
        out = self.root / "failure.json"
        result = subprocess.run(["python3", str(Path(payload.__file__)), "archive", "--zip", str(archive),
            "--package", str(self.root / "original.zst"), "--report", str(report), "--out", str(out)],
            capture_output=True, timeout=60)
        self.assertNotEqual(result.returncode, 0)
        receipt = json.loads(out.read_text())
        self.assertFalse(receipt["qualified"])
        self.assertEqual(receipt["package"]["sha256"], hashlib.sha256(compressed).hexdigest())
        self.assertEqual(receipt["artifact"]["sha256"], hashlib.sha256(archive.read_bytes()).hexdigest())

    @unittest.skipUnless(shutil.which("zstd"), "zstd must be installed by CI preflight")
    def test_actual_compressed_tar_stream_and_invalid_compression(self):
        path = self.root / "package.zst"
        path.write_bytes(subprocess.run(["zstd", "-c"], input=self.archive(),
                                       check=True, capture_output=True, timeout=60).stdout)
        report = payload.inspect_package(path)
        self.assertEqual(report["package"]["size"], path.stat().st_size)
        self.assertGreater(report["decompressed_bytes"], 0)
        path.write_bytes(b"not compressed tar")
        with self.assertRaises((payload.Refusal, tarfile.TarError)):
            payload.inspect_package(path)


@unittest.skipUnless(shutil.which("jq"), "jq must be installed by CI preflight")
class SelectionStepTests(unittest.TestCase):
    """Run performance-baseline.yml's own selection step against a local API."""

    REPO = "tuna-os/tuna-desktop"
    PREFIX = f"/repos/{REPO}/actions/"

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        checkout = Path(__file__).resolve().parents[2]
        (self.root / "scripts").symlink_to(checkout / "scripts")
        workflow = (checkout / ".github/workflows/performance-baseline.yml").read_text()
        step = workflow.split("      - name: Select an explicitly qualified package source\n", 1)[1]
        self.script = textwrap.dedent(step.split("\n      - name: ", 1)[0].split("        run: |\n", 1)[1])
        self.runs, self.artifacts, self.listings, self.requests = {}, {}, {}, []
        self.jobs, self.job_listings = {}, {}

        def respond(handler):
            self.requests.append(handler.path)
            body = self.respond(urlsplit(handler.path))
            handler.send_response(404 if body is None else 200)
            handler.end_headers()
            handler.wfile.write(body or b"")

        handler = type("Handler", (BaseHTTPRequestHandler,),
                       {"do_GET": respond, "log_message": lambda *_: None})
        server = HTTPServer(("127.0.0.1", 0), handler)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{server.server_port}"

    def respond(self, url):
        path = url.path.removeprefix(self.PREFIX)
        if path == "workflows/ci.yml/runs":
            query = {key: values[0] for key, values in parse_qs(url.query).items()}
            if (query["branch"], query["status"], query["per_page"]) != ("main", "completed", "60"):
                return None
            runs = [run for run in self.runs.values() if run["event"] == query["event"]]
            return json.dumps({"total_count": len(runs), "workflow_runs": runs}).encode()
        kind, number, *rest = path.split("/")
        number = int(number)
        if kind == "artifacts" and rest == ["zip"]:
            return b"zip of artifact %d" % number
        if kind == "artifacts":
            return json.dumps(next(a for held in self.artifacts.values() for a in held
                                   if a["id"] == number)).encode()
        if rest == ["artifacts"]:
            held = self.artifacts[number]
            listing = self.listings.get(number, {"total_count": len(held), "artifacts": held})
            return None if listing is None else json.dumps(listing).encode()
        if rest == ["jobs"]:
            query = {key: int(values[0]) for key, values in parse_qs(url.query).items() if key != "filter"}
            held, start = self.jobs[number], (query.get("page", 1) - 1) * query["per_page"]
            listing = self.job_listings.get(number, {"total_count": len(held),
                                                     "jobs": held[start:start + query["per_page"]]})
            return None if listing is None else json.dumps(listing).encode()
        return json.dumps(self.runs[number]).encode()

    def add(self, run_id, *expired, conclusion="success", event="push", package_job="success", other_jobs=1):
        """Add a main run holding one tuna-arch artifact per `expired` flag."""
        self.jobs[run_id] = [{"id": run_id * 1000 + i, "name": f"lane-{i}", "status": "completed",
                              "conclusion": conclusion} for i in range(other_jobs)]
        self.jobs[run_id].append({"id": run_id * 1000 + 999, "name": "arch-package", "status": "completed",
                                  "conclusion": package_job})
        repository = {"id": 3, "full_name": self.REPO}
        self.runs[run_id] = {
            "id": run_id, "created_at": f"2026-12-{run_id:02}T00:00:00Z", "head_sha": f"{run_id:040x}",
            "head_branch": "main", "event": event, "status": "completed", "conclusion": conclusion,
            "path": ".github/workflows/ci.yml", "repository": repository, "head_repository": repository}
        self.artifacts[run_id] = [
            {"id": run_id * 10 + i, "name": "tuna-arch", "expired": gone, "size_in_bytes": 1, "digest": None,
             "workflow_run": {"id": run_id, "head_sha": f"{run_id:040x}", "head_branch": "main",
                              "repository_id": 3}} for i, gone in enumerate(expired)]

    def select(self, package_run="", **updates):
        env = {**os.environ, "GITHUB_API_URL": self.url, "GITHUB_REPOSITORY": self.REPO, "GH_TOKEN": "unused",
               "PACKAGE_SOURCE": "", "WORKFLOW_EVENT": "schedule", "PACKAGE_RUN": package_run,
               "CANDIDATE_COMMIT": "", "no_proxy": "127.0.0.1", **updates}
        return subprocess.run(["bash", "-e", "-c", self.script], cwd=self.root, env=env,
                              text=True, capture_output=True, timeout=120)

    def receipt(self, name):
        return json.loads((self.root / "perf-artifacts" / name).read_text())

    def assert_no_package(self, result):
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertFalse((self.root / "perf-artifacts/package-artifact.zip").exists())

    def test_runs_without_a_live_package_are_passed_over_and_recorded(self):
        self.add(1, False)
        self.add(2, False)
        self.add(3, True)
        self.add(4)
        result = self.select()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.receipt("package-candidate-selection.json")["skipped_without_package"], [4, 3])
        self.assertEqual(self.receipt("package-selection.json")["run_id"], 2)
        self.assertEqual((self.root / "perf-artifacts/package-artifact.zip").read_bytes(), b"zip of artifact 20")

    def test_red_run_with_a_successful_package_job_is_selected(self):
        for event in ("schedule", "workflow_dispatch"):
            for package_run in ("", "2"):
                with self.subTest(event=event, package_run=package_run):
                    self.add(1, False)
                    self.add(2, False, conclusion="failure", event=event)
                    result = self.select(package_run)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    receipt = self.receipt("package-selection.json")
                    self.assertEqual((receipt["run_id"], receipt["event"], receipt["run_conclusion"]),
                                     (2, event, "failure"))
                    self.assertIn(f"selected package: ci run 2 ({event})", result.stdout)
                    self.assertIn("run conclusion failure", result.stdout)

    def test_run_whose_package_job_failed_is_passed_over_but_refused_when_explicit(self):
        self.add(1, False, conclusion="failure", event="schedule")
        self.add(2, False, package_job="failure")
        result = self.select()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.receipt("package-selection.json")["run_id"], 1)
        selection = self.receipt("package-candidate-selection.json")
        self.assertEqual(selection["skipped_failed_package_job"], [2])
        self.assertEqual(selection["skipped_without_package"], [])
        self.assertIn("passing over ci run 2: its arch-package job concluded failure", result.stdout)
        shutil.rmtree(self.root / "perf-artifacts")
        self.requests.clear()
        self.assert_no_package(self.select("2"))
        self.assertFalse([path for path in self.requests if "/runs/1" in path])

    def test_jobs_listing_longer_than_one_page_is_read_whole(self):
        self.add(1, False, conclusion="failure", event="schedule", other_jobs=230)
        for package_run in ("", "1"):
            with self.subTest(package_run=package_run):
                self.requests.clear()
                result = self.select(package_run)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(len([path for path in self.requests if "/runs/1/jobs" in path]), 3)

    def test_a_bad_jobs_listing_never_falls_back(self):
        self.add(1, False)
        self.add(2, False)
        for name, listing in (("api error", None), ("malformed", {"message": "no"}),
                              ("no jobs", {"total_count": 0, "jobs": []}),
                              ("incomplete", {"total_count": 3, "jobs": self.jobs[2]}),
                              ("beyond the page limit", {"total_count": 501, "jobs": []})):
            for package_run in ("", "2"):
                with self.subTest(name, package_run=package_run):
                    self.job_listings = {2: listing}
                    self.requests.clear()
                    self.assert_no_package(self.select(package_run))
                    self.assertFalse([path for path in self.requests if "/runs/1" in path])
                    self.assertLessEqual(len([path for path in self.requests if "/runs/2/jobs" in path]), 5)

    def test_untrusted_explicit_run_is_refused(self):
        other = {"id": 3, "full_name": "other/repo"}
        for update in ({"event": "pull_request"}, {"head_branch": "topic"}, {"status": "in_progress"},
                       {"path": ".github/workflows/other.yml"}, {"repository": other}, {"head_repository": other}):
            with self.subTest(update=update):
                self.add(1, False)
                self.runs[1].update(update)
                self.assert_no_package(self.select("1"))

    def test_dispatched_candidate_needs_a_successful_run(self):
        for conclusion in ("success", "failure"):
            with self.subTest(conclusion):
                self.add(1, False, conclusion=conclusion, event="workflow_dispatch")
                self.artifacts[1][0]["digest"] = "sha256:" + "b" * 64
                result = self.select("1", PACKAGE_SOURCE="candidate", WORKFLOW_EVENT="workflow_dispatch",
                                     CANDIDATE_COMMIT=f"{1:040x}")
                if conclusion == "success":
                    self.assertEqual(result.returncode, 0, result.stderr)
                    shutil.rmtree(self.root / "perf-artifacts")
                else:
                    self.assert_no_package(result)

    def test_no_package_on_the_page_fails_with_the_reason(self):
        self.add(1)
        self.add(2, True)
        result = self.select()
        self.assert_no_package(result)
        self.assertIn("after passing over 2 without a usable tuna-arch package", result.stderr)

    def test_a_bad_listing_or_ambiguous_package_never_falls_back(self):
        self.add(1, False)
        for name, expired, listing in (("api error", (), None), ("malformed", (), {"message": "no"}),
                                       ("incomplete", (), {"total_count": 1, "artifacts": []}),
                                       ("two packages", (False, False), ...)):
            with self.subTest(name):
                self.add(2, *expired)
                self.listings = {} if listing is ... else {2: listing}
                self.requests.clear()
                self.assert_no_package(self.select())
                self.assertFalse([path for path in self.requests if "/runs/1" in path])

    def test_explicit_run_without_a_package_fails_without_fallback(self):
        self.add(1, False)
        self.add(2)
        self.assert_no_package(self.select("2"))
        self.assertFalse([path for path in self.requests if "/runs/1" in path])


if __name__ == "__main__":
    unittest.main()
