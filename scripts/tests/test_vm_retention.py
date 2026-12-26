"""V-RETENTION's and V-PRIVACY-PERSIST's judgement, their drives against a
scripted guest, the timer shim against real GLib, and the guest probes'
fixtures and restore; no VM."""
import ast
import copy
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import vm_retention as gate

LANE = ROOT / "packaging/marlin/vm-lane"
FAST = dict(POLL=0.002, TICK_TIMEOUT=0.1, EMPTY_TIMEOUT=0.1, BACKEND_TIMEOUT=0.1)


class Housekeeping:
    """A guest whose gsd-housekeeping purges as gsd 51.1 does: one purge call
    per observation while the shim is loaded. `fault` breaks one link."""

    def __init__(self, fault=None):
        self.fault, self.pid, self.stopped = fault, 100, 0
        self.shim, self.purge, self.ticks, self.items = False, "false", 0, {}

    def observation(self):
        if self.shim and self.fault != "no-tick":
            self.ticks += 1
            if self.purge == "true" or self.fault == "purges-when-off":
                if self.fault != "old-survives":
                    self.items["old"] = {"file": False, "info": self.fault == "info-survives"}
                if self.fault == "recent-deleted":
                    self.items["recent"] = dict(gate.GONE)
        intercepted = {"not-intercepted": 0, "two-intercepted": 2}.get(self.fault, 1) if self.shim else 0
        return {"pid": self.pid, "genuine": True, "shim": self.shim,
                "settings": {"old-files-age": f"uint32 {gate.AGE}", "remove-old-trash-files": self.purge},
                "intercepted": ["/usr/lib/gsd-housekeeping"] * intercepted,
                "ticks": self.ticks, "items": copy.deepcopy(self.items)}

    def run(self, action, *arguments, timeout=30):
        if action == "retention-start":
            assert arguments == (gate.AGE, gate.OLD_DAYS, gate.RECENT_DAYS), arguments
            if self.fault == "start-fails":
                return {"fixture_error": "RuntimeError: gvfs to list both fixtures at trash:///"}
            self.items = {"old": dict(gate.WHOLE), "recent": dict(gate.WHOLE)}
            return {"version": "gnome-settings-daemon 51.1-1"}
        if action == "retention-plugin":
            timer, self.purge = arguments
            self.shim = timer == "shortened" or self.fault == "shim-stays"
            self.pid, self.ticks = self.pid + 1, 0
            return {}
        if action == "retention-observe":
            return self.observation()
        if action == "retention-empty":
            assert not self.shim or self.fault == "shim-stays"
            if self.fault != "empty-does-nothing":
                self.items = {"old": dict(gate.GONE), "recent": dict(gate.GONE)}
            return {}
        assert action == "retention-stop", action
        self.stopped += 1
        if self.fault == "not-restored":
            return {"restored": False, "errors": ["old-files-age did not persist"]}
        return {"restored": True, "errors": []}


