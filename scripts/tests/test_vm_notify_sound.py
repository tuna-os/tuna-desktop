"""V-NOTIFY-SOUND's judgement and drive against a scripted unlocked session,
and the guest probe's fixtures and capture actions; no VM."""
import ast
import copy
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
sys.path.insert(0, str(ROOT / "scripts/tests"))
import test_vm_notify_app as app_tests
import vm_notify_app as app
import vm_notify_sound as gate

KEY, SCHEMA = app_tests.KEY, app_tests.SCHEMA
SOUND_SCHEMA = "org.gnome.desktop.sound"
SINK = "alsa_output.pci-0000_00_04.0.analog-stereo"
EXPECTED = 24000 * 2 * 15


def output(**changes):
    sink = {"id": 44, "node.name": SINK, "factory.name": "api.alsa.pcm.sink", "kernel_driver": "snd_hda_intel"}
    return {"sink": {"defaults": [SINK], "sinks": [sink]}, "profile": "output:analog-stereo+input:analog-stereo",
            "channels": [0.064, 0.064], "usb_card": None, **changes}


class Session:
    """An unlocked installed session with a sink monitor. A banner leaves after
    it has been dumped twice; a capture hears what was sent while it ran."""

    def __init__(self, fault=None):
        self.fault = fault
        self.locked, self.mode = False, 0
        self.inputs, self.queue, self.sent, self.dumps = [], [], [], 0
        self.alerts, self.events, self.alive = True, True, True
        self.listening, self.heard_sound, self.stopped, self.sound_stopped = False, False, 0, 0
        self.listens = 0

    def cmd(self, command, **_):
        assert command == "input-send-event", command

    def keys(self, *keys):
        self.inputs.append(keys)
        if keys == ("ctrl",):
            self.mode = 0

    def password_unlock(self):
        self.inputs.append(("password",))
        self.locked, self.mode = False, 0

    def plays(self, role, urgency):
        """Whether the sent notification (banners, sounds)."""
        if role == "off":
            leak = {"off-leaks": "normal", "critical-leaks": "critical"}.get(self.fault) == urgency
            banner = self.fault == "off-banners" and urgency == "normal"
            return banner, leak
        banner = self.fault != "no-banner"
        if self.fault == "muted-loses-banner" and not (self.alerts and self.events):
            banner = False
        audible = (self.alerts or self.fault == "app-leaks") and (self.events or self.fault == "events-leaks")
        return banner, audible

    def run(self, action, *args, timeout=30):
        if action == "inventory":
            return {"state": {"locked": self.locked, "power_save_mode": self.mode}}
        if action == "gates-a11y":
            return self.tree()
        if action == "gates-sound":
            return self.sound(*args)
        assert action == "gates-notify-app", action
        operation, _key, *rest = args
        if operation == "start":
            return {"names": {role: f"App {role}" for role in app.ROLES}}
        if operation == "sound-alerts":
            self.alerts = rest[0] == "true"
            return {}
        if operation == "event-sounds":
            self.events = rest[0] == "true"
            return {}
        if operation == "chime":
            role, title, body, urgency = rest
            self.sent.append((role, title, urgency))
            banner, audible = self.plays(role, urgency)
            if banner:
                self.queue.append((title, body))
            if audible and self.listening and self.alive:
                self.heard_sound = True
            return {"id": 40 + len(self.sent), "into_capture": 14.0 if self.fault == "late-send" else 1.0}
        assert operation == "stop", operation
        self.stopped += 1
        if self.fault == "cleanup-fails":
            return {"restored": False, "errors": ["CalledProcessError: gsettings"]}
        self.alerts, self.events, self.queue = True, True, []
        return {"restored": True, "errors": []}

    def sound(self, operation, _key):
        if operation == "output":
            changed = {"usb-card": {"usb_card": "USB Audio"}, "surround": {"profile": "output:analog-surround-51"},
                       "unbalanced": {"channels": [0.01, 0.2]},
                       "usb-sink": {"sink": {"defaults": [SINK], "sinks": [
                           {"factory.name": "api.alsa.pcm.sink", "kernel_driver": "snd-usb-audio"}]}}}
            return output(**changed.get(self.fault, {}))
        if operation == "listen":
            self.listening, self.heard_sound = True, False
            self.listens += 1
            return {"sink": SINK, "seconds": 15}
        if operation == "heard":
            self.listening = False
            silent = self.fault == "silent" or (self.fault == "dies" and self.listens > 1)
            loud = self.heard_sound and not silent
            return {"sink": "other" if self.fault == "wrong-sink" else SINK,
                    "pcm": {"bytes": EXPECTED // 2 if self.fault == "short-capture" else EXPECTED,
                            "expected_bytes": EXPECTED, "peak": 9000 if loud else 0, "rms": 400 if loud else 0}}
        assert operation == "stop", operation
        self.sound_stopped += 1
        errors = ["RuntimeError: the sink"] if self.fault == "volume-unrestored" else []
        return {"errors": errors}

    def tree(self):
        nodes = []
        if self.queue:
            for name in self.queue[0]:
                nodes.append({"role": "label", "name": name, "toplevel": "Notifications",
                              "extents": [10, 10, 100, 20]})
            self.dumps += 1
            if self.dumps >= 2:
                self.queue.pop(0)
                self.dumps = 0
        return {"nodes": nodes, "scene": {"locked": self.locked, "layers": []}}


