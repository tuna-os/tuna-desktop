#!/usr/bin/env python3
"""The plain helpers of scripts/tuna-clouddrive-flatpak-proof."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "lib"))
sys.dont_write_bytecode = True
import clouddrive_flatpak as proof  # noqa: E402

LDD = """\tlinux-vdso.so.1 (0x00007ffd)
\tlibgcc_s.so.1 => /lib/x86_64-linux-gnu/libgcc_s.so.1 (0x00007f01)
\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007f02)
\t/lib64/ld-linux-x86-64.so.2 (0x00007f03)
"""

MOUNTINFO = (
    "36 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw\n"
    "40 36 0:35 / /home/a/Nextcloud rw,nosuid shared:2 - fuse tuna-clouddrive rw,user_id=1000\n"
    "41 36 0:36 / /run/user/1000/doc rw shared:3 - fuse.portal portal rw\n"
    "42 36 0:37 / /home/a/Cloud\\040Drive rw shared:4 - fuse tuna-clouddrive rw\n"
)


class Parsing(unittest.TestCase):
    def test_a_runtime_holds_each_library_and_the_loader_once(self):
        self.assertEqual(proof.libraries(LDD), [
            "/lib/x86_64-linux-gnu/libc.so.6", "/lib/x86_64-linux-gnu/libgcc_s.so.1",
            "/lib64/ld-linux-x86-64.so.2"])

    def test_only_a_fuse_mount_at_the_exact_place_is_the_drive(self):
        self.assertTrue(proof.is_mounted(MOUNTINFO, "/home/a/Nextcloud"))
        self.assertTrue(proof.is_mounted(MOUNTINFO, "/home/a/Cloud Drive"))
        self.assertFalse(proof.is_mounted(MOUNTINFO, "/home/a"))
        self.assertFalse(proof.is_mounted(MOUNTINFO, "/home/a/Nextcloud/sub"))
        self.assertFalse(proof.is_mounted(MOUNTINFO, "/"))
        self.assertEqual(proof.mount_points(MOUNTINFO, "fuse.portal"), ["/run/user/1000/doc"])

    def test_an_answer_is_the_last_line_and_an_object(self):
        self.assertEqual(proof.last_json_line('warning\n{"response": 0}\n\n'), {"response": 0})
        for text in ("", "\n", "[1]", "not json"):
            with self.subTest(text=text), self.assertRaises(ValueError):
                proof.last_json_line(text)


class Paths(unittest.TestCase):
    def test_a_document_path_is_below_the_portal_and_not_the_drive(self):
        drive = "/home/a/Nextcloud"
        self.assertTrue(proof.is_document_path("/run/user/1000/doc/1a2b3c/report.txt", drive))
        self.assertFalse(proof.is_document_path("/home/a/Nextcloud/report.txt", drive))
        self.assertFalse(proof.is_document_path("/home/a/Nextcloud/doc/report.txt", drive))
        self.assertFalse(proof.is_document_path("/tmp/report.txt", drive))
        # Its own name is no folder of the portal.
        self.assertFalse(proof.is_document_path("/tmp/doc", drive))

    def test_a_file_is_found_by_its_name_at_any_depth(self):
        with tempfile.TemporaryDirectory() as root:
            for name in ("a/report.txt", "b/c/report.txt", "b/report.txt.part", "offline"):
                path = Path(root, name)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("x")
            self.assertEqual(sorted(Path(f).relative_to(root).as_posix()
                                    for f in proof.files_named(root, "report.txt")),
                             ["a/report.txt", "b/c/report.txt"])
            self.assertEqual(proof.files_named(root, "offline.txt"), [])

    def test_only_the_portals_temporary_files_are_left_out(self):
        names = ["report.txt", ".xdp-report.txt-AB12CD", "PUT /cloud/.xdp-new.txt-X",
                 "PUT /cloud/saved.txt", "xdp-visible.txt"]
        self.assertEqual(proof.temporaries(names), [".xdp-report.txt-AB12CD",
                                                    "PUT /cloud/.xdp-new.txt-X"])

    def test_the_servers_paths_and_requests_answers_make_one_list_of_names(self):
        names = proof.server_names({"paths": ["a.txt"]}, {"requests": ["PUT /cloud/.xdp-a.txt-X"]})
        self.assertEqual(names, ["a.txt", "PUT /cloud/.xdp-a.txt-X"])
        self.assertEqual(proof.temporaries(names), ["PUT /cloud/.xdp-a.txt-X"])
        with self.assertRaises(TypeError):
            proof.server_names(["a.txt"], {"requests": []})


class Offline(unittest.TestCase):
    """What the chooser answered when the server was unreachable."""

    def test_a_failed_portal_or_response_is_a_clean_failure(self):
        self.assertEqual(proof.offline_pick({"portal_error": "no such file"}), "failed")
        self.assertEqual(proof.offline_pick({"response": 2, "paths": []}), "failed")
        self.assertEqual(proof.offline_pick({"response": 2}), "failed")

    def test_a_file_that_was_given_must_still_be_read(self):
        self.assertEqual(proof.offline_pick({"response": 0, "paths": ["/run/user/1/doc/a/offline.txt"]}),
                         "read")

    def test_a_success_without_a_file_is_not_a_failure(self):
        for picked in ({"response": 0, "paths": []}, {"response": 0}, {"response": 0, "paths": None}):
            with self.subTest(picked=picked):
                self.assertEqual(proof.offline_pick(picked), "unproven")

    def test_a_cancel_or_an_empty_answer_proves_nothing(self):
        for picked in ({"response": 1, "paths": []}, {}, {"paths": ["/doc/a/offline.txt"]}):
            with self.subTest(picked=picked):
                self.assertEqual(proof.offline_pick(picked), "unproven")


class Reads(unittest.TestCase):
    """What an app that reads a file answered: the live gate sorts the answers
    of an app that was already running, and of one that waits for a download."""

    def test_the_expected_content_is_a_read(self):
        self.assertEqual(proof.read_outcome({"content": "kept"}, "kept"), "read")

    def test_other_content_is_wrong_and_not_a_failure(self):
        self.assertEqual(proof.read_outcome({"content": ""}, "kept"), "wrong")

    def test_an_error_is_a_clean_failure(self):
        for answer in ({"error": "Transport endpoint is not connected", "errno": 107},
                       {"error": "No such file or directory"}):
            with self.subTest(answer=answer):
                self.assertEqual(proof.read_outcome(answer, "kept"), "failed")

    def test_no_answer_and_a_timeout_are_a_stall_and_not_a_failure(self):
        self.assertEqual(proof.read_outcome(None, "kept"), "stalled")
        self.assertEqual(proof.read_outcome({"timeout": True, "error": "no answer"}, "kept"),
                         "stalled")

    def test_anything_else_proves_nothing(self):
        for answer in ({}, {"written": "/a"}, {"response": 0}):
            with self.subTest(answer=answer):
                self.assertEqual(proof.read_outcome(answer, "kept"), "unproven")


class Waiting(unittest.TestCase):
    def test_the_servers_count_of_waiting_downloads(self):
        self.assertEqual(proof.waiting({"waiting": 2}), 2)
        self.assertEqual(proof.waiting({"waiting": 0}), 0)

    def test_an_answer_without_a_count_is_an_error(self):
        for answer in ({}, {"waiting": "1"}, {"waiting": -1}, {"waiting": True}):
            with self.subTest(answer=answer), self.assertRaises(ValueError):
                proof.waiting(answer)


class Assertions(unittest.TestCase):
    def test_each_gate_has_a_line_that_the_ledger_reads(self):
        text = proof.assertions_text({"G-A": ("pass", "one"), "G-B": ("fail", "two words")})
        self.assertEqual(text, "G-A pass one\nG-B fail two words\n")

    def test_a_verdict_is_pass_or_fail(self):
        with self.assertRaises(ValueError):
            proof.assertions_text({"G-A": ("maybe", "one")})


if __name__ == "__main__":
    unittest.main()