@patch.multiple(gate, **FAST)
class Retention(unittest.TestCase):
    def drive(self, fault=None):
        guest, records, error = Housekeeping(fault), [], None
        with tempfile.TemporaryDirectory() as evidence:
            try:
                gate.run(guest, evidence, lambda *args: records.append(args))
            except RuntimeError as caught:
                error = caught
            report = json.loads(Path(evidence, "retention.json").read_text())
        self.assertEqual([row[0] for row in records], ["V-RETENTION"])
        self.assertEqual(guest.stopped, 1, "always cleaned up")
        return records[0][1], records[0][2], report, error

    def test_purge_ages_and_empty_trash_pass_with_the_control(self):
        ok, detail, report, error = self.drive()
        self.assertTrue(ok, detail)
        self.assertIsNone(error)
        self.assertEqual(gate.problems(report), [])
        self.assertIn("shortened to 4 s", detail)
        self.assertIn("button itself not clicked", detail)

    def test_each_fault_fails_the_gate_and_lets_the_tour_go_on(self):
        for fault, message in (("old-survives", "old file survived the purge"),
                               ("info-survives", "old file survived the purge"),
                               ("recent-deleted", "purge deleted the 1 day old file"),
                               ("no-tick", "control observed 0 purge calls"),
                               ("not-intercepted", "did not intercept"),
                               ("two-intercepted", "did not intercept"),
                               ("purges-when-off", "with remove-old-trash-files off, a trashed file was deleted"),
                               ("shim-stays", "stock ran with the timer shim"),
                               ("empty-does-nothing", "EmptyTrash left the recent file"),
                               ("start-fails", "gvfs to list both fixtures")):
            with self.subTest(fault=fault):
                ok, detail, _, error = self.drive(fault)
                self.assertFalse(ok)
                self.assertIn(message, detail)
                self.assertIsNone(error)

    def test_a_failed_cleanup_fails_the_gate_and_stops_the_tour(self):
        ok, detail, _, error = self.drive("not-restored")
        self.assertFalse(ok)
        self.assertIn("not restored", detail)
        self.assertIn("did not persist", str(error))

    def test_a_step_never_observed_or_under_other_settings_never_passes(self):
        _, _, whole, _ = self.drive()
        for step in gate.STEPS:
            report = copy.deepcopy(whole)
            report["samples"] = [value for value in report["samples"] if value["step"] != step]
            self.assertIn(f"{step} was never observed", gate.problems(report))
            report = copy.deepcopy(whole)
            sample = next(value for value in report["samples"] if value["step"] == step)
            sample["settings"]["old-files-age"] = "uint32 30"
            self.assertIn(f"{step} ran under other settings", "; ".join(gate.problems(report)))
        self.assertTrue(gate.problems({"start": None, "samples": [], "stop": None, "error": None}))

    def test_the_fixtures_tell_the_age_from_the_default(self):
        """A plugin that ignored old-files-age would use 30 days."""
        self.assertTrue(gate.RECENT_DAYS < gate.AGE < gate.OLD_DAYS < 30)


class Privacy:
    """A guest whose privacy keys and Lockdown backend survive a reboot."""

    def __init__(self, fault=None):
        self.fault, self.boot = fault, 1
        self.settings = {"disable-camera": "false", "disable-microphone": "false",
                         "old-files-age": "uint32 30", "remove-old-trash-files": "false"}

    def reboot(self):
        if self.fault != "same-boot":
            self.boot += 1
        if self.fault == "key-lost":
            self.settings["old-files-age"] = "uint32 30"

    def run(self, action, *arguments):
        if action == "privacy-persist-set":
            if self.fault == "set-fails":
                return {"fixture_error": "RuntimeError: disable-camera did not persist"}
            if self.fault == "restore-fails" and self.boot == 2:
                raise TimeoutError("guest agent")
            self.settings.update(value.split("=", 1) for value in arguments)
            return {}
        assert action == "privacy-persist-observe", action
        if self.fault == "agent-dies" and self.boot == 2:
            raise TimeoutError("guest agent")
        dead = self.fault == "backend-silent" and self.boot == 2
        return {"boot_id": f"boot-{self.boot}", "settings": dict(self.settings),
                "backend": None if dead else "tuna-shell-gtk",
                "lockdown": {key: None if dead else self.settings[key] == "true" for key in gate.LOCKDOWN_ON}}