def drive(session):
    records, error = [], None
    fast = dict(app_tests.FAST)
    with patch.multiple(app, **fast), patch.multiple(gate, SETTLE=0, POLL=0, ABSENT_WATCH=0.01), \
            tempfile.TemporaryDirectory() as evidence:
        try:
            gate.run(session, session, evidence, lambda *args: records.append(args), session.password_unlock)
        except RuntimeError as caught:
            error = caught
        written = json.loads(Path(evidence, "notify-sound.json").read_text())
    return records, written, error


class Drive(unittest.TestCase):
    def fails(self, fault, *expected):
        session = Session(fault)
        records, written, error = drive(session)
        self.assertEqual([row[:2] for row in records], [("V-NOTIFY-SOUND", False)], records)
        for text in expected:
            self.assertIn(text, records[0][2])
        self.assertEqual((session.stopped, session.sound_stopped), (1, 1))
        self.assertEqual((session.locked, session.mode), (False, 0))
        return session, written, error

    def test_a_policy_that_holds_passes_and_restores(self):
        session = Session()
        records, written, error = drive(session)
        self.assertIsNone(error)
        self.assertEqual([row[:2] for row in records], [("V-NOTIFY-SOUND", True)], records)
        self.assertEqual(gate.problems(written), [])
        self.assertEqual([(role, urgency) for role, _, urgency in session.sent],
                         [("plain", "normal"), ("plain", "normal"), ("plain", "normal"), ("off", "normal"),
                          ("off", "critical"), ("plain", "normal")])
        self.assertEqual((session.stopped, session.sound_stopped, session.alerts, session.events),
                         (1, 1, True, True))

    def test_a_silent_positive_control_fails(self):
        self.fails("silent", "positive: the sink's monitor peaked at 0")

    def test_a_sink_that_dies_cannot_pass_the_negatives(self):
        self.fails("dies", "restored: the sink's monitor peaked at 0")

    def test_a_sound_in_each_silent_case_fails(self):
        for fault, case in (("app-leaks", "app-muted"), ("events-leaks", "events-off"), ("off-leaks", "disabled"),
                            ("critical-leaks", "disabled-critical")):
            with self.subTest(fault=fault):
                self.fails(fault, f"{case}: a sound played")

    def test_a_missing_banner_fails(self):
        self.fails("no-banner", "no banner for the positive notification")
        self.fails("muted-loses-banner", "no banner for the app-muted notification")

    def test_a_disabled_app_that_banners_fails(self):
        self.fails("off-banners", "disabled: the disabled app showed a banner")

    def test_a_wrong_or_short_capture_fails(self):
        self.fails("wrong-sink", "not the default sink")
        self.fails("short-capture", "too short")

    def test_a_notification_sent_too_late_for_the_capture_proves_nothing(self):
        self.fails("late-send", "too late")

    def test_an_output_an_earlier_gate_changed_is_refused_before_any_notification(self):
        for fault, reason in (("usb-card", "USB sound card"), ("surround", "profile"),
                              ("unbalanced", "unbalanced"), ("usb-sink", "not the ALSA HDA device")):
            with self.subTest(fault=fault):
                session, _, _ = self.fails(fault, reason)
                self.assertEqual(session.sent, [])

    def test_a_failed_restore_is_recorded_then_raises(self):
        for fault, reason in (("cleanup-fails", "gsettings"), ("volume-unrestored", "the sink")):
            with self.subTest(fault=fault):
                _, _, error = self.fails(fault, "not restored")
                self.assertIn(reason, str(error))


