"""Helper-validator controls only; no application or native CI qualification."""
import base64
import copy
import importlib.util
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location(
    "core_system_guest", ROOT / "packaging/marlin/vm-lane/core-apps/system.py")
guest = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guest)


class Controls:
    def __init__(self, root):
        self.home = Path(root)
        self.fixture = self.home / "fixture"
        self.fixture.mkdir()
        self.uid = os.getuid()
        self.owner = SimpleNamespace(pw_uid=self.uid)
        self.nonce = "a1234567-1234-1234-1234-123456789abc"
        self.controls = {}

    def path(self, relative):
        return self.fixture / relative

    def save_control(self, name, value):
        self.controls[name] = copy.deepcopy(value)

    def read_control(self, name):
        if name not in self.controls:
            raise FileNotFoundError(name)
        return copy.deepcopy(self.controls[name])

    def control_exists(self, name):
        return name in self.controls

    def identity(self):
        return {"test_control_identity": self.nonce}


class TreeFixtureBaseline(unittest.TestCase):
    """Run 51909605761: each Baobab fixture file held one more 4 KiB block at
    tree-read than at tree-prepare, with the same bytes, digest and mtime,
    which failed the unchanged-payload check."""

    def test_baseline_is_taken_after_the_fixture_reaches_disk(self):
        flushed, written_back = set(), []
        real_stat, real_fsync = Path.stat, os.fsync

        def fsync(descriptor):
            real_fsync(descriptor)
            flushed.add(os.fstat(descriptor).st_ino)

        def late_allocation(path, **kwargs):
            actual = real_stat(path, **kwargs)
            if not stat.S_ISREG(actual.st_mode):
                return actual
            settled = actual.st_ino in flushed or written_back
            return SimpleNamespace(st_mode=actual.st_mode, st_size=actual.st_size, st_mtime_ns=actual.st_mtime_ns,
                                   st_blocks=actual.st_size // 512 + (8 if settled else 0))

        with tempfile.TemporaryDirectory() as temporary:
            context = Controls(Path(temporary))
            context.owner.pw_gid = os.getgid()
            with mock.patch.object(guest.os, "fsync", fsync), mock.patch.object(guest.os, "chown"), \
                    mock.patch.object(Path, "stat", late_allocation):
                before = guest._tree(context, True)
                written_back.append(True)
                after = guest._tree(context)
        self.assertEqual(before, after)


class JournalProducerControls(unittest.TestCase):
    """Run 51756905775: GNOME Logs folds adjacent entries from one _COMM into a
    single row, which hid the selected payload behind the unselected one."""

    def prepare(self, same_sender=False):
        journal = []

        class Journal(Controls):
            def user(self, args, input=None, **_):
                if args[0] == "systemd-cat":
                    comm = "cat" if same_sender or len(args) == 3 else args[3]
                    journal.append({"SYSLOG_IDENTIFIER": args[1].split("=", 1)[1], "_COMM": comm,
                                    "MESSAGE": input.rstrip("\n"), "__CURSOR": str(len(journal))})
                    return SimpleNamespace(stdout="")
                wanted = args[-1].split("=", 1)[1]
                return SimpleNamespace(stdout="".join(
                    json.dumps(row) + "\n" for row in journal if row["SYSLOG_IDENTIFIER"] == wanted))

            def command(self, args, **_):
                return SimpleNamespace(stdout="")

        process = {"pid": 1, "uid": 0, "start_ticks": "1", "exe": "/journald", "exe_sha256": "0"}
        with tempfile.TemporaryDirectory() as root, \
                mock.patch.object(guest, "_digest", return_value="0"), \
                mock.patch.object(guest, "_service", return_value={"process": process}), \
                mock.patch.object(guest, "_package", return_value={}):
            return guest._journal(Journal(root), True)

    def test_selected_and_unselected_producers_are_not_one_sender(self):
        receipt = self.prepare()
        self.assertNotEqual(receipt["entries"][0]["_COMM"], receipt["negative_entries"][0]["_COMM"])

    def test_a_shared_sender_is_refused(self):
        with self.assertRaisesRegex(RuntimeError, "share a sender"):
            self.prepare(same_sender=True)


class ProcessAuthorityControls(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.context = Controls(self.directory.name)
        self.original = guest._identity(os.getpid())
        self.context.save_control("system-processes", {
            "selected": self.original, "unselected": self.original})

    def forge_user_authority(self):
        path = self.context.path("system/processes/identities.json")
        path.parent.mkdir(parents=True, exist_ok=True)
        forged = dict(self.original, pid=2147483647)
        path.write_text(json.dumps({"selected": forged, "unselected": self.original}))

    def test_user_pid_replacement_cannot_turn_live_process_into_termination(self):
        self.forge_user_authority()
        actual = guest._processes(self.context)
        self.assertEqual(actual["selected"]["pid"], os.getpid())
        self.assertEqual(actual["selected"]["start_ticks"], self.original["start_ticks"])

    def test_missing_original_authority_is_not_a_termination_receipt(self):
        self.forge_user_authority()
        self.context.controls.clear()
        with self.assertRaises(FileNotFoundError):
            guest._processes(self.context)

    def test_incomplete_original_authority_is_not_a_termination_receipt(self):
        for saved in ({}, {"selected": None, "unselected": self.original},
                      {"selected": dict(self.original, pid=0), "unselected": self.original}):
            with self.subTest(saved=saved):
                self.context.save_control("system-processes", saved)
                with self.assertRaises(RuntimeError):
                    guest._processes(self.context)

    def test_original_pid_start_executable_and_hash_are_all_required(self):
        for key, changed in (("start_ticks", self.original["start_ticks"] + 1),
                             ("exe", "/different/python"), ("exe_sha256", "0" * 64),
                             ("uid", self.context.uid + 1)):
            with self.subTest(key=key), mock.patch.object(
                    guest, "_identity", return_value=dict(self.original, **{key: changed})):
                with self.assertRaises(RuntimeError):
                    guest._processes(self.context)

    def test_priority_effect_does_not_change_process_identity(self):
        with mock.patch.object(guest, "_identity", return_value=dict(self.original, nice=19)):
            self.assertEqual(guest._processes(self.context)["selected"]["nice"], 19)

    def test_real_original_exit_is_distinct_from_live_negative(self):
        child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        try:
            selected = guest._identity(child.pid)
            self.context.save_control("system-processes", {
                "selected": selected, "unselected": self.original})
        finally:
            child.terminate()
            child.wait(timeout=5)
        actual = guest._processes(self.context)
        self.assertIsNone(actual["selected"])
        self.assertEqual(actual["unselected"]["pid"], os.getpid())

    def test_disk_user_expected_file_cannot_replace_missing_authority(self):
        path = self.context.path("system/disk/expected.json")
        path.parent.mkdir(parents=True)
        path.write_text("{}")
        with mock.patch.object(guest, "_block") as block:
            with self.assertRaises(FileNotFoundError):
                guest._disk_read(self.context)
            block.assert_not_called()

    def test_not_found_user_unit_cannot_hide_surviving_original_at_cleanup(self):
        self.context.uid = self.context.owner.pw_uid = 1000
        original = dict(self.original, uid=1000)
        self.context.save_control("system-processes", {"selected": original})
        self.context.user = mock.Mock(return_value=subprocess.CompletedProcess([], 0, "not-found\n", ""))
        with mock.patch.object(guest, "_identity", return_value=original):
            with self.assertRaisesRegex(RuntimeError, "original process survived"):
                guest.dispatch("cleanup", {}, self.context)
        self.assertFalse(self.context.control_exists("system-cleanup"))


class ArchPackageControls(unittest.TestCase):
    def test_real_owner_and_version_queries_preserve_executable_guards(self):
        path = mock.MagicMock()
        path.__str__.return_value = "/usr/bin/Xvnc"
        path.stat.return_value = SimpleNamespace(st_uid=0, st_mode=0o100755)
        context = SimpleNamespace(command=mock.Mock(side_effect=[
            subprocess.CompletedProcess([], 0, "tigervnc\n", ""),
            subprocess.CompletedProcess([], 0, "tigervnc 1.15.0-1\n", "")]))
        process = {"exe": "/usr/bin/Xvnc", "exe_sha256": "a" * 64}
        with mock.patch.object(guest, "Path", return_value=path), mock.patch.object(
                guest, "_digest", return_value=process["exe_sha256"]):
            result = guest._package(context, process)
        self.assertEqual(result["package"], "tigervnc 1.15.0-1")
        self.assertEqual(context.command.call_args_list, [
            mock.call(["pacman", "-Qqo", "/usr/bin/Xvnc"]),
            mock.call(["pacman", "-Q", "tigervnc"])])
        for mode, uid, digest in ((0o100777, 0, "a" * 64),
                                  (0o100755, 1000, "a" * 64),
                                  (0o100755, 0, "b" * 64)):
            with self.subTest(mode=mode, uid=uid, digest=digest):
                context.command.reset_mock()
                path.stat.return_value = SimpleNamespace(st_uid=uid, st_mode=mode)
                with mock.patch.object(guest, "Path", return_value=path), mock.patch.object(
                        guest, "_digest", return_value=digest), self.assertRaises(RuntimeError):
                    guest._package(context, process)
                context.command.assert_not_called()


class ExitingProcessControls(unittest.TestCase):
    def setUp(self):
        self.context = SimpleNamespace(uid=os.getuid())
        self.child = subprocess.Popen(["sleep", "30"])
        self.addCleanup(self.child.wait)
        self.addCleanup(self.child.kill)
        self.prior = guest._identity(self.child.pid)

    def test_unreaped_zombie_counts_as_stopped(self):
        self.child.kill()
        os.waitid(os.P_PID, self.child.pid, os.WEXITED | os.WNOWAIT)
        self.assertTrue(Path("/proc", str(self.child.pid)).exists())
        self.assertIsNone(guest._original_process(self.context, self.prior))

    def test_live_process_with_unreadable_executable_still_fails(self):
        with mock.patch.object(guest, "_identity", side_effect=FileNotFoundError), mock.patch.object(
                guest.time, "monotonic", side_effect=[0, 3]):
            with self.assertRaisesRegex(RuntimeError, "identity is unreadable"):
                guest._original_process(self.context, self.prior)


class FiniteSoftwarePreparationControls(unittest.TestCase):
    current = "a" * 64
    previous = "b" * 64
    args = {"app_id": "org.gnome.gitg", "branch": "stable"}

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.context = Controls(self.directory.name)
        repo = self.context.home / ".local/share/flatpak/repo"
        repo.mkdir(parents=True)
        self.config = repo / "config"
        self.config.write_text('[remote "flathub"]\nurl=https://dl.flathub.org/repo/\n'
                               'gpg-verify=true\ngpg-verify-summary=true\n')
        self.keyring = repo / "flathub.trustedkeys.gpg"
        self.keyring.write_bytes(b"validator-keyring-not-a-signature-proof")
        self.calls = []
        self.history = "Commit: " + self.current + "\nCommit: " + self.previous + "\n"
        self.context.user = self.command

    def command(self, argv, **kwargs):
        self.calls.append((argv, kwargs))
        if argv[:2] == ["flatpak", "remote-add"]:
            return subprocess.CompletedProcess(argv, 0, "", "")
        if argv[:2] == ["flatpak", "remotes"]:
            return subprocess.CompletedProcess(argv, 0, "flathub\thttps://dl.flathub.org/repo/\n", "")
        if argv[:2] == ["flatpak", "info"]:
            if "--show-commit" in argv:
                return subprocess.CompletedProcess(argv, 0, self.current + "\n", "")
            return subprocess.CompletedProcess(argv, 1, "", "error: app is not installed")
        if argv[:2] == ["flatpak", "remote-info"]:
            return subprocess.CompletedProcess(argv, 0, self.history, "")
        if argv[:2] == ["flatpak", "update"]:
            return subprocess.CompletedProcess(argv, 0, "actual command receipt\n", "")
        raise AssertionError("unexpected helper command " + repr(argv))

    def remote(self):
        with mock.patch.object(guest, "_owned", return_value=self.context.fixture), mock.patch.object(
                guest, "_write", side_effect=lambda context, path, content: path.write_bytes(content)):
            return guest._flatpak_remote_prepare(self.context, self.args)

    def history_plan(self):
        self.remote()
        guest._flatpak_catalog_prepare(self.context, self.args)
        return guest._flatpak_history_prepare(self.context, self.args)

    def test_each_stage_has_one_bounded_network_command_and_root_plan(self):
        stages = ((self.remote, "remote-add"),
                  (lambda: guest._flatpak_catalog_prepare(self.context, self.args), "update"),
                  (lambda: guest._flatpak_history_prepare(self.context, self.args), "remote-info"))
        for action, operation in stages:
            self.calls.clear()
            action()
            network = [(argv, kwargs) for argv, kwargs in self.calls
                       if argv[1] in ("remote-add", "update", "remote-info")]
            self.assertEqual(len(network), 1)
            self.assertEqual(network[0][0][1], operation)
            self.assertEqual(network[0][1]["timeout"], 18)
            self.assertLessEqual(sum(kwargs["timeout"] for _, kwargs in self.calls), 22)
        plan = self.context.read_control("system-software-plan")
        self.assertEqual((plan["current_commit"], plan["previous_commit"]), (self.current, self.previous))
        self.assertEqual(plan["stage"], "history")
        descriptor = Path(plan["flatpakref"])
        descriptor.write_text("user-replaced consumer input")
        self.assertEqual(guest._flatpak_plan(self.context, self.args)["current_commit"], self.current)

    def catalog_updates(self, errors):
        """Run catalog preparation with `flatpak update` failing as given."""
        self.remote()
        updates = []

        def command(argv, **kwargs):
            if argv[:2] != ["flatpak", "update"]:
                return self.command(argv, **kwargs)
            updates.append(kwargs)
            error = errors[len(updates) - 1] if len(updates) <= len(errors) else ""
            return subprocess.CompletedProcess(argv, 1 if error else 0, "", error)
        self.context.user = command
        return updates

    COLLISION = ("error: Error moving file /home/u/.local/share/flatpak/appstream/"
                 "flathub/x86_64/.abc-X: File exists\n")

    def test_catalog_collision_with_gnome_software_is_run_once_more(self):
        updates = self.catalog_updates([self.COLLISION])
        plan = guest._flatpak_catalog_prepare(self.context, self.args)
        self.assertEqual([update["timeout"] for update in updates], [18, 8])
        self.assertEqual(plan["catalog"]["concurrent_deploy_error"], self.COLLISION)

    def test_other_catalog_failures_and_a_second_collision_still_fail(self):
        for errors, runs in ((["error: Unable to load summary\n"], 1), ([self.COLLISION] * 2, 2)):
            with self.subTest(runs=runs):
                self.setUp()
                updates = self.catalog_updates(errors)
                with self.assertRaises(RuntimeError):
                    guest._flatpak_catalog_prepare(self.context, self.args)
                self.assertEqual(len(updates), runs)

    def test_missing_plan_wrong_ref_or_changed_trust_cannot_start_catalog(self):
        with self.assertRaises(FileNotFoundError):
            guest._flatpak_catalog_prepare(self.context, self.args)
        self.remote()
        for change in ("wrong-ref", "keyring", "verification"):
            with self.subTest(change=change):
                config, keyring = self.config.read_bytes(), self.keyring.read_bytes()
                args = dict(self.args)
                if change == "wrong-ref":
                    args["app_id"] = "org.gnome.Other"
                elif change == "keyring":
                    self.keyring.write_bytes(b"replacement")
                else:
                    self.config.write_text(self.config.read_text().replace("gpg-verify=true", "gpg-verify=false"))
                self.calls.clear()
                with self.assertRaises(RuntimeError):
                    guest._flatpak_catalog_prepare(self.context, args)
                self.assertEqual(self.calls, [])
                self.config.write_bytes(config)
                self.keyring.write_bytes(keyring)

    def test_history_requires_two_real_commits_before_advancing(self):
        self.remote()
        guest._flatpak_catalog_prepare(self.context, self.args)
        self.history = "Commit: " + self.current + "\n"
        with self.assertRaises(RuntimeError):
            guest._flatpak_history_prepare(self.context, self.args)
        self.assertEqual(self.context.read_control("system-software-plan")["stage"], "catalog")

    def test_old_baseline_is_bound_to_original_history_and_prior_ui_install(self):
        self.history_plan()
        self.calls.clear()
        with self.assertRaises(FileNotFoundError):
            guest._flatpak_old_baseline(self.context, dict(self.args, commit=self.previous))
        self.context.save_control("system-software-installed", {"commit": self.current})
        with self.assertRaises(RuntimeError):
            guest._flatpak_old_baseline(self.context, dict(self.args, commit="c" * 64))
        self.assertEqual(self.calls, [])
        receipt = guest._flatpak_old_baseline(self.context, dict(self.args, commit=self.previous))
        self.assertEqual(receipt["requested_commit"], self.previous)
        self.assertNotIn("installed", receipt)
        self.assertEqual([argv[1] for argv, _ in self.calls], ["info", "update"])
        self.assertEqual([kwargs["timeout"] for _, kwargs in self.calls], [2, 18])
        self.assertEqual(receipt, self.context.read_control("system-software-old-baseline"))

    def test_arbitrary_software_targets_fail_before_any_user_command(self):
        for change in ({"app_id": "org.gnome.Other"}, {"branch": "beta"}, {"branch": ["stable"]},
                       {"app_id": ["org.gnome.gitg"]}):
            with self.subTest(change=change):
                self.calls.clear()
                with self.assertRaises(RuntimeError):
                    guest._flatpak_remote_prepare(self.context, dict(self.args, **change))
                self.assertEqual(self.calls, [])
                self.assertFalse(self.context.control_exists("system-software-plan"))


class FlatpakrefDefaultControls(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        (self.root / "home").mkdir()
        self.context = Controls(self.root / "home")
        self.context.environment = lambda: {"XDG_CURRENT_DESKTOP": "Tuna:GNOME"}
        self.context.command = lambda argv, **kwargs: subprocess.CompletedProcess(argv, 0, "marlin-config\n", "")
        self.config, self.data = self.root / "etc/xdg", self.root / "usr/share"
        (self.data / "applications").mkdir(parents=True)
        self.config.mkdir(parents=True)
        environment = {"XDG_CONFIG_DIRS": str(self.config), "XDG_DATA_DIRS": str(self.data)}
        patcher = mock.patch.dict(os.environ, environment)
        patcher.start()
        self.addCleanup(patcher.stop)

    def lists(self, path, *ids):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("[Default Applications]\n" + guest._FLATPAKREF_MIME + "=" + ";".join(ids) + ";\n")

    def install(self, desktop_id):
        (self.data / "applications" / desktop_id).write_text("[Desktop Entry]\nName=x\n")

    def test_spec_order_desktop_list_first_and_first_installed_entry(self):
        self.install("io.github.kolunmi.Bazaar.desktop")
        self.install("org.gnome.Software.desktop")
        self.lists(self.data / "applications/mimeapps.list", "org.gnome.Software.desktop")
        self.lists(self.config / "mimeapps.list", "org.gnome.Software.desktop")
        self.lists(self.config / "gnome-mimeapps.list", "absent.desktop", "io.github.kolunmi.Bazaar.desktop")
        configured = guest._configured_default(self.context, guest._FLATPAKREF_MIME)
        self.assertEqual(configured["desktop_id"], "io.github.kolunmi.Bazaar.desktop")
        self.assertEqual(configured["mimeapps"], str(self.config / "gnome-mimeapps.list"))
        self.assertEqual(configured["mimeapps_package"], "marlin-config")

    def test_user_list_precedes_image_and_nothing_configured_fails(self):
        with self.assertRaises(RuntimeError):
            guest._configured_default(self.context, guest._FLATPAKREF_MIME)
        self.install("io.github.kolunmi.Bazaar.desktop")
        self.install("org.gnome.Software.desktop")
        self.lists(self.config / "mimeapps.list", "io.github.kolunmi.Bazaar.desktop")
        self.lists(self.context.home / ".config/mimeapps.list", "org.gnome.Software.desktop")
        configured = guest._configured_default(self.context, guest._FLATPAKREF_MIME)
        self.assertEqual(configured["desktop_id"], "org.gnome.Software.desktop")

    def test_open_records_agreeing_default_then_launches_software_entry(self):
        self.install("io.github.kolunmi.Bazaar.desktop")
        self.lists(self.config / "mimeapps.list", "io.github.kolunmi.Bazaar.desktop")
        plan = {"stage": "history", "flatpakref": str(self.context.fixture / "org.gnome.gitg.flatpakref")}
        entry = {"desktop_file": "/usr/share/applications/gnome-software-local-file-flatpak.desktop"}
        for answer, launched in (("org.gnome.Software.desktop", False), ("io.github.kolunmi.Bazaar.desktop", True)):
            with self.subTest(answer=answer):
                calls = []
                def user(argv, **kwargs):
                    calls.append(argv)
                    return subprocess.CompletedProcess(argv, 0, answer + "\n" if argv[0] == "xdg-mime" else "", "")
                self.context.user = user
                with mock.patch.object(guest, "_flatpak_plan", return_value=plan), mock.patch.object(
                        guest, "_software_flatpakref_entry", return_value=entry):
                    if not launched:
                        with self.assertRaises(RuntimeError):
                            guest._flatpakref_open(self.context, {})
                        self.assertEqual(calls, [["xdg-mime", "query", "default", guest._FLATPAKREF_MIME]])
                        continue
                    receipt = guest._flatpakref_open(self.context, {})
                self.assertEqual(calls[-1], ["gio", "launch", entry["desktop_file"], plan["flatpakref"]])
                self.assertEqual(receipt["xdg_mime_default"], answer)
                self.assertEqual(receipt, self.context.read_control("system-software-flatpakref-open"))


class SoftwareUpdatePolicyControls(unittest.TestCase):
    def test_reads_setting_lock_and_the_image_files_that_set_them(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            schemas, dconf = root / "schemas", root / "dconf"
            (dconf / "distro.d/locks").mkdir(parents=True)
            schemas.mkdir()
            (schemas / "zz0-image.gschema.override").write_text("[org.gnome.software]\nallow-updates=false\n")
            (schemas / "other.gschema.override").write_text("[org.gnome.shell]\nfavorite-apps=[]\n")
            (dconf / "distro.d/locks/01-locked").write_text("/org/gnome/software/allow-updates\n")
            (dconf / "distro.d/locks/02-other").write_text("/org/gnome/software/allow-updates-notify\n")
            (root / "home").mkdir()
            context = Controls(root / "home")
            answers = {"get": "false\n", "writable": "false\n"}
            context.user = lambda argv, **kwargs: subprocess.CompletedProcess(argv, 0, answers[argv[1]], "")
            with mock.patch.object(guest, "_GSCHEMA_DIR", schemas), mock.patch.object(guest, "_DCONF_DB", dconf):
                policy = guest._software_update_policy(context, {})
            self.assertFalse(policy["allow_updates"])
            self.assertFalse(policy["writable"])
            self.assertEqual([o["path"] for o in policy["schema_overrides"]], [str(schemas / "zz0-image.gschema.override")])
            self.assertEqual(policy["schema_overrides"][0]["value"], "false")
            self.assertEqual([l["path"] for l in policy["dconf_locks"]], [str(dconf / "distro.d/locks/01-locked")])
            answers["get"] = "maybe\n"
            with self.assertRaises(RuntimeError):
                guest._software_update_policy(context, {})


class RfbSocketAuthorityControls(unittest.TestCase):
    process = {"pid": 4711}

    def test_actual_ipv4_ipv6_socket_rows_bind_each_endpoint_to_original_pid(self):
        lines = [
            'LISTEN 0 5 127.0.0.1:5991 0.0.0.0:* users:(("Xvnc",pid=4711,fd=9))',
            'LISTEN 0 5 [::1]:5991 [::]:* users:(("Xvnc",pid=4711,fd=10))',
        ]
        rows = guest._rfb_socket_rows("\n".join(lines), self.process)
        self.assertEqual([row["endpoint"] for row in rows], ["127.0.0.1:5991", "[::1]:5991"])
        self.assertEqual([row["pid"] for row in rows], [4711, 4711])
        connection = '0 0 127.0.0.1:5991 127.0.0.1:43820 users:(("Xvnc",pid=4711,fd=11))'
        self.assertEqual(guest._rfb_socket_rows(connection, self.process)[0]["line"], connection)

    def test_wildcard_foreign_missing_or_shared_owner_cannot_be_service_proof(self):
        for line in (
            'LISTEN 0 5 0.0.0.0:5991 0.0.0.0:* users:(("Xvnc",pid=4711,fd=9))',
            'LISTEN 0 5 [::]:5991 [::]:* users:(("Xvnc",pid=4711,fd=9))',
            'LISTEN 0 5 127.0.0.1:5991 0.0.0.0:* users:(("Xvnc",pid=4712,fd=9))',
            'LISTEN 0 5 127.0.0.1:5991 0.0.0.0:*',
            'LISTEN 0 5 127.0.0.1:5991 0.0.0.0:* users:(("Xvnc",pid=4711,fd=9),("other",pid=4712,fd=9))',
        ):
            with self.subTest(line=line), self.assertRaises(RuntimeError):
                guest._rfb_socket_rows(line, self.process)

    def test_listener_absence_is_failure_but_no_established_connections_is_observation(self):
        context = SimpleNamespace(user=mock.Mock(
            return_value=subprocess.CompletedProcess([], 0, "", "")))
        with self.assertRaises(RuntimeError):
            guest._rfb_sockets(context, self.process, True)
        self.assertEqual(guest._rfb_sockets(context, self.process, False)["rows"], [])


sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import core_apps_system  # noqa: E402


class ShortcutConsentControls(unittest.TestCase):
    """The host answers the shell's inhibit prompt through its own Deny."""

    def desktop(self, title, states, empty=1, reread_fails=False):
        shell = {"id": "tuna-shell-gtk", "kind": "shell"}
        prompt = {"actor": shell, "nodes": [
            {"name": "Allow inhibiting shortcuts", "role": "frame", "path": [0], "showing": True},
            {"name": title, "role": "label", "path": [0, 0], "showing": True},
            {"name": "Deny", "role": "push button", "path": [0, 1], "showing": True, "sensitive": True},
            {"name": "Allow", "role": "push button", "path": [0, 2], "showing": True, "sensitive": True}]}
        trees = [{"actor": shell, "nodes": []}] * empty + [prompt]
        pressed = []

        def await_state(label, read, predicate, timeout=10):
            for _ in range(5):
                observed = read()
                if predicate(observed):
                    return observed
            raise TimeoutError("actual readiness absolute deadline expired: " + label)

        def tree(actor):
            if len(trees) > 1:
                return trees.pop(0)
            if reread_fails and trees[0] is None:
                raise RuntimeError("guest lifecycle core-apps failed (exit=1)")
            observed = trees[0]
            if reread_fails:
                trees[0] = None
            return observed

        desktop = SimpleNamespace(
            shell_actor=lambda: shell,
            tree=tree,
            press_observed=lambda actor, observed, node: pressed.append((actor["id"], node["name"], node["role"])),
            state=lambda: states.pop(0) if len(states) > 1 else states[0],
            await_state=await_state)
        return desktop, pressed

    @staticmethod
    def state(layer, pid):
        layers = [{"namespace": "tuna-panel"}] + ([{"namespace": "tuna-shortcut-consent"}] if layer else [])
        return {"layers": layers, "native_keyboard_focus": {"client_pid": pid}}

    def test_deny_is_pressed_and_focus_returns_to_the_app(self):
        desktop, pressed = self.desktop("Allow Connections to inhibit shortcuts?",
                                        [self.state(True, 1), self.state(False, 42)])
        result = core_apps_system._deny_shortcut_inhibit(desktop, {"pid": 42}, "Connections", lambda: None)
        self.assertEqual(pressed, [("tuna-shell-gtk", "Deny", "push button")])
        self.assertEqual(result["answer"], "Deny")

    def test_a_prompt_for_another_app_is_not_answered(self):
        desktop, pressed = self.desktop("Allow Boxes to inhibit shortcuts?", [self.state(False, 42)])
        with self.assertRaisesRegex(RuntimeError, "different app"):
            core_apps_system._deny_shortcut_inhibit(desktop, {"pid": 42}, "Connections", lambda: None)
        self.assertEqual(pressed, [])

    def test_a_prompt_left_holding_the_keyboard_fails(self):
        desktop, _ = self.desktop("Allow Connections to inhibit shortcuts?", [self.state(True, 1)])
        with self.assertRaisesRegex(TimeoutError, "shortcut-inhibit-denied"):
            core_apps_system._deny_shortcut_inhibit(desktop, {"pid": 42}, "Connections", lambda: None)

    def test_deny_needs_no_second_read_of_the_prompt(self):
        # Run 46196257385: the shell read right after the observed prompt
        # exited 1; the prompt's own observation supplies Deny.
        desktop, pressed = self.desktop("Allow Connections to inhibit shortcuts?",
                                        [self.state(True, 1), self.state(False, 42)], reread_fails=True)
        core_apps_system._deny_shortcut_inhibit(desktop, {"pid": 42}, "Connections", lambda: None)
        self.assertEqual(pressed, [("tuna-shell-gtk", "Deny", "push button")])

    def test_the_pointer_enters_again_only_while_no_prompt_shows(self):
        # Run 46182010858: the pointer was over the display before its
        # connection initialized, so gtk-vnc never grabbed and no prompt came.
        desktop, pressed = self.desktop("Allow Connections to inhibit shortcuts?",
                                        [self.state(False, 42)], empty=3)
        entered = []
        clock = iter(range(0, 100, 2))
        with mock.patch.object(core_apps_system.time, "monotonic", lambda: next(clock)):
            core_apps_system._deny_shortcut_inhibit(desktop, {"pid": 42}, "Connections",
                                                    lambda: entered.append(len(entered)))
        # Empty reads at t=2, 4 and 8: only t=4 lies 3 s past the last entry
        # (t=0, then t=6); the prompt read never re-enters.
        self.assertEqual(entered, [0])
        self.assertEqual(pressed, [("tuna-shell-gtk", "Deny", "push button")])


class WriteEntryFocusControls(unittest.TestCase):
    """_write_entry accepts window keyboard focus + exact text.

    Run 48944140730: after the display-scale change System Monitor's
    search entry never reports AT-SPI focused even though its window
    carries actual_keyboard_focus and the entry is the window's only
    editable control, so the old focused-flag poll failed the system
    leg's scale125 crosscut. The fake models the real contract: the
    entry node, the state oracle, and keyboard input that reaches
    the entry only when the window holds keyboard focus.
    """
    def desktop(self, window_focused):
        entry = {"path": [0, 1], "role": "entry", "name": "", "showing": True,
                 "sensitive": True, "focused": False, "editable": True, "text": "old"}
        actor = {"id": "org.gnome.SystemMonitor", "window_id": 32}
        clicks = []

        def await_state(label, read, predicate, timeout=10):
            for _ in range(5):
                observed = read()
                if predicate(observed):
                    return observed
            raise TimeoutError("actual readiness absolute deadline expired: " + label)

        def tree(actor):
            return {"nodes": [entry]}

        def state():
            return {"native_keyboard_windows": [
                {"window_id": 32, "actual_keyboard_focus": window_focused}]}

        def keys(*pressed):
            if pressed == ("ctrl", "a"):
                return
            if pressed == ("backspace",):
                if window_focused:
                    entry["text"] = ""
                return
            raise AssertionError("unexpected keys %r" % (pressed,))

        def type_ascii(value):
            if not window_focused:
                raise AssertionError("typed while the window did not hold keyboard focus")
            entry["text"] = value

        return SimpleNamespace(tree=tree, state=state, await_state=await_state,
                               click_path=lambda a, p: clicks.append(p),
                               keys=keys, type_ascii=type_ascii), actor, entry, clicks

    def test_window_focus_accepts_entry_without_focused_flag(self):
        desktop, actor, entry, clicks = self.desktop(window_focused=True)
        result = core_apps_system._write_entry(desktop, actor, entry, "tcsel")
        self.assertEqual(result["text"], "tcsel")
        self.assertEqual(len(clicks), 1)

    def test_no_window_focus_never_types(self):
        desktop, actor, entry, clicks = self.desktop(window_focused=False)
        with self.assertRaisesRegex(RuntimeError, "did not focus exactly one editable entry"):
            core_apps_system._write_entry(desktop, actor, entry, "tcsel")
        self.assertEqual(entry["text"], "old")
        self.assertEqual(len(clicks), 2)

    def test_text_mismatch_is_a_write_failure(self):
        desktop, actor, entry, clicks = self.desktop(window_focused=True)
        desktop.type_ascii = lambda value: None  # keyboard reached nothing
        with self.assertRaisesRegex(RuntimeError, "differs from requested text"):
            core_apps_system._write_entry(desktop, actor, entry, "tcsel")

    # Run 51950852837: Nautilus's location bar completes a typed directory
    # path with a trailing slash, so Baobab's picker entry read ".../scanned/".
    def test_directory_write_accepts_the_completed_trailing_slash(self):
        desktop, actor, entry, clicks = self.desktop(window_focused=True)
        desktop.type_ascii = lambda value: entry.update(text=value + "/")
        result = core_apps_system._write_entry(desktop, actor, entry, "/tmp/scanned", directory=True)
        self.assertEqual(result["text"], "/tmp/scanned/")

    def test_plain_write_still_refuses_an_appended_slash(self):
        desktop, actor, entry, clicks = self.desktop(window_focused=True)
        desktop.type_ascii = lambda value: entry.update(text=value + "/")
        with self.assertRaisesRegex(RuntimeError, "differs from requested text"):
            core_apps_system._write_entry(desktop, actor, entry, "/tmp/scanned")


class MonitorProcessRowControls(unittest.TestCase):
    """System Monitor's GtkTreeView rows are located under the Name header."""

    @staticmethod
    def tree(header=(12, 0, 300, 30), view=(12, 100, 600, 400), name_on_button=True, extra=()):
        nodes = [
            {"name": "", "role": "panel", "path": [0, 4], "showing": True, "bounds": list(view)},
            {"name": "Name" if name_on_button else "", "role": "push button", "path": [0, 4, 0],
             "showing": True, "bounds": [view[0] + header[0] - 12, view[1] + header[1], header[2], header[3]]},
            {"name": "", "role": "panel", "path": [0, 4, 0, 0], "showing": True, "bounds": None},
            {"name": "Name", "role": "label", "path": [0, 4, 0, 0, 0], "showing": True, "bounds": None},
            {"name": "CPU 3 %", "role": "push button", "path": [0, 4, 1], "showing": True,
             "bounds": [view[0] + 300, view[1], 100, header[3]]},
        ]
        return {"nodes": nodes + list(extra)}

    def test_point_lies_in_first_row_below_the_name_header(self):
        view, fx, fy = core_apps_system._first_process_row(self.tree())
        self.assertEqual(view["path"], [0, 4])
        self.assertAlmostEqual(12 + 600 * fx, 12 + 150)
        self.assertAlmostEqual(100 + 400 * fy, 100 + 30 + 6)

    def test_nameless_header_button_is_found_through_its_title_label(self):
        view, _, fy = core_apps_system._first_process_row(self.tree(name_on_button=False))
        self.assertEqual(view["path"], [0, 4])
        self.assertAlmostEqual(400 * fy, 36)

    def test_header_scrolled_past_the_view_edge_uses_its_visible_part(self):
        _, fx, _ = core_apps_system._first_process_row(self.tree(header=(-188, 0, 300, 30)))
        self.assertAlmostEqual(12 + 600 * fx, 12 + 50)

    def test_second_name_header_is_ambiguous(self):
        other = {"name": "Name", "role": "push button", "path": [1, 0], "showing": True, "bounds": [0, 0, 9, 9]}
        with self.assertRaisesRegex(RuntimeError, "ambiguous"):
            core_apps_system._first_process_row(self.tree(extra=[other]))

    def test_view_without_row_area_under_headers_fails(self):
        with self.assertRaisesRegex(RuntimeError, "no row area"):
            core_apps_system._first_process_row(self.tree(view=(12, 100, 600, 33)))


class SecondaryPointerControls(unittest.TestCase):
    """A context-menu press is the real QMP secondary button, down then up."""

    def press(self, button):
        import core_apps
        desktop = core_apps.Desktop.__new__(core_apps.Desktop)
        sent = []
        desktop._move_to = lambda actor, tree, node, fx, fy: (10, 20, "tablet")
        desktop.qmp = SimpleNamespace(cmd=lambda command, events: sent.append(events[0]["data"]))
        with mock.patch.object(core_apps.time, "sleep", lambda seconds: None):
            result = desktop._point({"id": "app"}, {"nodes": []}, {"path": [0]}, 0.5, 0.5, button)
        return sent, result

    def test_right_press_and_release(self):
        sent, result = self.press("right")
        self.assertEqual(sent, [{"down": True, "button": "right"}, {"down": False, "button": "right"}])
        self.assertEqual(result["button"], "right")

    def test_unknown_button_is_refused_before_any_input(self):
        with self.assertRaises(ValueError):
            self.press("middle")


class DisksControls(unittest.TestCase):
    """GTK 3 Disks: combo menus by keyboard, the volume grid by its name."""

    def test_combo_keys_step_from_the_active_item_and_activate(self):
        self.assertEqual(core_apps_system._combo_keys(core_apps_system._PARTITIONING, "dos", "gpt"), ("down", "ret"))
        self.assertEqual(core_apps_system._combo_keys(core_apps_system._SIZE_UNITS, "GB", "MB"), ("up", "ret"))
        self.assertEqual(core_apps_system._combo_keys(core_apps_system._SIZE_UNITS, "MB", "MB"), ("ret",))

    def test_combo_keys_refuse_an_unknown_value(self):
        with self.assertRaisesRegex(RuntimeError, "known model"):
            core_apps_system._combo_keys(core_apps_system._PARTITIONING, "Partitioning", "gpt")

    def test_topmost_is_the_unique_highest_node(self):
        size = {"path": [1], "bounds": [10, 40, 80, 30]}
        following = {"path": [2], "bounds": [10, 76, 80, 30]}
        self.assertIs(core_apps_system._topmost([following, size]), size)
        for nodes in ([], [size, dict(following, bounds=[100, 40, 80, 30])], [size, dict(following, bounds=None)]):
            with self.assertRaisesRegex(RuntimeError, "topmost"):
                core_apps_system._topmost(nodes)

    @staticmethod
    def tree(name, focused=True):
        return {"nodes": [
            {"path": [0], "role": "frame", "name": "Disks", "showing": True},
            {"path": [0, 0], "role": "panel", "name": "", "showing": True},
            {"path": [0, 0, 0], "role": "panel", "name": name, "showing": True, "focused": focused},
            {"path": [0, 0, 1], "role": "push button", "name": "Play", "showing": True}]}

    def test_volume_grid_is_the_named_childless_panel(self):
        self.assertEqual(core_apps_system._volume_grid(self.tree("Volumes Grid"))["path"], [0, 0, 0])
        tree = self.tree("Volumes Grid")
        tree["nodes"].append({"path": [0, 0, 0, 0], "role": "label", "name": "x", "showing": True})
        with self.assertRaisesRegex(RuntimeError, "volume grid"):
            core_apps_system._volume_grid(tree)

    def walk(self, names, focused=True):
        pressed = []
        clock = iter(range(0, 1000))
        walker = core_apps_system._grid_walker("TCLABEL", pressed.append)
        results = []
        with mock.patch.object(core_apps_system.time, "monotonic", lambda: next(clock)):
            for name in names:
                results.append(walker(self.tree(name, focused)))
        return pressed, results

    def test_walker_stops_on_the_label_line_without_a_key(self):
        pressed, results = self.walk(["TCLABEL\nPartition 1\n134 MB Ext4"])
        self.assertEqual((pressed, results), ([], [True]))

    def test_walker_steps_only_after_a_rename_or_settle(self):
        free = "Free Space\n400 MB"
        # The clock ticks a second per read: t=0 presses; t=1 shows the same
        # name, unsettled; the rename at t=2 lets the next key go at once.
        pressed, results = self.walk([free, free, "Free Space\n1 MB", "TCLABEL\nPartition 1\n134 MB Ext4"])
        self.assertEqual(pressed, ["left", "left"])
        self.assertEqual(results, [False, False, False, True])

    def test_walker_turns_right_after_the_left_end(self):
        # An unchanged name lets a key go every second read (1.5 s settle).
        pressed, _ = self.walk(["Free Space\n400 MB"] * 7)
        self.assertEqual(pressed, ["left"] * 4)
        pressed, _ = self.walk(["Free Space\n400 MB"] * 9)
        self.assertEqual(pressed, ["left"] * 4 + ["right"])

    def test_walker_never_presses_into_an_unfocused_grid(self):
        pressed, _ = self.walk(["Free Space\n400 MB"] * 3, focused=False)
        self.assertEqual(pressed, [])

    def test_walker_fails_once_every_element_was_passed(self):
        with self.assertRaisesRegex(RuntimeError, "no element headed"):
            self.walk(["Free Space\n%d MB" % n for n in range(10)])

    @staticmethod
    def format_volume_tree():
        radios = ["Other", "For use with all systems and devices (FAT)",
                  "For use with Windows (NTFS)", "Internal disk for use with Linux systems only (Ext4)"]
        nodes = [{"path": [1, 1, 0, 0, i], "role": "radio button", "name": name,
                  "checked": name.endswith("(FAT)"), "showing": True} for i, name in enumerate(radios)]
        nodes.append({"path": [1, 1, 0, 0, 10], "role": "text", "name": None, "text": "",
                      "editable": True, "showing": True})
        return {"nodes": nodes}

    def test_ext4_radio_is_the_internal_linux_choice(self):
        radio = core_apps_system._ext4_radio(self.format_volume_tree())
        self.assertEqual(radio["name"], "Internal disk for use with Linux systems only (Ext4)")

    def test_ext4_radio_refuses_a_missing_or_ambiguous_choice(self):
        missing = self.format_volume_tree()
        missing["nodes"] = [n for n in missing["nodes"] if "ext4" not in (n.get("name") or "").lower()]
        with self.assertRaisesRegex(RuntimeError, "Ext4"):
            core_apps_system._ext4_radio(missing)
        ambiguous = self.format_volume_tree()
        ambiguous["nodes"].append(dict(ambiguous["nodes"][3], path=[9]))
        with self.assertRaisesRegex(RuntimeError, "Ext4"):
            core_apps_system._ext4_radio(ambiguous)

    @staticmethod
    def entry_desktop(kept):
        state = {"text": "stale"}
        desktop = SimpleNamespace()
        desktop.click_path = lambda actor, path: None
        desktop.keys = lambda *chord: chord == ("backspace",) and state.update(text="")
        desktop.type_ascii = lambda text: state.update(text=kept)
        desktop.tree = lambda actor: {"nodes": [
            {"path": [1], "role": "text", "name": "", "text": state["text"],
             "focused": True, "editable": True, "showing": True}]}

        def await_state(label, read, predicate, timeout=10):
            for _ in range(5):
                observed = read()
                if predicate(observed):
                    return observed
            raise TimeoutError("actual readiness absolute deadline expired: " + label)

        desktop.await_state = await_state
        return desktop

    def test_write_entry_refuses_a_fat_truncated_label(self):
        # Runs 46353596886/46384884068 typed the 14-character fixture label
        # while FAT was selected and kept only its first 11 characters.
        desktop = self.entry_desktop("TC7af694227")
        with self.assertRaisesRegex(RuntimeError, "differs from requested text"):
            core_apps_system._write_entry(desktop, {"id": "create"}, {"path": [1]}, "TC7af6942270a1")

    def test_write_entry_accepts_the_exact_label(self):
        desktop = self.entry_desktop("TC7af6942270a1")
        self.assertEqual(
            core_apps_system._write_entry(desktop, {"id": "create"}, {"path": [1]}, "TC7af6942270a1")["text"],
            "TC7af6942270a1")

    @staticmethod
    def click_desktop(focus_lands_on_click):
        state = {"clicks": 0, "text": "stale"}

        def tree(actor):
            return {"nodes": [
                {"path": [1], "role": "text", "name": "", "text": state["text"],
                 "focused": state["clicks"] >= focus_lands_on_click,
                 "editable": True, "showing": True}]}

        def await_state(label, read, predicate, timeout=10):
            # Mirror the real NativeDesktop.await_state contract: a
            # readiness budget is one of the designed values, anything
            # else is a ValueError before any polling (run 48158274227:
            # _click_entry's ad-hoc 5 aborted the system leg at once).
            if timeout not in (10, 30, 180):
                raise ValueError("readiness budget must be explicitly designed")
            for _ in range(5):
                observed = read()
                if predicate(observed):
                    return observed
            raise TimeoutError("actual readiness absolute deadline expired: " + label)

        def type_ascii(text):
            if state["clicks"] >= focus_lands_on_click:
                state["text"] += text

        def keys(*chord):
            if chord == ("backspace",) and state["clicks"] >= focus_lands_on_click:
                state["text"] = ""

        desktop = SimpleNamespace(
            click_path=lambda actor, path: state.__setitem__("clicks", state["clicks"] + 1),
            keys=keys, type_ascii=type_ascii, tree=tree, await_state=await_state)
        return desktop, state

    def test_write_entry_clicks_once_when_the_click_lands(self):
        desktop, state = self.click_desktop(1)
        self.assertEqual(
            core_apps_system._write_entry(desktop, {"id": "monitor"}, {"path": [1]}, "tcsel")["text"],
            "tcsel")
        self.assertEqual(state["clicks"], 1)

    def test_write_entry_reclicks_when_the_first_click_is_consumed(self):
        # Run 47981407963: the first click after System Monitor's
        # display reconfigure never focused the entry; the write must
        # land on the second click instead of typing into the void.
        desktop, state = self.click_desktop(2)
        self.assertEqual(
            core_apps_system._write_entry(desktop, {"id": "monitor"}, {"path": [1]}, "tcsel")["text"],
            "tcsel")
        self.assertEqual(state["clicks"], 2)

    def test_write_entry_still_fails_when_no_click_ever_focuses(self):
        desktop, state = self.click_desktop(3)
        with self.assertRaisesRegex(RuntimeError, "did not focus exactly one editable entry"):
            core_apps_system._write_entry(desktop, {"id": "monitor"}, {"path": [1]}, "tcsel")
        self.assertEqual(state["clicks"], 2)

    @staticmethod
    def late_focus_desktop():
        # Focus settles only after both of _click_entry's polls have
        # expired, and keystrokes sent before then still reach the
        # entry (run 48211350771: the AT-SPI focus flag sat on a panel
        # through both polls while the entry held keyboard delivery).
        state = {"reads": 0, "text": "tcsel", "typed": []}

        def tree(actor):
            state["reads"] += 1
            return {"nodes": [
                {"path": [1], "role": "text", "name": "", "text": state["text"],
                 "focused": state["reads"] > 12, "editable": True, "showing": True}]}

        def await_state(label, read, predicate, timeout=10):
            if timeout not in (10, 30, 180):
                raise ValueError("readiness budget must be explicitly designed")
            for _ in range(5):
                observed = read()
                if predicate(observed):
                    return observed
            raise TimeoutError("actual readiness absolute deadline expired: " + label)

        def type_ascii(text):
            state["typed"].append(text)
            state["text"] += text

        desktop = SimpleNamespace(
            click_path=lambda actor, path: None,
            keys=lambda *chord: None, type_ascii=type_ascii, tree=tree, await_state=await_state)
        return desktop, state

    def test_write_entry_never_types_into_an_unfocused_entry(self):
        # Run 48211350771's System Monitor crosscut: focus sat on a
        # panel through both click polls, the write typed anyway, the
        # lost select-all left the entry's retained query in place and
        # the text appended to it, and the leg reported a consumer
        # mismatch for a focus that had never landed. The write must
        # stop at the focus failure and leave the entry untouched.
        desktop, state = self.late_focus_desktop()
        with self.assertRaisesRegex(RuntimeError, "did not focus exactly one editable entry"):
            core_apps_system._write_entry(desktop, {"id": "monitor"}, {"path": [1]}, "tcsel")
        self.assertEqual(state["typed"], [])
        self.assertEqual(state["text"], "tcsel")

    @staticmethod
    def captured_desktop(focus_lands_on_click):
        """System Monitor's search as `select_process` finds it again: the
        entry holds the last query, the window has keyboard focus, and the
        search bar appends keys typed anywhere in the window. Only an entry
        that is itself focused takes Ctrl+A and Backspace."""
        state = {"clicks": 0, "text": "tcsel", "selected": False, "typed": []}

        def focused():
            return state["clicks"] >= focus_lands_on_click

        def keys(*chord):
            if chord == ("ctrl", "a"):
                state["selected"] = focused()
            elif chord == ("backspace",) and focused():
                state["text"] = "" if state["selected"] else state["text"][:-1]
                state["selected"] = False

        def type_ascii(text):
            state["typed"].append(text)
            state["text"] = text if state["selected"] else state["text"] + text
            state["selected"] = False

        def await_state(label, read, predicate, timeout=10):
            if timeout not in (10, 30, 180):
                raise ValueError("readiness budget must be explicitly designed")
            for _ in range(5):
                observed = read()
                if predicate(observed):
                    return observed
            raise TimeoutError("actual readiness absolute deadline expired: " + label)

        return SimpleNamespace(
            click_path=lambda actor, path: state.update(clicks=state["clicks"] + 1),
            state=lambda: {"native_keyboard_windows": [{"window_id": 32, "actual_keyboard_focus": True}]},
            tree=lambda actor: {"nodes": [
                {"path": [1], "role": "text", "name": "", "text": state["text"],
                 "focused": focused(), "editable": True, "showing": True}]},
            keys=keys, type_ascii=type_ascii, await_state=await_state), state

    def write_again(self, desktop):
        return core_apps_system._write_entry(
            desktop, {"id": "org.gnome.SystemMonitor", "window_id": 32}, {"path": [1]}, "tcsel")

    def test_write_entry_repeating_the_held_query_leaves_one_copy(self):
        desktop, state = self.captured_desktop(1)
        self.assertEqual(self.write_again(desktop)["text"], "tcsel")
        # Cleared and typed again, not skipped because it already matched.
        self.assertEqual((state["typed"], state["clicks"]), (["tcsel"], 1))

    def test_write_entry_clears_again_when_the_first_clear_is_lost(self):
        # Run 49951040899 read the query twice over in the entry.
        desktop, state = self.captured_desktop(2)
        self.assertEqual(self.write_again(desktop)["text"], "tcsel")
        self.assertEqual((state["typed"], state["clicks"]), (["tcsel"], 2))

    def test_write_entry_types_nothing_when_the_entry_never_clears(self):
        desktop, state = self.captured_desktop(99)
        with self.assertRaisesRegex(RuntimeError, "entry could not be cleared"):
            self.write_again(desktop)
        self.assertEqual((state["typed"], state["text"], state["clicks"]), ([], "tcsel", 2))


class BaobabContextMenu(unittest.TestCase):
    """Run 51925733203: `menu` is KEY_MENU, which XKB reads as XF86MenuKB, so
    Baobab's `Menu` shortcut never opened its row menu. `compose` is the
    keyboard's Menu key (KEY_COMPOSE, keysym Menu)."""

    class Copied(Exception):
        pass

    def test_copy_path_opens_the_row_menu_with_the_menu_keysym_and_waits_for_it(self):
        scanned = {"path": "/tmp/owned/scanned", "recursive_allocated_bytes": 6300000}
        fixture = {"scanned": scanned, "unscanned": {"path": "/tmp/owned/other"}}
        state = {"reads_since_open": None, "clicked": []}

        def node(path, role, name, **extra):
            return {"path": path, "role": role, "name": name, "showing": True, "sensitive": True, **extra}

        def tree(actor):
            nodes = [node([0], "tree table", ""), node([0, 0], "table row", "nested", focused=True, selected=True),
                     node([1], "label", "scanned 6.3 MB")]
            if state["reads_since_open"] is not None:
                # The popover maps after the key: absent from the first read.
                if state["reads_since_open"]:
                    nodes.append(node([2], "menu item", "Copy Path to Clipboard"))
                state["reads_since_open"] += 1
            return {"nodes": nodes}

        def keys(*chord):
            if chord == ("compose",):
                state["reads_since_open"] = 0
            elif chord == ("ctrl", "o"):
                raise self.Copied

        def await_state(label, read, predicate, timeout=10):
            for _ in range(3):
                observed = read()
                if predicate(observed):
                    return observed
            raise TimeoutError("actual readiness absolute deadline expired: " + label)

        desktop = SimpleNamespace(
            guest=lambda domain, operation: fixture, start=lambda *a: {"id": "org.gnome.baobab"},
            open_file=lambda *a, **k: {}, tree=tree, keys=keys, await_state=await_state,
            observe=lambda *a: {}, click_path=lambda actor, path: state["clicked"].append(path),
            clipboard=lambda: {"base64": base64.b64encode(b"/tmp/owned/scanned/nested").decode()})
        with self.assertRaises(self.Copied):
            core_apps_system._baobab(desktop)
        self.assertEqual(state["clicked"], [[2]])

    def test_picker_path_copy_survives_the_asynchronous_trailing_slash(self):
        # The slash lands after the write's read (1), or before it (0): the
        # write needs directory=True for the second, the copy for the first.
        for slash_after_reads in (1, 0):
            with self.subTest(slash_after_reads=slash_after_reads):
                self.picker_path_copy(slash_after_reads)

    def picker_path_copy(self, slash_after_reads):
        # Run 51950852837: Nautilus completes the typed location with a
        # trailing slash. The write's first read can still see the bare
        # path and the slash lands before the copy: the copy must accept
        # either state of the same path, and the write must use directory=True.
        path = "/tmp/owned/scanned"
        fixture = {"scanned": {"path": path, "recursive_allocated_bytes": 6300000},
                   "unscanned": {"path": "/tmp/owned/other"}}
        baobab = {"id": "org.gnome.baobab", "pid": 10}
        picker = {"id": "org.gnome.Nautilus", "pid": 20}
        state = {"menu": False, "text": "", "typed": False, "picker_reads": 0, "clipboard": b"", "closed": False}

        def node(path, role, name, **extra):
            return {"path": path, "role": role, "name": name, "showing": True, "sensitive": True, **extra}

        def tree(actor):
            if actor is picker:
                if state["typed"]:
                    state["picker_reads"] += 1
                text = state["text"] + ("/" if state["picker_reads"] > slash_after_reads else "")
                return {"nodes": [node([0], "text", "Location", editable=True, focused=True, text=text)]}
            nodes = [node([0], "tree table", ""), node([0, 0], "table row", "nested", focused=True, selected=True),
                     node([1], "label", "scanned 6.3 MB")]
            if state["menu"]:
                nodes.append(node([2], "menu item", "Copy Path to Clipboard"))
            return {"nodes": nodes}

        def type_ascii(value):
            state.update(text=value, typed=True, picker_reads=0)

        def keys(*chord):
            if chord == ("compose",):
                state["menu"] = True
            elif chord == ("ctrl", "c"):
                state["clipboard"] = (state["text"] + "/").encode()

        def click_path(actor, node_path):
            state["clipboard"] = (path + "/nested").encode()

        def await_state(label, read, predicate, timeout=10):
            for _ in range(3):
                observed = read()
                if predicate(observed):
                    return observed
            raise TimeoutError("actual readiness absolute deadline expired: " + label)

        def close(desktop_, actor, *names, **kwargs):
            if names == ("Close",):
                state["closed"] = True
                raise self.Copied

        desktop = SimpleNamespace(
            guest=lambda domain, operation: fixture, start=lambda *a: baobab,
            open_file=lambda *a, **k: {}, tree=tree, keys=keys, await_state=await_state,
            observe=lambda *a: {}, click_path=click_path, file_picker=lambda actor: picker,
            ime=lambda *a, **k: {}, type_ascii=type_ascii,
            clipboard=lambda: {"base64": base64.b64encode(state["clipboard"]).decode()})
        with mock.patch.multiple(core_apps_system, _click_entry=mock.DEFAULT, _clear_entry=mock.DEFAULT), \
                mock.patch.object(core_apps_system, "_click", close), \
                self.assertRaises(self.Copied):
            core_apps_system._baobab(desktop)
        # The copy ran against the completed text, then the picker closed.
        self.assertTrue(state["closed"])
        self.assertEqual(state["clipboard"], (path + "/").encode())


class SearchBarReopenControls(unittest.TestCase):
    """Run 51315164782: System Monitor's search entry never emptied. Closing
    and reopening its search bar clears and focuses the entry, for that app
    only and once."""

    QUERY = "tcsel5467e424"
    ACTOR = {"id": "org.gnome.SystemMonitor", "window_id": 32}

    def desktop(self, closes=True, reopened_text=""):
        """Clicks never focus the entry; only a reopened search bar does."""
        state = {"open": True, "focused": False, "text": self.QUERY, "chords": [], "typed": [],
                 "clicks_after_reopen": 0}

        def keys(*chord):
            state["chords"].append(chord)
            if chord == ("ctrl", "f") and closes:
                state["open"] = not state["open"]
                state["focused"] = state["open"]
                state["text"] = reopened_text

        def click_path(actor, path):
            state["clicks_after_reopen"] += ("ctrl", "f") in state["chords"]

        def type_ascii(text):
            state["typed"].append(text)
            state["text"] += text

        def tree(actor):
            nodes = [{"path": [0], "role": "panel", "name": "Processes", "text": None,
                      "focused": not state["focused"], "editable": False, "showing": True}]
            if state["open"]:
                nodes.append({"path": [1], "role": "text", "name": "", "text": state["text"],
                              "focused": state["focused"], "editable": True, "showing": True})
            return {"nodes": nodes}

        def await_state(label, read, predicate, timeout=10):
            assert timeout == 10
            observed = read()
            if predicate(observed):
                return observed
            expired = TimeoutError("actual readiness absolute deadline expired: " + label)
            expired.last_observation = observed
            raise expired

        return SimpleNamespace(
            state=lambda: {"native_keyboard_windows": [{"window_id": 32, "actual_keyboard_focus": True}]},
            click_path=click_path, keys=keys, type_ascii=type_ascii, tree=tree, await_state=await_state,
            ime=lambda actor, name, field_path: state.update(focused=True) or "composed"), state

    def reopens(self, state):
        return state["chords"].count(("ctrl", "f"))

    def test_reopened_search_bar_takes_the_query_without_another_click(self):
        desktop, state = self.desktop()
        found = core_apps_system._search(desktop, self.ACTOR, self.QUERY, reopen_search=True)
        self.assertEqual(found["text"], self.QUERY)
        self.assertEqual((state["typed"], self.reopens(state), state["clicks_after_reopen"]),
                         ([self.QUERY], 2, 0))

    def test_ime_restore_write_recovers_too(self):
        desktop, state = self.desktop()
        core_apps_system._ime_search(desktop, self.ACTOR, self.QUERY, reopen_search=True)
        self.assertEqual((state["typed"], self.reopens(state)), ([self.QUERY] * 2, 4))

    def pointer_desktop(self, keyboard="ignored", opens=True, closes=True, toggles=1):
        """Neither Ctrl+A nor Ctrl+F repairs the entry; the header bar's Search
        toggle does. `keyboard="closes"` lets the first Ctrl+F close the bar."""
        desktop, state = self.desktop(closes=False)
        state["toggle_clicks"], plain_tree, plain_click = 0, desktop.tree, desktop.click_path

        def keys(*chord):
            state["chords"].append(chord)
            if chord == ("ctrl", "f") and keyboard == "closes":
                state["open"] = False

        def tree(actor):
            return {"nodes": plain_tree(actor)["nodes"] + [
                {"path": [2, index], "role": "toggle button", "name": "Search", "text": None, "focused": False,
                 "editable": False, "showing": True, "sensitive": True} for index in range(toggles)]}

        def click_path(actor, path):
            if path != [2, 0]:
                plain_click(actor, path)
                return
            state["toggle_clicks"] += 1
            if opens if not state["open"] else closes:
                state["open"] = not state["open"]
                state["focused"], state["text"] = state["open"], ""
        desktop.keys, desktop.tree, desktop.click_path, desktop.scale = keys, tree, click_path, 1.25
        return desktop, state

    def test_pointer_reopens_the_bar_ctrl_f_never_reached(self):
        desktop, state = self.pointer_desktop()
        found = core_apps_system._search(desktop, self.ACTOR, self.QUERY, reopen_search=True)
        self.assertEqual(found["text"], self.QUERY)
        self.assertEqual((state["typed"], self.reopens(state), state["toggle_clicks"], state["clicks_after_reopen"]),
                         ([self.QUERY], 1, 2, 0))

    def test_pointer_opens_an_already_closed_bar_with_one_click(self):
        desktop, state = self.pointer_desktop(keyboard="closes")
        core_apps_system._search(desktop, self.ACTOR, self.QUERY, reopen_search=True)
        self.assertEqual((state["typed"], self.reopens(state), state["toggle_clicks"]), ([self.QUERY], 2, 1))

    def test_both_fallbacks_failing_types_nothing_and_names_each_stage(self):
        for options, stages, clicks in (
                ({"closes": False}, "Ctrl+F close wait expired, pointer close wait expired", 1),
                ({"opens": False}, "Ctrl+F close wait expired, pointer reopen wait expired", 2),
                ({"keyboard": "closes", "opens": False},
                 "Ctrl+F reopen wait expired, pointer reopen wait expired", 1),
                ({"toggles": 0}, "Ctrl+F close wait expired, pointer found 0 Search toggle buttons, expected one", 0),
                ({"toggles": 2}, "Ctrl+F close wait expired, pointer found 2 Search toggle buttons, expected one", 0)):
            desktop, state = self.pointer_desktop(**options)
            with self.subTest(options), self.assertRaises(RuntimeError) as caught:
                core_apps_system._search(desktop, self.ACTOR, self.QUERY, reopen_search=True)
            message = str(caught.exception)
            self.assertIn("did not close and reopen empty: " + stages + "; compositor reports "
                          "actual_keyboard_focus for this window: yes; display scale 1.25; first 1 visible", message)
            self.assertNotIn(self.QUERY, message)
            self.assertEqual((state["typed"], state["toggle_clicks"]), ([], clicks))
            self.assertEqual(caught.exception.last_observation, desktop.tree(None))

    def test_keyboard_focus_facts_never_replace_the_failure(self):
        for windows, said in (([], "window: no;"), (RuntimeError("gone"), "window: unknown (RuntimeError);")):
            desktop, _ = self.pointer_desktop(toggles=0)
            calls = []

            def state(windows=windows, calls=calls):
                calls.append(1)
                if isinstance(windows, Exception):
                    raise windows
                return {"native_keyboard_windows": windows}
            node = core_apps_system._editable_entries(desktop.tree(None))[0]
            desktop.state = state
            with self.subTest(said), self.assertRaisesRegex(RuntimeError, "could not be cleared") as caught:
                core_apps_system._clear_entry(desktop, self.ACTOR, node, reopen_search=True)
            self.assertIn(said, str(caught.exception))
            self.assertEqual(calls, [1])

    def test_other_apps_never_get_the_pointer_fallback(self):
        desktop, state = self.pointer_desktop()
        with self.assertRaisesRegex(RuntimeError, "could not be cleared"):
            core_apps_system._search(desktop, {"id": "org.gnome.Logs", "window_id": 32}, self.QUERY)
        self.assertEqual((state["typed"], self.reopens(state), state["toggle_clicks"]), ([], 0, 0))

    def test_failed_recovery_types_nothing_and_is_not_repeated(self):
        for options, reopens in (({"closes": False}, 1), ({"reopened_text": "stale"}, 2)):
            desktop, state = self.desktop(**options)
            with self.subTest(options), self.assertRaisesRegex(
                    RuntimeError, "^native entry could not be cleared before typing: .*search bar did not") as caught:
                core_apps_system._search(desktop, self.ACTOR, self.QUERY, reopen_search=True)
            self.assertEqual((state["typed"], self.reopens(state)), ([], reopens))
            self.assertEqual(caught.exception.last_observation, desktop.tree(None))

    def test_other_apps_never_send_the_extra_ctrl_f(self):
        desktop, state = self.desktop()
        with self.assertRaises(RuntimeError) as caught:
            core_apps_system._search(desktop, {"id": "org.gnome.Logs", "window_id": 32}, self.QUERY)
        self.assertEqual((state["typed"], self.reopens(state)), ([], 0))
        # The failure says what it saw, never the entry's text.
        self.assertEqual(str(caught.exception), "native entry could not be cleared before typing: "
                         "1 visible editable entries, text lengths [13]; focused: panel 'Processes'")
        self.assertEqual(caught.exception.last_observation, desktop.tree(None))

    def test_a_clear_failure_without_a_tree_says_so(self):
        desktop, _ = self.desktop()

        def await_state(label, read, predicate, timeout=10):
            if label == "write-entry-focused":
                return read()
            raise TimeoutError("no read: " + label)
        desktop.await_state = await_state
        with self.assertRaisesRegex(RuntimeError, "before typing: no tree was read: no read: write-entry-cleared"):
            core_apps_system._write_entry(desktop, self.ACTOR, {"path": [1]}, self.QUERY)

    def test_only_system_monitor_opts_in(self):
        class Reached(Exception):
            pass
        guest = {"selected": {"nice": 0, "comm": "tcsel"}, "unselected": {"nice": 0, "comm": "tcneg"},
                 "token": "TOKEN", "absent": "ABSENT"}
        payload = {"nodes": [{"path": [0], "role": "list", "name": "", "showing": True},
                             {"path": [0, 0], "role": "label", "name": "TOKEN producer-payload", "showing": True}]}
        desktop = mock.MagicMock()
        desktop.guest.return_value = guest
        for journey, expected in ((core_apps_system._monitor, {"reopen_search": True}),
                                  (core_apps_system._logs, {})):
            with self.subTest(journey.__name__), \
                    mock.patch.object(core_apps_system, "_ime_search") as ime, \
                    mock.patch.object(core_apps_system, "_copy_entry"), \
                    mock.patch.object(core_apps_system, "_click"), \
                    mock.patch.object(core_apps_system, "_await_text", return_value=payload), \
                    mock.patch.object(core_apps_system, "_search", side_effect=Reached) as search:
                with self.assertRaises(Reached):
                    journey(desktop)
                self.assertEqual(ime.call_args.kwargs, expected)
                self.assertEqual(search.call_args.kwargs, expected)


class FocusedEntry(unittest.TestCase):
    """_focused_entry polls: focus is a landing, not a snapshot."""

    @staticmethod
    def desktop(focused_counts):
        trees = [{"nodes": [
            {"path": [0], "role": "panel", "name": "", "showing": True, "focused": count == 0},
            *[{"path": [1, i], "role": "text", "name": "", "text": "",
               "focused": True, "editable": True, "showing": True} for i in range(count)]]}
            for count in focused_counts]
        reads = []

        def tree(actor):
            reads.append(1)
            return trees.pop(0) if len(trees) > 1 else trees[0]

        def await_state(label, read, predicate, timeout=10):
            for _ in range(5):
                observed = read()
                if predicate(observed):
                    return observed
            raise TimeoutError("actual readiness absolute deadline expired: " + label)

        return SimpleNamespace(tree=tree, await_state=await_state), reads

    def test_focus_arriving_after_the_first_read_is_accepted(self):
        desktop, reads = self.desktop([0, 0, 1])
        entry = core_apps_system._focused_entry(desktop, {"id": "monitor"})
        self.assertEqual(entry["path"], [1, 0])
        self.assertGreaterEqual(len(reads), 3)

    def test_focus_that_never_lands_keeps_the_original_failure(self):
        desktop, _ = self.desktop([0])
        with self.assertRaisesRegex(RuntimeError, "did not focus exactly one editable entry"):
            core_apps_system._focused_entry(desktop, {"id": "monitor"})

    def test_two_focused_entries_never_settle_to_one(self):
        desktop, _ = self.desktop([2])
        with self.assertRaisesRegex(RuntimeError, "did not focus exactly one editable entry"):
            core_apps_system._focused_entry(desktop, {"id": "monitor"})


class RemoveConfirmationRetry(unittest.TestCase):
    """Run 48953847090: Software's details page re-rendered ("Loading App
    Details", tree 00511) between the Uninstall control read and the click,
    consuming it, so the confirmation never appeared. The click is retried
    once on a fresh control read; a longer blind timeout would only wait
    out a click that never landed."""

    def desktop(self, lands_on_click):
        uninstall = {"name": "Uninstall", "role": "push button", "path": [0, 1],
                     "showing": True, "sensitive": True}
        cancel = {"name": "Cancel", "role": "push button", "path": [0, 2],
                  "showing": True, "sensitive": True}
        state = {"clicks": 0, "dialog": False}

        class Desktop:
            def tree(self, actor):
                nodes = [uninstall]
                if state["dialog"]:
                    nodes.append(cancel)
                return {"nodes": nodes}

            def click_path(self, actor, path):
                state["clicks"] += 1
                if state["clicks"] >= lands_on_click:
                    state["dialog"] = True

            def await_state(self, label, read, predicate, timeout=10):
                value = read()
                if not predicate(value):
                    raise TimeoutError(label)
                return value
        return Desktop(), state

    def test_consumed_first_click_is_retried_once(self):
        desktop, state = self.desktop(lands_on_click=2)
        core_apps_system._remove_confirmation(desktop, {"id": "org.gnome.Software"},
                                              "software-remove-confirmation")
        self.assertEqual(state["clicks"], 2)
        self.assertTrue(state["dialog"])

    def test_confirmation_that_never_appears_still_fails(self):
        desktop, state = self.desktop(lands_on_click=99)
        with self.assertRaises(TimeoutError):
            core_apps_system._remove_confirmation(desktop, {"id": "org.gnome.Software"},
                                                  "software-remove-confirmation")
        self.assertEqual(state["clicks"], 2)


class SettledRemoveClick(unittest.TestCase):
    """Run 51460800990: 00501-software-installed-uninstall-control.json shows
    a sensitive Uninstall and the next read, 00502-guest-desktop-tree.json,
    only "Loading App Details"; that single look aborted the system leg."""

    ACTOR = {"id": "org.gnome.Software"}

    @staticmethod
    def button(name, *path):
        return {"name": name, "role": "button", "path": list(path), "showing": True, "sensitive": True}

    def setUp(self):
        self.now = 0.0
        clock = mock.patch.object(core_apps_system.time, "monotonic", lambda: self.now)
        clock.start()
        self.addCleanup(clock.stop)
        self.back = self.button("Go back", 0, 9)
        self.page = [self.back, self.button("Uninstall", 0, 1)]
        self.loading = [self.back, {"name": "Loading App Details", "role": "label", "path": [0, 1],
                                    "showing": True, "sensitive": True}]
        dialog = {"name": "Uninstall gitg?", "role": "dialog", "path": [0, 5], "showing": True}
        self.dialog = [*self.page, dialog, dict(self.button("Cancel", 0, 5, 0), focused=True),
                       self.button("Uninstall", 0, 5, 1)]

    def desktop(self, pages, on_click=None):
        """A desktop reading `pages` in turn, the last one for good. Its
        await_state keeps the real one's deadline, one second a read."""
        pages, clicks, budgets = list(pages), [], []

        class Desktop:
            def tree(desktop, actor):
                return {"nodes": pages.pop(0) if len(pages) > 1 else pages[0]}

            def click_path(desktop, actor, path):
                if on_click is not None:
                    on_click(pages)
                clicks.append(path)

            def await_state(desktop, label, read, predicate, timeout=10):
                budgets.append((label, timeout))
                deadline, observed = self.now + timeout, None
                while self.now < deadline:
                    observed = read()
                    if predicate(observed):
                        return observed
                    self.now += 1
                expired = TimeoutError("actual readiness absolute deadline expired: " + label)
                expired.last_observation = observed
                raise expired
        return Desktop(), clicks, budgets

    def confirm(self, desktop):
        core_apps_system._remove_confirmation(desktop, self.ACTOR, "software-remove-confirmation")

    def press_final(self, desktop):
        return core_apps_system._click_settled(desktop, self.ACTOR, "software-remove-confirmed",
                                               "Uninstall", "Remove", roles=("push button", "button"))

    def test_control_absent_for_one_read_is_clicked_once(self):
        desktop, clicks, _ = self.desktop([self.page, self.loading, self.page],
                                          on_click=lambda pages: pages.__setitem__(slice(None), [self.dialog]))
        desktop.await_state("software-installed-uninstall-control", lambda: desktop.tree(self.ACTOR),
                            lambda tree: any(n["name"] == "Uninstall" for n in tree["nodes"]), timeout=30)
        self.confirm(desktop)
        self.assertEqual(clicks, [[0, 1]])

    def test_control_that_never_returns_fails_in_bound_naming_step_and_buttons(self):
        desktop, clicks, _ = self.desktop([self.loading])
        with self.assertRaises(TimeoutError) as caught:
            self.confirm(desktop)
        self.assertEqual((clicks, self.now), ([], 30))
        self.assertRegex(str(caught.exception),
                         "software-remove-confirmation-control.*found 0; buttons on screen: button 'Go back'$")
        self.assertEqual(caught.exception.last_observation, {"nodes": self.loading})

    def test_two_ambiguous_controls_still_fail(self):
        desktop, clicks, _ = self.desktop([[*self.page, self.button("Remove", 0, 2)]])
        with self.assertRaisesRegex(TimeoutError, "found 2; .*button 'Uninstall', button 'Remove'"):
            self.confirm(desktop)
        self.assertEqual(clicks, [])

    def test_insensitive_control_is_not_clicked(self):
        desktop, clicks, _ = self.desktop([[dict(self.page[1], sensitive=False)]])
        with self.assertRaisesRegex(TimeoutError, r"button 'Uninstall' \(insensitive\)"):
            self.confirm(desktop)
        self.assertEqual(clicks, [])

    def test_refused_click_is_read_again_within_the_same_bound(self):
        refusals = [1, 1]

        def on_click(pages):
            if refusals:
                refusals.pop()
                self.now += 4
                raise core_apps_system.PointerTargetGone("gone")
        desktop, clicks, _ = self.desktop([self.dialog], on_click)
        self.press_final(desktop)
        self.assertEqual(clicks, [[0, 5, 1]])

        def always(pages):
            self.now += 4
            raise core_apps_system.PointerTargetGone("gone")
        desktop, clicks, _ = self.desktop([self.dialog], always)
        began = self.now
        with self.assertRaisesRegex(TimeoutError, "software-remove-confirmed.*gone.*buttons on screen: "):
            self.press_final(desktop)
        self.assertEqual(clicks, [])
        self.assertLess(self.now - began, 30 + 4 + 1)

    def test_final_confirmation_is_scoped_to_the_dialog_and_pressed_once(self):
        desktop, clicks, _ = self.desktop([self.dialog])
        self.press_final(desktop)
        self.assertEqual(clicks, [[0, 5, 1]])

    def test_failure_after_a_possible_press_is_never_pressed_again(self):
        presses = []

        def on_click(pages):
            presses.append(1)
            raise RuntimeError("QMP lost after button down")
        desktop, _, _ = self.desktop([self.dialog], on_click)
        with self.assertRaisesRegex(RuntimeError, "QMP lost"):
            self.press_final(desktop)
        self.assertEqual(len(presses), 1)

    def test_late_dialog_is_not_confirmed_by_the_second_press(self):
        # The dialog shows only after its own wait expired: the retry must
        # not press the dialog's Uninstall, which removes the app.
        desktop, clicks, _ = self.desktop([self.page] * 11 + [self.dialog])
        self.confirm(desktop)
        self.assertEqual(clicks, [[0, 1]])

    def test_spent_leg_budget_keeps_its_own_failure(self):
        spent = core_apps_system.LegBudgetExhausted("native Core leg budget of 2400 s exhausted")
        desktop = SimpleNamespace(tree=lambda actor: {"nodes": self.loading},
                                  await_state=mock.Mock(side_effect=spent))
        with self.assertRaises(core_apps_system.LegBudgetExhausted) as caught:
            self.press_final(desktop)
        self.assertIs(caught.exception, spent)

    def test_removal_after_restart_presses_the_final_confirmation_once(self):
        # The journey itself, from its restart phase: details page control,
        # then the dialog's own button, each once.
        args = {"installed": True, "commit": "c", "permissions_sha256": "p", "verified_signatures": True,
                "runtime_commit": "r", "current_commit": "c", "previous_commit": "c", "allow_updates": False,
                "flatpakref": "f", "default_handler": "d", "xdg_mime_default": "d",
                "configured_default": {"desktop_id": "d"}}
        row = [{"name": "", "role": "list item", "path": [1], "showing": True},
               {"name": "Flathub", "role": "label", "path": [1, 0], "showing": True},
               {"name": "User", "role": "label", "path": [1, 1], "showing": True}]
        desktop = mock.MagicMock()
        reads = iter([args | {"installed": False}])
        desktop.guest.side_effect = lambda domain, operation, **_: (
            next(reads, args) if operation == "flatpak-read" else args)
        desktop.tree.return_value = {"nodes": row}
        desktop.await_state.return_value = {"nodes": [
            {"name": name, "role": "page tab", "path": [2], "showing": True} for name in ("Explore", "Installed")]
            } | args
        with mock.patch.multiple(core_apps_system, _shown=mock.DEFAULT, _ime_search=mock.DEFAULT,
                                 _copy_entry=mock.DEFAULT, _await_text=mock.DEFAULT, _click=mock.DEFAULT,
                                 _search=mock.DEFAULT, _record=mock.DEFAULT, _remove_confirmation=mock.DEFAULT,
                                 _click_settled=mock.DEFAULT) as calls:
            core_apps_system._software(desktop)
            restart_probe = desktop.crosscut.call_args.kwargs["restart_probe"]
            for call in calls.values():
                call.reset_mock()
            restart_probe(self.ACTOR, "restart")
        self.assertEqual(calls["_remove_confirmation"].call_count, 1)
        calls["_click_settled"].assert_called_once_with(
            desktop, self.ACTOR, "software-remove-confirmed", "Uninstall", "Remove", roles=("push button", "button"))
        self.assertEqual([call.args[2:] for call in calls["_click"].call_args_list], [("gitg",)])


class LogsConsumerSearch(unittest.TestCase):
    """gnome-logs 50.0 tokenize_search_string (gl-journal-model.c) reads "a b"
    as journal field a holding b, so a two-word message query shows "No
    Results" (runs 51857517359 and 51859607353)."""

    TOKEN = "CORE_JOURNAL_a1234567"

    def test_the_consumer_query_finds_the_selected_entry_only(self):
        payload = self.TOKEN + " producer-payload"
        messages = (payload, "UNSELECTED_" + self.TOKEN)
        typed, shown = [], []

        def results():
            words = typed[-1].split()
            # Two or more words name a field; no journal field matches these.
            return [m for m in messages if len(words) == 1 and words[0].lower() in m.lower()]

        def await_text(_desktop, _actor, label, text, **_):
            if label == "logs-consumer-baseline":
                shown.extend(results())
                raise LookupError("seen")
            return {"nodes": [{"path": [0], "role": "list"}, {"path": [0, 0], "role": "label", "name": payload}]}

        desktop = mock.Mock()
        desktop.guest.return_value = {"token": self.TOKEN, "absent": "CORE_ABSENT_a1234567", "entries": []}
        with mock.patch.multiple(core_apps_system, _click=mock.DEFAULT, _ime_search=mock.DEFAULT,
                                 _copy_entry=mock.DEFAULT, _record=mock.DEFAULT, _await_text=await_text,
                                 _visible=lambda tree: tree.get("nodes", []) if isinstance(tree, dict) else [],
                                 _content_strings=lambda tree: "",
                                 _search=lambda _desktop, _actor, query: typed.append(query)):
            core_apps_system._logs(desktop)
            with self.assertRaises(LookupError):
                desktop.crosscut.call_args.args[1](desktop.start.return_value, "baseline")
        self.assertEqual(shown, [payload])


if __name__ == "__main__":
    unittest.main()