@patch.multiple(gate, **FAST)
class Persist(unittest.TestCase):
    def drive(self, fault=None, restarted=True):
        guest, records = Privacy(fault), []
        with tempfile.TemporaryDirectory() as evidence:
            persist = gate.PrivacyPersist(evidence, lambda *args: records.append(args))
            persist.before(guest)
            if restarted:
                guest.reboot()
                persist.after(guest)
            persist.finish()
            report = json.loads(Path(evidence, "privacy-persist.json").read_text())
        self.assertEqual([row[0] for row in records], ["V-PRIVACY-PERSIST"], "one verdict")
        return guest, records[0][1], records[0][2], report

    def test_keys_and_backend_kept_over_a_restart_pass_and_are_restored(self):
        guest, ok, detail, report = self.drive()
        self.assertTrue(ok, detail)
        self.assertEqual(report["restarted"]["settings"], gate.PERSIST_VALUES)
        self.assertEqual(guest.settings, Privacy().settings)

    def test_each_fault_fails_without_raising(self):
        for fault, message in (("key-lost", "keys lost over the restart: {'old-files-age': 'uint32 30'}"),
                               ("same-boot", "boot ID did not change"),
                               ("backend-silent", "Lockdown backend (None)"),
                               ("set-fails", "did not persist"),
                               ("agent-dies", "TimeoutError"),
                               ("restore-fails", "original values were not restored")):
            with self.subTest(fault=fault):
                _, ok, detail, _ = self.drive(fault)
                self.assertFalse(ok)
                self.assertIn(message, detail)

    def test_a_restart_that_never_came_fails(self):
        _, ok, detail, _ = self.drive(restarted=False)
        self.assertFalse(ok)
        self.assertIn("session after the restart was never observed", detail)

    def test_values_already_set_prove_nothing(self):
        _, _, _, report = self.drive()
        report["original"]["settings"]["disable-camera"] = "true"
        self.assertIn("already set before", "; ".join(gate.persist_problems(report)))


PROGRAM = r"""
#include <glib.h>
static gint64 start;
static gboolean purge(gpointer data) {
    (void)data;
    g_print("purge %d\n", (int)((g_get_monotonic_time() - start + 500000) / 1000000));
    return G_SOURCE_CONTINUE;
}
static gboolean other(gpointer data) { g_print("other %s\n", (const char *)data); return G_SOURCE_REMOVE; }
int main(void) {
    GMainLoop *loop = g_main_loop_new(NULL, FALSE);
    start = g_get_monotonic_time();
    g_timeout_add_seconds(3600, purge, NULL);
    /* As gsd's donation reminder: hourly too, but with its own data. */
    g_timeout_add_seconds(3600, other, "reminder");
    g_timeout_add_seconds(3599, other, "3599");
    g_timeout_add_seconds(1, other, "1");
    g_timeout_add(9500, (GSourceFunc)g_main_loop_quit, loop);
    g_main_loop_run(loop);
    return 0;
}
"""


class TimerShim(unittest.TestCase):
    def test_only_the_hourly_purge_timer_is_shortened_and_its_calls_are_logged(self):
        """Compiled by the image build's own command line."""
        script = re.sub(r"\\\n\s*", " ", (LANE / "tuna-vm-constraints-build").read_text())
        line = next(line for line in script.splitlines()
                    if line.strip().startswith("cc ") and "tuna-vm-retention-tick.c" in line)
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            line = line.replace("/build/tuna-vm-retention-tick.c", str(LANE / "tuna-vm-retention-tick.c"))
            built = subprocess.run(["sh", "-c", line], check=False, env={**os.environ, "build_dir": str(root)},
                                   capture_output=True, text=True)
            self.assertEqual(built.returncode, 0, built.stderr)
            (root / "main.c").write_text(PROGRAM)
            flags = subprocess.run(["pkg-config", "--cflags", "--libs", "glib-2.0"], check=True,
                                   capture_output=True, text=True).stdout.split()
            subprocess.run(["cc", str(root / "main.c"), *flags, "-o", str(root / "gsd-housekeeping")], check=True)
            process = subprocess.Popen([str(root / "gsd-housekeeping")], stdout=subprocess.PIPE, text=True, env={
                **os.environ, "LD_PRELOAD": str(root / "tuna-vm-retention-tick.so"),
                "TUNA_VM_RETENTION_LOG": str(root / "log")})
            output = process.communicate(timeout=30)[0].splitlines()
            log = guest("retention_ticks")["retention_ticks"]((root / "log").read_text(), process.pid)
        self.assertNotIn("other reminder", output, "the other hourly timer keeps its hour")
        self.assertEqual(output[0], "other 1")
        self.assertEqual([row.split()[0] for row in output[1:]], ["purge", "purge"])
        self.assertIn(int(output[1].split()[1]), (4, 5))
        self.assertEqual(log["ticks"], 2)
        self.assertEqual([os.path.basename(path) for path in log["intercepted"]], ["gsd-housekeeping"])

    def test_both_fixtures_build_and_install_the_shim_in_the_test_layer_only(self):
        for name in ("Containerfile", "Containerfile.published"):
            with self.subTest(fixture=name):
                builder, final = re.split(r"(?m)^FROM \$\{BASE_IMAGE\}$", (LANE / name).read_text())
                self.assertIn("COPY packaging/marlin/vm-lane/tuna-vm-retention-tick.c "
                              "/build/tuna-vm-retention-tick.c\n", builder)
                self.assertIn("COPY --from=constraint-builder /usr/libexec/tuna-vm-retention-tick.so "
                              "/usr/libexec/tuna-vm-retention-tick.so\n", final)
        self.assertNotIn("retention-tick", (ROOT / "packaging/marlin/Containerfile").read_text())