class Problems(unittest.TestCase):
    """What the recorded evidence alone must refuse."""

    @classmethod
    def setUpClass(cls):
        _, cls.report, _ = drive(Session())

    def test_missing_evidence_fails(self):
        for change in (*(lambda r, n=case[0]: r["cases"].pop(n) for case in gate.CASES),
                       lambda r: r.update(stop=None), lambda r: r.update(sound_stop=None),
                       lambda r: r.update(output=None), lambda r: r["cases"]["app-muted"].pop("heard"),
                       lambda r: r["cases"]["disabled"].update(samples=[])):
            report = copy.deepcopy(self.report)
            change(report)
            self.assertTrue(gate.problems(report))

    def test_a_reading_between_silence_and_a_sound_is_neither(self):
        for name in ("positive", "app-muted"):
            report = copy.deepcopy(self.report)
            report["cases"][name]["heard"]["pcm"].update(peak=200, rms=2)
            self.assertTrue(gate.problems(report), name)


class Guest(app_tests.Guest):
    """The fixtures' sound settings and the capture actions; the inherited
    V-NOTIFY-APP fixture tests run against the same probe."""

    def setUp(self):
        super().setUp()
        self.settings[SOUND_SCHEMA, "event-sounds"] = "true"
        self.original = dict(self.settings)
        self.guest.sound_dir = lambda key: self.root / f"sound-{key}"

    def notify_app(self, *arguments):
        return self.guest.notify_app(arguments[0], KEY, *arguments[1:])

    def test_the_sound_settings_change_and_go_back(self):
        self.notify_app("start")
        self.notify_app("sound-alerts", "false")
        self.assertEqual(self.settings[self.app("plain"), "enable-sound-alerts"], "false")
        self.notify_app("event-sounds", "false")
        self.notify_app("event-sounds", "true")
        self.notify_app("event-sounds", "false")
        self.assertEqual(self.settings[SOUND_SCHEMA, "event-sounds"], "false")
        self.assertEqual(self.notify_app("stop"), {"restored": True, "errors": []})
        self.assertEqual(self.settings, self.original)

    def test_an_event_sounds_key_that_stays_changed_is_reported(self):
        self.notify_app("start")
        self.notify_app("event-sounds", "false")
        real = self.guest.call_user

        def stuck(*command, **options):
            if command[:4] == ("gsettings", "set", SOUND_SCHEMA, "event-sounds"):
                return ""
            return real(*command, **options)
        self.guest.call_user = stuck
        result = self.notify_app("stop")
        self.assertFalse(result["restored"])
        self.assertIn("event-sounds", " ".join(result["errors"]))

    def test_a_chime_names_a_theme_sound_and_reports_its_time_into_the_capture(self):
        self.notify_app("start")
        self.assertIsNone(self.notify_app("chime", "plain", "t", "b", "normal")["into_capture"])
        self.assertIn("'sound-name': <'complete'>", " ".join(self.calls[-1]))
        directory = self.guest.sound_dir(KEY)
        directory.mkdir()
        (directory / "listening.json").write_text(json.dumps({"sink": SINK, "since": 0}))
        self.assertGreater(self.notify_app("chime", "off", "u", "c", "critical")["into_capture"], 0)
        self.notify_app("send", "plain", "v", "d", "normal")
        self.assertNotIn("sound-name", " ".join(self.calls[-1]))

    def test_only_fixed_sound_values_are_accepted(self):
        self.notify_app("start")
        before = len(self.calls)
        for arguments in (("sound-alerts", "yes"), ("event-sounds", "0"), ("chime", "private", "t", "b", "normal"),
                          ("chime", "plain", "t", "b", "normal", "0")):
            with self.subTest(arguments=arguments), self.assertRaises(ValueError):
                self.notify_app(*arguments)
        self.assertEqual(len(self.calls), before)

    def test_the_probe_dispatches_the_capture_actions(self):
        self.guest.sound_output = lambda: "output"
        self.guest.sound_listen = lambda key: ("listen", key)
        self.guest.sound_heard = lambda key: ("heard", key)
        self.assertEqual(self.guest.sound("output", KEY), "output")
        self.assertEqual(self.guest.sound("listen", KEY), ("listen", KEY))
        self.assertEqual(self.guest.sound("heard", KEY), ("heard", KEY))

    def test_the_output_reading_names_the_profile_levels_and_any_usb_card(self):
        node = {"id": 44, "info": {"props": {"node.name": SINK, "media.class": "Audio/Sink", "device.id": 40},
                                   "params": {"Props": [{"channelVolumes": [0.5, 0.5]}]}}}
        card = {"id": 40, "info": {"props": {"media.class": "Audio/Device"},
                                   "params": {"Profile": [{"name": "output:analog-stereo"}]}}}
        usb = {"id": 50, "info": {"props": {"media.class": "Audio/Device", "device.bus": "usb",
                                            "device.description": "USB Audio"}}}
        default = {"id": 30, "props": {"metadata.name": "default"},
                   "metadata": [{"subject": 0, "key": "default.audio.sink", "value": {"name": SINK}}]}
        self.guest.pw_objects = lambda: [default, node, card]
        reading = self.guest.sound_output()
        self.assertEqual((reading["profile"], reading["channels"], reading["usb_card"], reading["sink"]["defaults"]),
                         ("output:analog-stereo", [0.5, 0.5], None, [SINK]))
        self.guest.pw_objects = lambda: [default, node, card, usb]
        self.assertEqual(self.guest.sound_output()["usb_card"], "USB Audio")

    def test_a_capture_ends_with_its_levels_and_releases(self):
        released, directory = [], self.guest.sound_dir(KEY)
        directory.mkdir()
        (directory / "listening.json").write_text(json.dumps({"sink": SINK, "since": 0}))
        self.guest.sound_pcm = lambda key: self.root / "capture.pcm"
        self.guest.sound_pcm(KEY).write_bytes(b"\x00\x10" * 8)
        self.guest.user_pids = lambda _argument: []
        self.guest.wait_for = lambda predicate, _timeout, _message: predicate()
        self.guest.sound_release = lambda key: released.append(key) or {"errors": []}
        heard = self.guest.sound_heard(KEY)
        self.assertEqual((heard["sink"], heard["pcm"]["peak"], heard["pcm"]["expected_bytes"], released),
                         (SINK, 4096, EXPECTED, [KEY]))
        self.guest.sound_release = lambda _key: {"errors": ["the volume"]}
        with self.assertRaisesRegex(RuntimeError, "the volume"):
            self.guest.sound_heard(KEY)

    def test_the_dialog_capture_still_runs_over_the_shared_steps(self):
        """V-SOUND-FEEDBACK's capture, split so V-NOTIFY-SOUND shares it."""
        guest, pid, levels = self.guest, 4242, []
        pcm = self.root / "dialog.pcm"
        state = self.root / "state.json"
        sink = {"id": 44, "info": {"props": {"node.name": SINK},
                                   "params": {"Props": [{"channelVolumes": [0.064, 0.064], "mute": False}]}}}
        commands = []

        class Process:
            returncode = None

            def __init__(self, argv, **_):
                commands.append(argv)
                self.recorder, self.polls = "pw-record" in argv, 0
                if not self.recorder:
                    state.write_text("{}")

            def poll(self):
                """The recorder fills its file over one turn of the watch."""
                self.polls += 1
                if not self.recorder or self.polls == 1:
                    return None
                pcm.write_bytes(bytes(24000 * 2 * 8))
                return 0

            def wait(self, timeout=None):
                return 0

        guest.sound_module = lambda: {"path": "/m.so", "realpath": "/m.so"}
        guest.sound_pcm = lambda _key: pcm
        guest.state_path = lambda _role, _key: state
        guest.one_sink = lambda _objects: sink
        guest.pw_objects = lambda: []
        guest.playing_streams = lambda _objects: []
        guest.recorder_linked = lambda *_args: True
        guest.set_sink_volume = lambda level, muted: levels.append((level, muted))
        guest.sound_command = lambda *_args: ["client"]
        guest.sound_client_pids = lambda _key: [pid]
        guest.session_env = lambda: []
        guest.user_pids = lambda _argument: []
        guest.sound_windows = lambda _key: [{}]
        guest.module_maps = lambda *_args: ["/m.so"]
        guest.owned_json = lambda _path: {"pid": pid, "display": "d", "settings": {}, "mapped": True}
        real_read = guest.pathlib.Path.read_text

        def read_text(path, *args, **kwargs):
            return "" if str(path) == f"/proc/{pid}/maps" else real_read(path, *args, **kwargs)
        with patch.object(guest.subprocess, "Popen", Process), patch.object(guest.os, "kill"), \
                patch.object(guest.os, "chown"), patch.object(guest.pathlib.Path, "read_text", read_text):
            result = guest.sound_capture(KEY, "present", "wayland", [])
        self.assertEqual((result["sink"], result["shown"], result["pcm"]["bytes"], result["pcm"]["expected_bytes"]),
                         (SINK, True, 384000, 384000))
        self.assertEqual(levels, [(1.0, False)])
        self.assertIn(f"--sample-count={24000 * 8}", commands[1])
        self.assertTrue((guest.sound_dir(KEY) / "empty").is_dir() and (guest.sound_dir(KEY) / "volume.json").exists())

    def test_a_capture_that_cannot_start_is_released(self):
        released = []

        def fail(_key):
            raise RuntimeError("no sink")
        self.guest.sound_prepare = fail
        self.guest.sound_release = lambda key: released.append(key) or {"errors": []}
        with self.assertRaisesRegex(RuntimeError, "no sink"):
            self.guest.sound_listen(KEY)
        self.assertEqual(released, [KEY])


class Lane(unittest.TestCase):
    def test_the_boot_runs_it_after_the_app_gate_fails_it_unreached_and_ci_runs_these_tests(self):
        lane = (ROOT / "scripts/tuna-vm-lane").read_text()
        body = next(n for n in ast.parse(lane).body
                    if isinstance(n, ast.FunctionDef) and n.name == "run_lifecycle").body
        calls = [ast.unparse(n) for n in body if isinstance(n, ast.Expr)]
        at = calls.index("prove_notify_app(qmp, agent, evidence, record, password_unlock)")
        self.assertEqual(calls[at + 1], "prove_notify_sound(qmp, agent, evidence, record, password_unlock)")
        self.assertRegex(lane, r"from vm_notify_sound import GATE as NOTIFY_SOUND_GATE\n\s+"
                               r"results\.setdefault\(NOTIFY_SOUND_GATE, \(False,")
        self.assertIn("python3 scripts/tests/test_vm_notify_sound.py", (ROOT / ".github/workflows/ci.yml").read_text())
        self.assertIn('("scripts/lib/vm_notify_sound.py", ["marlin-vm"])',
                      (ROOT / "scripts/ci-select-lanes").read_text())


if __name__ == "__main__":
    unittest.main()