class LaneRouting(unittest.TestCase):
    """Which image runs which privacy gate, from scripts/tuna-vm-lane's own
    statements (#356): the published image does not ship USBGuard, so only
    V-USB-PROTECTION is left out there."""

    LANE = ROOT / "scripts/tuna-vm-lane"

    def function(self, name):
        return next(node for node in ast.parse(self.LANE.read_text()).body
                    if isinstance(node, ast.FunctionDef) and node.name == name)

    def execute(self, body, scope):
        exec(compile(ast.Module(body=body, type_ignores=[]), str(self.LANE), "exec"), scope)

    def test_the_published_lifecycle_runs_retention_without_usb_protection(self):
        body = self.function("run_lifecycle").body
        wake = next(i for i, node in enumerate(body)
                    if isinstance(node, ast.Expr) and "prove_unlock_wake" in ast.dump(node))
        faillock = next(i for i, node in enumerate(body)
                        if isinstance(node, ast.Assign) and "wrong_refusals" in ast.dump(node))
        for published, expected in ((True, ["notify-lock", "notify-app", "notify-sound", "notify-settings", "retention"]),
                                    (False, ["notify-lock", "notify-app", "notify-sound", "notify-settings", "usb-protection", "retention"])):
            ran = []
            scope = dict.fromkeys(("qmp", "agent", "evidence", "record", "password_unlock", "usb_bus_from_qtree",
                                   "frame"))
            with self.subTest(published=published), \
                    patch("vm_notify_lock.run", lambda *args: ran.append("notify-lock")), \
                    patch("vm_notify_app.run", lambda *args: ran.append("notify-app")), \
                    patch("vm_notify_sound.run", lambda *args: ran.append("notify-sound")), \
                    patch("vm_notify_settings.run", lambda *args: ran.append("notify-settings")), \
                    patch("vm_usb_protection.run", lambda *args: ran.append("usb-protection")), \
                    patch("vm_retention.run", lambda *args: ran.append("retention")):
                self.execute(body[wake + 1:faillock], scope | {"published": published})
                self.assertEqual(ran, expected)

    def test_both_images_fail_the_gates_a_lifecycle_never_reached(self):
        defaults = next(node for node in ast.walk(self.function("main"))
                        if isinstance(node, ast.If) and ast.unparse(node.test) == "a.tour"
                        and "never reached the end-session gates" in ast.dump(node))
        for published in (True, False):
            with self.subTest(published=published):
                results = {}
                self.execute([defaults], {"a": SimpleNamespace(tour=True, published=published), "results": results,
                                          "NotReached": str, "CONFIRMED_POWER_GATES": ("V-RESTART", "V-POWER-OFF")})
                for name in (gate.GATE, gate.PERSIST_GATE, "V-DATETIME-PERSIST", "V-WORKSPACES-PERSIST"):
                    self.assertFalse(results[name][0])


def guest(*names, **scope):
    source = LANE / "tuna-vm-lifecycle"
    body = [node for node in ast.parse(source.read_text()).body
            if isinstance(node, ast.FunctionDef) and node.name in names]
    assert len(body) == len(names), names
    scope |= {"pathlib": __import__("pathlib"), "os": os, "json": json, "time": time, "subprocess": subprocess,
              "uuid": __import__("uuid")}
    exec(compile(ast.Module(body=body, type_ignores=[]), str(source), "exec"), scope)
    return scope


class Guest(unittest.TestCase):
    """The probe's own files: real fixtures and drop-in, a scripted plugin."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = root = Path(temporary.name)
        self.settings = {"old-files-age": "uint32 30", "remove-old-trash-files": "false"}
        self.reloads, self.owner = [], 1
        dropin = root / "run/systemd/user/unit.service.d/90.conf"

        def call(*args, user=False, check=True):
            self.assertTrue(user or args[0] == "pacman", args)
            if args[0] == "sh":
                return subprocess.run(args, check=True, capture_output=True, text=True).stdout
            if args[0] == "gio":
                return "\n".join(path.name for path in (root / "home/.local/share/Trash/files").iterdir())
            if args[:2] == ("gsettings", "get"):
                return self.settings[args[3]]
            if args[:2] == ("gsettings", "set"):
                self.settings[args[3]] = args[4]
            if "daemon-reload" in args:
                self.reloads.append(dropin.read_text() if dropin.exists() else None)
            return ""

        def restart(_name):
            old, self.owner = self.owner, self.owner + 1
            return {"old_owner": [":1", old]}
        self.scope = guest(
            "privacy_get", "privacy_set", "write_as_owner", "retention_paths", "retention_plant", "retention_ticks",
            "retention_observe", "restart_housekeeping", "retention_start", "retention_plugin", "retention_stop",
            "await_fixture", call=call, restart_gsd_plugin=restart, OWNER=SimpleNamespace(pw_dir=str(root / "home")),
            bus_owner=lambda _name: [":1", self.owner],
            gsd_plugin_row=lambda _plugin: {"owner": [":1", os.getpid()], "ok": True},
            PRIVACY_SCHEMA="org.gnome.desktop.privacy", HOUSEKEEPING="org.gnome.SettingsDaemon.Housekeeping",
            RETENTION_KEYS=tuple(self.settings), RETENTION_STATE=root / "state.json",
            RETENTION_SHIM="/usr/libexec/tuna-vm-retention-tick.so", RETENTION_LOG=root / "log",
            RETENTION_DROPIN=dropin)
        self.dropin = dropin

    def test_fixtures_are_planted_with_their_dates_and_everything_is_undone(self):
        original = dict(self.settings)
        names = self.scope["retention_start"]("7", "20", "1")["names"]
        trash = self.root / "home/.local/share/Trash"
        for role, days in (("old", 20), ("recent", 1)):
            self.assertTrue((trash / "files" / names[role]).is_file())
            info = (trash / "info" / f"{names[role]}.trashinfo").read_text()
            self.assertTrue(info.startswith("[Trash Info]\nPath="), info)
            deleted = time.mktime(time.strptime(re.search(r"DeletionDate=(\S+)", info).group(1), "%Y-%m-%dT%H:%M:%S"))
            self.assertAlmostEqual((time.time() - deleted) / 86400, days, delta=0.1)
        self.assertEqual(self.settings["old-files-age"], "uint32 7")
        self.scope["retention_plugin"]("shortened", "true")
        self.assertIn("LD_PRELOAD=/usr/libexec/tuna-vm-retention-tick.so", self.reloads[-1])
        self.assertEqual(self.scope["retention_observe"]()["items"], {"old": gate.WHOLE, "recent": gate.WHOLE})
        self.assertEqual(self.scope["retention_stop"]()["errors"], [])
        self.assertIsNone(self.reloads[-1], "reloaded after the drop-in went")
        self.assertFalse(self.dropin.parent.exists())
        self.assertEqual(self.settings, original)
        self.assertEqual([path for path in trash.rglob("*") if path.is_file()], [])
        self.assertFalse((self.root / "state.json").exists())
        self.assertEqual(self.scope["retention_stop"](), {"restored": True, "errors": []}, "nothing left to undo")

    def test_the_stock_plugin_runs_without_the_drop_in(self):
        self.scope["retention_start"]("7", "20", "1")
        self.scope["retention_plugin"]("shortened", "false")
        self.scope["retention_plugin"]("stock", "false")
        self.assertIsNone(self.reloads[-1])
        with self.assertRaises(ValueError):
            self.scope["retention_plugin"]("other", "false")

    def test_a_plugin_that_never_returns_is_reported_unrestored(self):
        self.scope["retention_start"]("7", "20", "1")
        self.scope["restart_gsd_plugin"] = lambda _name: (_ for _ in ()).throw(RuntimeError("no restart"))
        stopped = self.scope["retention_stop"]()
        self.assertFalse(stopped["restored"])
        self.assertIn("no restart", stopped["errors"][0])

    def test_ticks_of_another_process_do_not_count(self):
        ticks = self.scope["retention_ticks"]
        log = "7 intercepted /usr/lib/gsd-housekeeping\n7 tick 1\n7 tick 2\n8 intercepted x\n"
        self.assertEqual(ticks(log, 7), {"intercepted": ["/usr/lib/gsd-housekeeping"], "ticks": 2})
        self.assertEqual(ticks(log, 8)["ticks"], 0)

    def test_the_lockdown_backend_is_read_by_its_wire_names(self):
        asked = []

        def call(*args, **_):
            if args[0] == "busctl":
                asked.append(args[-1])
                return "v b true" if args[-1] == "disable-camera" else "v b false"
            return "true"
        scope = guest("privacy_persist_observe", "privacy_get", call=call, bus_owner=lambda _name: [":1", os.getpid()],
                      LOCKDOWN_BACKEND="org.freedesktop.impl.portal.desktop.tuna", PRIVACY_SCHEMA="s",
                      PRIVACY_PERSIST_KEYS=tuple(gate.PERSIST_VALUES))
        observed = scope["privacy_persist_observe"]()
        self.assertEqual(asked, ["disable-camera", "disable-microphone"])
        self.assertEqual(observed["lockdown"], {"disable-camera": True, "disable-microphone": False})
        self.assertEqual(set(observed["settings"]), set(gate.PERSIST_VALUES))

    def test_the_datetime_probe_reads_through_the_installed_proof_and_sets_through_timedate1(self):
        """V-DATETIME-PERSIST (#359): as root, not the session user."""
        ran = []

        def call(*args, user=False, check=True, timeout=15):
            self.assertFalse(user)
            self.assertTrue(check)
            ran.append(args)
            return '{"timezone": "Etc/UTC"}'
        scope = guest("datetime_persist_observe", "datetime_persist_set", call=call, sys=sys,
                      OWNER=SimpleNamespace(pw_name="tuna-test"))
        self.assertEqual(scope["datetime_persist_observe"](), {"timezone": "Etc/UTC"})
        self.assertEqual(scope["datetime_persist_set"]("Pacific/Auckland"), {"set": "Pacific/Auckland"})
        self.assertEqual(ran, [
            (sys.executable, "/usr/libexec/tuna-datetime-proof", "observe", "--desktop-user", "tuna-test"),
            ("busctl", "call", "org.freedesktop.timedate1", "/org/freedesktop/timedate1",
             "org.freedesktop.timedate1", "SetTimezone", "sb", "Pacific/Auckland", "false")])


if __name__ == "__main__":
    unittest.main()
