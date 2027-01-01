"""Validator controls only: these tests do not qualify an app, portal or device."""
import errno
import http.client
import importlib.util
import io
import json
from types import SimpleNamespace
import itertools
import math
import os
from pathlib import Path
import pwd
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock
import urllib.parse
import uuid

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import core_apps
import core_apps_media
from core_apps_media import video_pixels, vivid_gallery_pixels

spec = importlib.util.spec_from_file_location(
    "core_media_guest", ROOT / "packaging/marlin/vm-lane/core-apps/media.py")
guest = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guest)

context_spec = importlib.util.spec_from_file_location(
    "core_media_context", ROOT / "packaging/marlin/vm-lane/core-apps/guest.py")
context_module = importlib.util.module_from_spec(context_spec)
context_spec.loader.exec_module(context_module)

native_spec = importlib.util.spec_from_file_location(
    "core_native_guest", ROOT / "packaging/marlin/vm-lane/core-apps/native.py")
native_guest = importlib.util.module_from_spec(native_spec)
with mock.patch.dict(sys.modules, {"guest": mock.Mock(MODULE="guest", RUN_STATE="state"),
                                   "native_session": mock.Mock()}):
    native_spec.loader.exec_module(native_guest)


@unittest.skipUnless(os.geteuid() == 0 and shutil.which("runuser"),
                     "real root/original-UID permission boundary requires root and runuser")
class MediaFileBoundaryControls(unittest.TestCase):
    """Real filesystem/UID controls, not application or native-session proof."""

    def setUp(self):
        try:
            owner = pwd.getpwnam("nobody")
        except KeyError:
            self.skipTest("a real unprivileged nobody account is required")
        self.assertNotEqual(owner.pw_uid, 0)
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.root.chmod(0o755)
        self.home = self.root / "home"
        self.home.mkdir()
        os.chown(self.home, owner.pw_uid, owner.pw_gid)
        self.c = context_module.Context.__new__(context_module.Context)
        self.c.owner, self.c.uid = owner, owner.pw_uid
        self.c.home, self.c.nonce = self.home, uuid.uuid4().hex
        self.c.root = self.home / "tuna-core-apps"
        self.c.fixture = self.c.root / self.c.nonce
        # Keep actual Context.user/runuser and control-file syscalls. Only the
        # native session environment/run admission are isolated for this
        # filesystem test; no product app or service is replaced.
        self.c.environment = lambda: {"HOME": str(self.home), "LC_ALL": "C.UTF-8"}
        self.c.user(["mkdir", "-p", str(self.c.fixture / "media")])
        self.sane = self.c.root / "media-sane"
        self.c.user(["mkdir", str(self.sane)])
        sane_patch = mock.patch.object(guest, "SANE_DIR", self.sane)
        sane_patch.start()
        self.addCleanup(sane_patch.stop)
        run_state = self.root / "original-run.json"
        run_state.write_text(json.dumps({
            "nonce": self.c.nonce,
            "identity": {"boot_id": Path("/proc/sys/kernel/random/boot_id").read_text().strip(),
                         "uid": self.c.uid}}))
        run_state.chmod(0o600)
        run_patch = mock.patch.object(context_module, "RUN_STATE", run_state)
        run_patch.start()
        self.addCleanup(run_patch.stop)
        self.control = self.c._control_file("media-state")
        self.addCleanup(shutil.rmtree, self.control.parent)
        self.state = {
            "schema": 1, "music_dir": str(self.home / "Music" / ("Tuna-core-" + self.c.nonce)),
            "pictures": str(self.home / "Pictures" / "Camera"), "old_photos": [],
            "vivid_owned": False, "vivid_bound": False, "audio_stopped": False,
            "index_stopped": False, "camera_stopped": False, "permission": None,
            "sane_owned": True, "permission_owned": False, "restored": False}
        guest._save(self.c, self.state)

    def test_config_is_written_and_read_by_actual_original_uid(self):
        destination = self.sane / "test.conf"
        guest._owned(self.c, destination, "number_of_devices 1\n")
        self.assertEqual(destination.stat().st_uid, self.c.uid)
        self.assertEqual(destination.stat().st_mode & 0o777, 0o600)
        self.assertEqual(self.c.user(["id", "-u"]).stdout.strip(), str(self.c.uid))
        self.assertEqual(self.c.user(["cat", str(destination)]).stdout, "number_of_devices 1\n")

    def test_sane_symlink_cannot_modify_or_chown_existing_root_file(self):
        protected = self.root / "root-owned.conf"
        protected.write_bytes(b"original root bytes\n")
        protected.chmod(0o600)
        before = protected.stat()
        self.c.user(["ln", "-s", str(protected), str(self.sane / "test.conf")])
        with self.assertRaises(subprocess.CalledProcessError):
            guest._owned(self.c, self.sane / "test.conf", "replacement\n")
        after = protected.stat()
        self.assertEqual(protected.read_bytes(), b"original root bytes\n")
        self.assertEqual((after.st_ino, after.st_uid, after.st_gid, after.st_mode),
                         (before.st_ino, before.st_uid, before.st_gid, before.st_mode))
        self.assertTrue((self.sane / "test.conf").is_symlink())

    def test_fixed_sane_parent_symlink_is_not_traversed(self):
        protected = self.root / "root-directory"
        protected.mkdir()
        target = protected / "test.conf"
        target.write_bytes(b"untouched\n")
        target.chmod(0o600)
        self.c.user(["rmdir", str(self.sane)])
        self.c.user(["ln", "-s", str(protected), str(self.sane)])
        with self.assertRaises(subprocess.CalledProcessError):
            guest._owned(self.c, self.sane / "test.conf", "replacement\n")
        self.assertEqual(target.read_bytes(), b"untouched\n")
        self.assertEqual(target.stat().st_uid, 0)

    def test_cleanup_rejects_parent_symlink_without_unlinking_root_file(self):
        protected = self.root / "root-directory"
        protected.mkdir()
        target = protected / "dll.conf"
        target.write_bytes(b"root-owned original\n")
        self.c.user(["rmdir", str(self.sane)])
        self.c.user(["ln", "-s", str(protected), str(self.sane)])
        with self.assertRaises(RuntimeError):
            guest._cleanup(self.c)
        self.assertEqual(target.read_bytes(), b"root-owned original\n")
        self.assertEqual(target.stat().st_uid, 0)
        self.assertTrue(guest._state(self.c)["sane_owned"])
        self.assertFalse(guest._state(self.c)["restored"])

    def test_hardlinked_user_input_is_not_truncated(self):
        source = self.sane / "original"
        guest._owned(self.c, source, "original user bytes\n")
        self.c.user(["ln", str(source), str(self.sane / "test.conf")])
        with self.assertRaises(subprocess.CalledProcessError):
            guest._owned(self.c, self.sane / "test.conf", "replacement\n")
        self.assertEqual(source.read_text(), "original user bytes\n")

    def test_user_receipt_deletion_cannot_clear_authoritative_service_effect(self):
        self.state["audio_stopped"] = True
        self.state["audio_before"] = [
            {"Id": unit, "ActiveState": "active", "UnitFileState": "enabled"}
            for unit in guest.AUDIO_UNITS]
        guest._save(self.c, self.state)
        forged = self.c.fixture / "media/control-state.json"
        guest._owned(self.c, forged, '{"audio_stopped":false,"restored":true}')
        self.c.user(["rm", "-r", str(self.c.fixture)])
        with self.assertRaises(subprocess.CalledProcessError):
            self.c.user(["python3", "-c",
                         "import pathlib,sys; pathlib.Path(sys.argv[1]).write_text('{}')",
                         str(self.control)])
        self.assertTrue(guest._state(self.c)["audio_stopped"])
        self.assertFalse(guest._state(self.c)["restored"])

    def test_cleanup_uses_authority_when_entire_user_fixture_is_deleted(self):
        for name in guest.SCANNER_FILES:
            guest._owned(self.c, self.sane / name, "control\n")
        self.c.user(["rm", "-r", str(self.c.fixture)])
        self.assertEqual(guest._cleanup(self.c)["status"], "restored")
        for name in guest.SCANNER_FILES:
            self.assertFalse((self.sane / name).exists())
        self.assertFalse(guest._state(self.c)["sane_owned"])

    def test_missing_or_malformed_authority_is_not_a_restored_default(self):
        self.control.unlink()
        with self.assertRaises(FileNotFoundError):
            guest._state(self.c)
        for alteration in (
                {"audio_stopped": "false"},
                {"vivid_owned": True},
                {"index_stopped": True, "index_unit": "../other.service"},
                {"permission": {"entry_exists": False, "all_permissions": {}}},
                {"restored": True}):
            with self.subTest(alteration=alteration):
                guest._save(self.c, dict(self.state, **alteration))
                with self.assertRaises(RuntimeError):
                    guest._cleanup(self.c)

    def test_control_envelope_rejects_wrong_run_boot_user_and_permissions(self):
        for key, wrong in (("nonce", "f" * 32), ("boot_id", "other-boot"),
                           ("uid", self.c.uid + 1)):
            with self.subTest(key=key):
                guest._save(self.c, self.state)
                envelope = json.loads(self.control.read_text())
                envelope[key] = wrong
                self.control.write_text(json.dumps(envelope))
                with self.assertRaises(RuntimeError):
                    guest._cleanup(self.c)
        guest._save(self.c, self.state)
        self.control.chmod(0o644)
        with self.assertRaises(RuntimeError):
            guest._cleanup(self.c)


class AudioOutage(unittest.TestCase):
    """Run 51756905775: with only pipewire-pulse stopped, Decibels kept playing
    through ALSA on the still-running PipeWire."""

    def context(self, pipewire_up=False):
        calls = []

        def user(args, check=True, timeout=None):
            calls.append(args)
            code = 0 if args[0] == "systemctl" or (args[0] == "pw-dump" and pipewire_up) else 1
            return SimpleNamespace(returncode=code, stdout="[]", stderr="refused")
        return SimpleNamespace(user=user, uid=os.getuid()), calls

    def observe(self, c, devices):
        stat = Path("/proc/self/stat").read_text().rsplit(")", 1)[1].split()
        with mock.patch.object(guest, "_state", return_value={"audio_stopped": True}), \
                mock.patch.object(guest, "_playback_devices", side_effect=devices), \
                mock.patch.object(guest.time, "sleep"), \
                mock.patch.object(guest.time, "monotonic", side_effect=itertools.count(step=2)):
            return guest._audio_service_observe(
                c, {"app": "org.gnome.Decibels", "pid": os.getpid(), "start_ticks": stat[19]})

    def test_the_outage_stops_the_whole_audio_stack(self):
        c, calls = self.context()
        state = {"audio_stopped": False}
        with mock.patch.object(guest, "_state", return_value=state), \
                mock.patch.object(guest, "_save"), \
                mock.patch.object(guest, "_unit_states", return_value=[]), \
                mock.patch.object(guest, "_service_process", return_value={}):
            guest._audio_service(c, "stop")
        stopped = next(args for args in calls if args[:3] == ["systemctl", "--user", "stop"])
        self.assertTrue({"pipewire.socket", "pipewire.service", "wireplumber.service",
                         "pipewire-pulse.socket", "pipewire-pulse.service"} <= set(stopped))

    def test_no_output_needs_no_graph_and_no_open_playback_device(self):
        c, _ = self.context()
        released = self.observe(c, [["/dev/snd/pcmC0D0p"], []])
        self.assertTrue(released["no_running_original_audio_stream"])
        held = self.observe(c, lambda pid: ["/dev/snd/pcmC0D0p"])
        self.assertFalse(held["no_running_original_audio_stream"])
        self.assertEqual(held["open_playback_devices"], ["/dev/snd/pcmC0D0p"])

    def test_a_reachable_pipewire_is_not_an_outage(self):
        c, _ = self.context(pipewire_up=True)
        with self.assertRaisesRegex(RuntimeError, "PipeWire outage"):
            self.observe(c, lambda pid: [])

    def test_only_playback_devices_count(self):
        with tempfile.TemporaryDirectory() as tmp:
            fds = Path(tmp) / "7" / "fd"
            fds.mkdir(parents=True)
            for number, target in enumerate(("/dev/snd/pcmC0D0p", "/dev/snd/pcmC0D0c",
                                             "/dev/snd/controlC0", "/dev/null")):
                (fds / str(number)).symlink_to(target)
            self.assertEqual(guest._playback_devices(7, Path(tmp)), ["/dev/snd/pcmC0D0p"])


@unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "needs ffmpeg and ffprobe")
class VideoControlEncodes(unittest.TestCase):
    """The guest's exact ffmpeg command produces the VP8/Vorbis control."""

    def test_prepare_video_encodes_an_opaque_vp8_control(self):
        # Run 45936499585: the overlay negotiated yuva420p, libvpx refused
        # alpha with auto_alt_ref and ffmpeg exited 234 before any packet.
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            (home / "media").mkdir()
            state = {"schema": 1, "music_dir": str(home / "Music/Tuna-core-n"),
                     "pictures": str(home / "Pictures/Camera"), "old_photos": [], "permission": None,
                     **{key: False for key in ("vivid_owned", "vivid_bound", "audio_stopped",
                                               "index_stopped", "camera_stopped", "permission_owned",
                                               "restored")},
                     "sane_owned": True}

            def user(args, timeout, check=True):
                # Two seconds of the same graph instead of 180 keeps this fast.
                args = [arg.replace("d=180", "d=2") for arg in args]
                return subprocess.run(args, capture_output=True, text=True, check=check, timeout=timeout)

            c = mock.Mock(home=home, nonce="n", path=lambda rel: home / rel,
                          read_control=lambda name: state, user=user)
            result = guest._prepare_video(c)
            video = result["video"]
            formats = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v",
                                      "-show_entries", "stream=pix_fmt", "-of", "csv=p=0", video],
                                     capture_output=True, text=True, check=True).stdout.split()
        self.assertEqual({s["codec_name"] for s in result["encoded_metadata"]["streams"]}, {"vp8", "vorbis"})
        self.assertEqual(formats, ["yuv420p"])


class TypedEntryControls(unittest.TestCase):
    """_write_entry waits for the typed text; text that never arrives fails."""

    class Desktop:
        def __init__(self, texts):
            self.texts = list(texts)

        def tree(self, actor):
            text = self.texts.pop(0) if len(self.texts) > 1 else self.texts[0]
            return {"nodes": [{"name": "", "role": "entry", "path": [0, 1], "showing": True,
                               "editable": True, "sensitive": True, "focused": True, "text": text}]}

        def click_path(self, actor, path):
            pass

        def keys(self, *keys):
            pass

        def type_ascii(self, text):
            pass

        def await_state(self, label, read, predicate, timeout=10):
            for _ in range(10):
                observed = read()
                if predicate(observed):
                    return observed
            raise TimeoutError("actual readiness absolute deadline expired: " + label)

    def test_text_arriving_after_the_last_key_is_awaited(self):
        # Run 46166901130: Music's search read "Tuna Media Contro" first.
        d = self.Desktop(["", "Tuna Media Contro", "Tuna Media Control"])
        self.assertEqual(core_apps_media._write_entry(d, {}, "Tuna Media Control")["text"],
                         "Tuna Media Control")

    def test_lost_keys_still_fail(self):
        d = self.Desktop(["", "Tuna Media Contro"])
        with self.assertRaisesRegex(TimeoutError, "media-exact-focused-edit"):
            core_apps_media._write_entry(d, {}, "Tuna Media Control")


class ShowtimeSeekControls(unittest.TestCase):
    """_seek credits the play between the baseline read and the press."""

    class Player:
        """A clip playing at 1x on a fake clock; each press takes `press_s`."""

        def __init__(self, position_s, jump_s, press_s=3.0):
            self.now, self.position, self.jump, self.press_s = 0.0, position_s, jump_s, press_s

        def clock(self):
            return self.now

        def advance(self, seconds):
            self.now += seconds
            self.position += seconds

        def read(self):
            self.advance(.2)
            return {"position_us": round(self.position * 1e6)}

        def tree(self, actor):
            return {"nodes": [{"name": name, "role": "button", "path": [0, index], "showing": True,
                               "sensitive": True}
                              for index, name in enumerate(("Go Back 10 Seconds", "Go Forward 10 Seconds"))]}

        def keys(self, *keys):
            pass

        def press(self, actor, name, role=None):
            self.advance(self.press_s)
            self.position += self.jump

        def await_state(self, label, read, predicate, timeout=10):
            for _ in range(10):
                observed = read()
                if predicate(observed):
                    return observed
            raise TimeoutError("actual readiness absolute deadline expired: " + label)

    def seek(self, player, button, direction):
        with mock.patch.object(core_apps_media.time, "monotonic", player.clock):
            return core_apps_media._seek(player, {}, player.read, "seek", button, direction)

    def test_seek_back_after_a_slow_press_is_seen(self):
        # Run 46302219572: 171.09 s read, the press about 3 s later, 164.35 s.
        landed = self.seek(self.Player(171.09, -10), "Go Back 10 Seconds", -1)
        self.assertLess(landed["position_us"], 171_090_000)

    def test_playback_without_seek_back_fails(self):
        with self.assertRaisesRegex(TimeoutError, "seek"):
            self.seek(self.Player(171.09, 0), "Go Back 10 Seconds", -1)

    def test_short_skip_back_is_not_a_ten_second_seek(self):
        with self.assertRaisesRegex(TimeoutError, "seek"):
            self.seek(self.Player(171.09, -2), "Go Back 10 Seconds", -1)

    def test_seek_forward_is_seen(self):
        self.seek(self.Player(60, 10), "Go Forward 10 Seconds", 1)

    def test_playback_alone_is_no_seek_forward(self):
        # Ten seconds of play also moves the clip 9 s on.
        with self.assertRaisesRegex(TimeoutError, "seek"):
            self.seek(self.Player(60, 0, press_s=10), "Go Forward 10 Seconds", 1)


class TransportButtonControls(unittest.TestCase):
    """Run 51399409689: Showtime's Pause was looked for once, after its
    auto-hiding controls had probably gone."""

    class Player:
        """`shown[n]` is how many buttons of the name exist after n Tabs."""

        def __init__(self, *shown):
            self.shown, self.tabs, self.pressed = shown, 0, []

        def keys(self, *keys):
            assert keys == ("tab",)
            self.tabs += 1

        def tree(self, actor):
            count = self.shown[min(self.tabs, len(self.shown) - 1)]
            return {"nodes": [{"name": "Pause", "role": "button", "path": [0, index], "showing": True,
                               "sensitive": True} for index in range(count)]}

        def press(self, actor, name, role=None):
            self.pressed.append(name)

        def press_observed(self, actor, tree, node):
            assert node in tree["nodes"]
            self.pressed.append(node["name"])

        def await_state(self, label, read, predicate, timeout=10):
            assert timeout == (10 if label.startswith("showtime-revealed-") else 30)
            for _ in range(3):
                observed = read()
                if predicate(observed):
                    return observed
            expired = TimeoutError("actual readiness absolute deadline expired: " + label)
            expired.last_observation = observed
            raise expired

    def test_a_hidden_button_is_revealed_and_pressed_once(self):
        for shown, tabs in (((0, 1), 1), ((0, 0, 1), 2)):
            d = self.Player(*shown)
            with self.subTest(shown), mock.patch.object(core_apps_media, "_monitor", return_value={}), \
                    mock.patch.object(core_apps_media, "_video", side_effect=RuntimeError("stop")), \
                    self.assertRaisesRegex(RuntimeError, r"\('Play',\)"):
                # The whole probe: Pause is revealed; Play, absent here, still fails.
                core_apps_media._playback_probe(d, {}, "showtime-x", video=True)
            self.assertEqual(d.pressed, ["Pause"])
            self.assertEqual(d.tabs, tabs + 2)

    def test_a_button_that_never_appears_or_is_ambiguous_is_not_pressed(self):
        for count in (0, 2):
            d = self.Player(count)
            with self.subTest(count), self.assertRaises(RuntimeError) as caught:
                core_apps_media._showtime_button(d, {}, "Pause")
            self.assertEqual(str(caught.exception),
                             f"no unique real native action: ('Pause',); matches: {count}")
            self.assertEqual(caught.exception.last_observation, d.tree({}))
            self.assertEqual((d.pressed, d.tabs), ([], 2))

    def test_other_apps_look_once_and_report_what_they_saw(self):
        for count in (0, 2):
            d = self.Player(count)
            with self.subTest(count), self.assertRaises(RuntimeError) as caught:
                core_apps_media._playback_probe(d, {}, "decibels-x")
            self.assertEqual(str(caught.exception),
                             f"no unique real native action: ('Pause',); matches: {count}")
            self.assertEqual(caught.exception.last_observation, d.tree({}))
            self.assertEqual((d.pressed, d.tabs), ([], 0))

    def test_an_alerts_close_is_told_from_the_windows(self):
        def node(role, name, *path):
            return {"role": role, "name": name, "path": list(path), "showing": True, "sensitive": True}
        window = [node("frame", "Document Scanner", 0), node("button", "Close", 0, 1)]
        alert = [node("alert", "Failed to scan", 0, 2), node("button", "Close", 0, 2, 0)]
        d = mock.Mock()
        d.tree.return_value = {"nodes": window + alert}
        core_apps_media._alert_button(d, {}, "Close")
        d.press_observed.assert_called_once_with({}, d.tree.return_value, alert[1])
        d.press_observed.reset_mock()
        d.tree.return_value = {"nodes": window}
        with self.assertRaises(RuntimeError):
            core_apps_media._alert_button(d, {}, "Close")
        d.press_observed.assert_not_called()

    def test_only_showtimes_default_consumer_reveals(self):
        for name, tabs in (("org.gnome.Showtime", 2), ("org.gnome.Decibels", 0)):
            d = self.Player(1)
            actor = {"id": name, "pid": 1, "window_id": 1}
            d.start = lambda *a, actor=actor: actor
            d.open_default = lambda source, actor=actor: {"actor": actor, "default_handler": actor["id"] + ".desktop"}
            d.close = lambda target: None
            with self.subTest(name), mock.patch.object(core_apps_media, "_monitor", return_value={}):
                core_apps_media._default_consumer(d, "tone.ogg", "x", name, "x")
            self.assertEqual((d.pressed, d.tabs), (["Pause"], tabs))


class SongRowControls(unittest.TestCase):
    """Run 46173659269: the search entry's own text is not a result row."""

    ENTRY = {"name": "", "role": "entry", "text": core_apps_media.TITLE, "showing": True,
             "path": [0, 1], "ancestors": [{"role": "panel"}]}
    ROW = {"name": core_apps_media.TITLE, "role": "label", "showing": True,
           "path": [0, 2, 0], "ancestors": [{"role": "panel"}, {"role": "list item"}]}

    def test_search_text_alone_is_no_row(self):
        self.assertEqual(core_apps_media._song_rows({"nodes": [self.ENTRY]}), [])

    def test_listed_song_is_the_row(self):
        self.assertEqual(core_apps_media._song_rows({"nodes": [self.ENTRY, self.ROW]}), [self.ROW])


class MonitorPayloadControls(unittest.TestCase):
    def tone(self, *frequencies):
        return [round(32767 * .18 * sum(math.sin(2 * math.pi * f * i / 48000)
                                       for f in frequencies)) for i in range(48000)]

    def test_both_encoded_frequencies_are_required(self):
        measured = guest.audio_metrics(self.tone(997, 1499), 48000)
        self.assertTrue(measured["matches_tones"])
        self.assertFalse(measured["silence"])
        for frequencies in ((997,), (1499,), (613, 2203), (440,)):
            with self.subTest(frequencies=frequencies):
                self.assertFalse(guest.audio_metrics(self.tone(*frequencies), 48000)["matches_tones"])

    def test_pause_is_silence_not_an_unrelated_sound(self):
        self.assertTrue(guest.audio_metrics([0] * 48000, 48000)["silence"])
        self.assertFalse(guest.audio_metrics(self.tone(440), 48000)["silence"])
        with self.assertRaises(RuntimeError):
            guest.audio_metrics([0] * 100, 48000)


class ShowtimeClipEndControls(unittest.TestCase):
    """Runs 51920681093, 51919576076, 51909605761: a crosscut probe started
    near the end of the 3:00 fixture, which ran out under its presses and
    captures."""

    class Player:
        """A 3:00 clip on a fake clock; at its end Showtime pauses at 0:00."""

        def __init__(self, starts):
            self.starts, self.now, self.position, self.playing = starts, 0.0, 0.0, True
            self.nonce, self.fixture, self.labels = "n", "/fixture", []
            self.opens = 0

        def clock(self):
            return self.now

        def advance(self, seconds):
            self.now += seconds
            if self.playing:
                self.position += seconds
                if self.position >= 180:
                    self.position, self.playing = 0.0, False

        def tree(self, actor):
            names = ("Go Back 10 Seconds", "Go Forward 10 Seconds", "Pause" if self.playing else "Play")
            return {"nodes": [{"name": name, "role": "button", "path": [0, index], "showing": True,
                               "sensitive": True} for index, name in enumerate(names)]}

        def keys(self, *keys):
            pass

        def press(self, actor, name, role=None):
            self.advance(1)
            if name.startswith("Go "):
                step = -10 if name.startswith("Go Back") else 10
                self.position = max(0.0, self.position + step)
            else:
                self.playing = name == "Play"

        def press_observed(self, actor, tree, node):
            self.press(actor, node["name"])

        def guest(self, domain, operation, **arguments):
            if operation == "showtime-position":
                self.advance(.5)
                return {"position_us": round(self.position * 1e6)}
            assert operation == "monitor"
            self.labels.append(arguments["label"])
            self.advance(3)
            return {"matches_tones": self.playing, "silence": not self.playing,
                    "rms": .18 if self.playing else 0.0, "tone_amplitudes": {},
                    "active_sink_inputs": [{}] if self.playing else []}

        def await_state(self, label, read, predicate, timeout=10):
            observed = read()
            if predicate(observed):
                return observed
            raise TimeoutError("actual readiness absolute deadline expired: " + label)

        def start(self, *args):
            return {"id": "org.gnome.Showtime", "pid": 1, "start_ticks": 1}

        def open_file(self, *args, **kwargs):
            # Only a window's first source plays by itself.
            self.opens += 1
            self.playing = self.opens == 1

        def observe(self, *args):
            return {}

        def crosscut(self, actor, probe, restart_probe=None):
            for phase, start in self.starts:
                self.position, self.playing = start % 180, start < 180
                probe(actor, phase)
            self.playing = True  # for the retirement Pause after the crosscut
            return {}

        def result(self, *args, **kwargs):
            return "done"

    def run_probes(self, *starts):
        d = self.Player(starts)
        video = lambda d, actor, label: core_apps_media._monitor(d, actor, label + "-sound", True)
        with mock.patch.object(core_apps_media.time, "monotonic", d.clock), \
                mock.patch.object(core_apps_media, "_default_consumer", return_value={}), \
                mock.patch.object(core_apps_media, "_audio_service_cycle",
                                  side_effect=lambda d, actor, *a: (actor, {})), \
                mock.patch.object(core_apps_media, "_codec_negative", return_value={}), \
                mock.patch.object(core_apps_media, "_chooser_ime", return_value={}), \
                mock.patch.object(core_apps_media, "_no_editable_interface", return_value={}), \
                mock.patch.object(core_apps_media, "_wait_text"), \
                mock.patch.object(core_apps_media, "_video", side_effect=video):
            core_apps_media._showtime(d, {"video": "v.webm", "video_control": {}})
        return d

    def test_a_probe_near_the_end_of_the_clip_still_plays_and_pauses(self):
        # Seconds into the clip when the failing probe's phase began.
        for phase, start in (("scale125", 172), ("scale125", 178), ("after-unlock", 175)):
            with self.subTest(phase=phase, start=start):
                d = self.run_probes((phase, start))
                self.assertIn("showtime-" + phase + "-sound", d.labels)

    def test_a_clip_that_already_ran_out_is_replayed(self):
        d = self.run_probes(("scale125", 180))
        self.assertIn("showtime-scale125-sound", d.labels)


class ShowtimeReopenedSourceControls(unittest.TestCase):
    """Run 52011199767 (`01322-failed-showtime-reopened-paused.json`): the
    window had played the fixture for 1:30 before the broken file replaced
    it, so reopening the fixture showed Showtime's Resume/Start Again choice
    over a "Pause" transport and never a "Play" button.

    Answering the choice only fades it out (showtime 50.1
    widgets/window.py _set_overlay_revealed), so its buttons stay in the
    accessibility tree (run 52674836701): the position tells a resume."""

    class Player(ShowtimeClipEndControls.Player):
        def __init__(self, starts, prompt=True):
            super().__init__(starts)
            self.prompt, self.prompts, self.pressed = prompt, False, []
            self.answered = False

        def tree(self, actor):
            observed = super().tree(actor)
            if self.prompts:
                observed["nodes"] += [{"name": name, "role": "button", "path": [1, index], "showing": True,
                                       "sensitive": True} for index, name in enumerate(("Resume", "Start Again"))]
            if self.prompts and not self.answered:
                if not any(n["name"] == "Pause" for n in observed["nodes"]):
                    observed["nodes"].append({"name": "Pause", "role": "button", "path": [0, 9],
                                              "showing": True, "sensitive": True})
                observed["nodes"] = [n for n in observed["nodes"] if n["name"] != "Play"]
            return observed

        def open_file(self, *args, **kwargs):
            super().open_file(*args, **kwargs)
            self.prompts = self.prompt and self.opens == 2
            self.answered = False

        def await_state(self, label, read, predicate, timeout=10):
            deadline = self.now + timeout
            while self.now < deadline:
                observed = read()
                if predicate(observed):
                    return observed
                self.advance(.5)
            raise TimeoutError("actual readiness absolute deadline expired: " + label)

        def press(self, actor, name, role=None):
            self.pressed.append(name)
            if name in ("Resume", "Start Again"):
                self.advance(1)
                self.answered = self.playing = True
            else:
                super().press(actor, name, role)

    def run_probes(self, *starts, prompt=True):
        d = self.Player(starts, prompt)
        with mock.patch.object(core_apps_media.time, "monotonic", d.clock), \
                mock.patch.object(core_apps_media, "_default_consumer", return_value={}), \
                mock.patch.object(core_apps_media, "_audio_service_cycle",
                                  side_effect=lambda d, actor, *a: (actor, {})), \
                mock.patch.object(core_apps_media, "_codec_negative", return_value={}), \
                mock.patch.object(core_apps_media, "_chooser_ime", return_value={}), \
                mock.patch.object(core_apps_media, "_no_editable_interface", return_value={}), \
                mock.patch.object(core_apps_media, "_wait_text"), \
                mock.patch.object(core_apps_media, "_video", return_value={}):
            core_apps_media._showtime(d, {"video": "v.webm", "video_control": {}})
        return d

    def test_the_resume_choice_is_answered_by_resuming_not_by_a_play_press(self):
        d = self.run_probes()
        self.assertEqual(d.pressed[:1], ["Resume"])
        self.assertNotIn("Play", d.pressed)
        self.assertNotIn("Start Again", d.pressed)

    def test_a_reopen_without_the_choice_still_presses_play(self):
        d = self.run_probes(prompt=False)
        self.assertEqual(d.pressed[:1], ["Play"])
        self.assertNotIn("Resume", d.pressed)

    def test_a_resumed_video_passes_with_the_faded_choice_still_in_the_tree(self):
        d = self.run_probes()
        self.assertTrue(core_apps_media._contains(d.tree(None), "Start Again"))
        self.assertGreaterEqual(d.position, 1)

    def test_a_resume_that_leaves_the_position_fails(self):
        d = self.Player((), True)
        d.press = lambda actor, name, role=None: d.pressed.append(name)
        d.open_file(None, None)
        d.open_file(None, None)
        with self.assertRaisesRegex(TimeoutError, "showtime-resumed"):
            core_apps_media._showtime_reopened(d, {"pid": 1, "start_ticks": 1})


class MonitorVerdictControls(unittest.TestCase):
    def monitor(self, playing, heard):
        row = {"matches_tones": heard, "silence": not heard, "rms": .18 if heard else 0.0,
               "tone_amplitudes": {"997": .18 if heard else 0.0}, "signal_to_control": 2000.0 if heard else 0.0,
               "active_sink_inputs": [{}] if heard else [], "monitor": {"description": "x" * 4000}}
        d = SimpleNamespace(guest=lambda *a, **k: row)
        return core_apps_media._monitor(d, {"id": "a", "pid": 1, "start_ticks": 1}, "showtime-scale125-sound", playing)

    def test_wrong_output_fails_with_the_measurement_first(self):
        for playing, expected, rms in ((True, "tones", "0.0"), (False, "silence", "0.18")):
            with self.subTest(expected=expected), self.assertRaises(RuntimeError) as caught:
                self.monitor(playing, not playing)
            head = str(caught.exception)[:250]
            for part in ("showtime-scale125-sound", "expected " + expected, "rms=" + rms, "'997': "):
                self.assertIn(part, head)


class SaneRasterControls(unittest.TestCase):
    def raster(self):
        # Independently build the driver's six horizontal channel bands from
        # 4x4 cells and 1px gray separators, then repeat the 30px vertical tile.
        tile = Image.new("RGB", (300, 30), (85, 85, 85))
        draw = ImageDraw.Draw(tile)
        for band in range(6):
            for column in range(60):
                value = column if band % 2 == 0 else 255 - column
                rgb = [0, 0, 0]
                rgb[band // 2] = value
                draw.rectangle((column * 5 + 1, band * 5 + 1,
                                column * 5 + 4, band * 5 + 4), fill=tuple(rgb))
        result = Image.new("RGB", (300, 300))
        for y in range(0, 300, 30):
            result.paste(tile, (0, y))
        return result

    def test_exact_driver_cells_not_just_color_or_nonempty(self):
        raster = self.raster()
        self.assertEqual(guest.sane_pattern(raster)["mean_absolute_error"], 0)
        controls = [Image.new("RGB", raster.size, "white"),
                    Image.new("RGB", raster.size, "black"),
                    raster.transpose(Image.Transpose.FLIP_LEFT_RIGHT),
                    raster.transpose(Image.Transpose.FLIP_TOP_BOTTOM),
                    Image.merge("RGB", tuple(reversed(raster.split())))]
        for number, control in enumerate(controls):
            with self.subTest(control=number), self.assertRaises(RuntimeError):
                guest.sane_pattern(control)

    def test_every_export_pixel_and_exact_device_extent_are_checked(self):
        raster = self.raster()
        self.assertEqual(guest.sane_pattern(raster, expected_size=(300, 300))["samples"], 90000)
        for point in ((0, 0), (1, 1), (299, 299), (12, 14)):
            changed = raster.copy()
            old = changed.getpixel(point)
            changed.putpixel(point, ((old[0] + 1) % 256, old[1], old[2]))
            with self.subTest(point=point), self.assertRaises(RuntimeError):
                guest.sane_pattern(changed)
        with self.assertRaises(RuntimeError):
            guest.sane_pattern(raster.crop((0, 0, 295, 295)), expected_size=(300, 300))

    def test_lossy_pdf_tolerance_still_rejects_wrong_content(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "compressed.jpg"
            self.raster().save(path, quality=95, subsampling=0)
            with Image.open(path) as decoded:
                guest.sane_pattern(decoded, tolerance=18)
        with self.assertRaises(RuntimeError):
            guest.sane_pattern(Image.new("RGB", (300, 300), (85, 85, 85)), tolerance=22)


class RenderedPayloadControls(unittest.TestCase):
    colors = ((255,0,0), (0,255,0), (0,0,255), (255,255,0), (255,0,255), (0,255,255))

    def video(self, square_x=120, swap=False, square=True):
        result = Image.new("RGB", (900, 600), (30, 30, 30))
        draw = ImageDraw.Draw(result)
        colors = list(self.colors)
        if swap:
            colors[0], colors[2] = colors[2], colors[0]
        for index, color in enumerate(colors):
            draw.rectangle((100 + index * 108, 100, 207 + index * 108, 459), fill=color)
        if square:
            draw.rectangle((100 + square_x, 320, 147 + square_x, 367), fill="white")
        return result

    def test_rendered_square_location_and_ordered_bars(self):
        with tempfile.TemporaryDirectory() as directory:
            first, second = Path(directory) / "first.png", Path(directory) / "second.png"
            self.video(square_x=100).save(first)
            self.video(square_x=300).save(second)
            a, b = video_pixels(first), video_pixels(second)
            self.assertAlmostEqual(b["square_center"][0] - a["square_center"][0], 200, delta=3)
            with self.assertRaises(RuntimeError):
                video_pixels(first, bounds=[0, 0, 90, 90])
            with self.assertRaises(RuntimeError):
                video_pixels(first, bounds=[-1, 0, 900, 600])
            for kwargs in ({"swap": True}, {"square": False}):
                self.video(**kwargs).save(first)
                with self.subTest(kwargs=kwargs), self.assertRaises(RuntimeError):
                    video_pixels(first)

    def test_square_under_showtime_shade_is_found(self):
        # Showtime's .shade gradient dims the frame by alpha(black, 0.1-0.15)
        # while its controls show (run 46216224335: the square read 219-229).
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "shaded.png"
            self.video(square_x=100).point(lambda value: round(value * 0.86)).save(path)
            self.assertAlmostEqual(video_pixels(path)["square_center"][0], 224, delta=3)

    def test_camera_white_control_and_ordered_colorbars_are_distinct(self):
        palette = ((255,255,255), (255,255,0), (0,255,255), (0,255,0),
                   (255,0,255), (255,0,0), (0,0,255), (0,0,0))
        bars = Image.new("RGB", (640, 360))
        draw = ImageDraw.Draw(bars)
        for index, color in enumerate(palette):
            draw.rectangle((index * 80, 0, index * 80 + 79, 359), fill=color)
        guest.camera_pixels(bars, "bars")
        guest.camera_pixels(Image.new("RGB", bars.size, "white"), "white")
        with self.assertRaises(RuntimeError):
            guest.camera_pixels(bars, "white")
        with self.assertRaises(RuntimeError):
            guest.camera_pixels(Image.new("RGB", bars.size, "white"), "bars")
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "gallery.png"
            canvas = Image.new("RGB", (900, 600), (30, 30, 30))
            canvas.paste(bars, (100, 100))
            canvas.save(path)
            self.assertTrue(vivid_gallery_pixels(path)["matches"])
            self.assertFalse(vivid_gallery_pixels(path, bounds=[0, 0, 90, 90])["matches"])
            self.video().save(path)
            self.assertFalse(vivid_gallery_pixels(path)["matches"])


# Run 46309595052's Snapshot core: two rasterizer threads faulted in JIT code
# reading the Cr plane of a 1920x1080 YU12 buffer whose mapping had ended
# right below 0x7f418aa00000.
SNAPSHOT_CORE = {
    "signal": {"signo": 11, "code": 1, "addr": "0x7f418a980d3f",
               "mapping": {"unmapped": True, "below_end": "0x5593e099c000", "above_start": "0x7f418aa00000"}},
    "faulting_thread": 47232,
    "registers": {"rip": {"value": "0x7f419c002530", "mapping": {
        "anonymous": "0x7f419c001000", "size": 12288, "perm": "rx", "dumped": True, "at": "0x1530"}}},
}
SNAPSHOT_COREDUMP = """Process 47210 (snapshot) of user 1000 dumped core.

Stack trace of thread 47232:
#0  0x00007f419c002530 n/a (n/a + 0x0)
#1  0x00007f41ad25a99d n/a (libgallium-26.3.1-arch1.3.so + 0x98f99d)

Stack trace of thread 47210:
#0  0x00007f41cf8908f2 n/a (libc.so.6 + 0xa08f2)
#3  0x00007f41aceffdce n/a (libgallium-26.3.1-arch1.3.so + 0x634dce)
#22 0x00007f41d0d86125 gdk_texture_downloader_download_into (libgtk-4.so.1 + 0x587125)
"""
VIVID_FORMAT = """Format Video Capture:
\tWidth/Height      : 1920/1080
\tPixel Format      : 'YU12' (Planar YUV 4:2:0)
\tField             : None
\tBytes per Line    : 1920
\tSize Image        : 3110400
"""


class SnapshotLlvmpipeCrash(unittest.TestCase):
    """The one Mesa llvmpipe dma-buf use-after-unmap a camera leg records."""

    def guest_record(self, core=SNAPSHOT_CORE):
        class Context:
            uid = 1000
            owner = mock.Mock(pw_uid=1000)
            def command(self, argv, check=True, **kwargs):
                if argv[:2] == ["v4l2-ctl", "--device"]:
                    return mock.Mock(stdout=VIVID_FORMAT, returncode=0)
                if "list" in argv:
                    return mock.Mock(stdout=json.dumps([{"pid": 47210, "uid": 1000, "corefile": "present"}]))
                Path(argv[-1].split("=", 1)[1]).write_bytes(b"core")
                return mock.Mock(stdout="", returncode=0)
        native = mock.Mock(crash_journal=lambda c, pid: {
            "pid": pid, "exe": "/usr/bin/snapshot", "signal": 11,
            "coredump_message": SNAPSHOT_COREDUMP, "app_messages": []})
        with tempfile.TemporaryDirectory() as root:
            def scoped(path):
                return Path(root) / (Path(path).name if str(path).startswith("/var/tmp/") else "absent")
            with mock.patch.dict(sys.modules, {"native": native}), \
                    mock.patch.object(guest, "_core_report", return_value=core), \
                    mock.patch.object(guest, "Path", side_effect=scoped):
                return guest._camera_crash(Context(), {"pid": 47210, "start_ticks": 152917})

    def test_the_fault_lies_in_the_unmapped_buffers_cr_plane(self):
        self.assertEqual(self.guest_record()["unmapped_buffer_plane"],
                         {"plane": "Cr", "buffer_offset": 0x278D3F, "plane_offset": 0x278D00})

    def test_a_fault_outside_any_camera_buffer_has_no_plane(self):
        core = json.loads(json.dumps(SNAPSHOT_CORE))
        core["signal"]["addr"] = "0x7f418a600000"
        self.assertIsNone(self.guest_record(core)["unmapped_buffer_plane"])

    def desktop(self, record, outcomes):
        """A desktop whose Snapshot runs end per `outcomes`; a crashed run departs."""
        calls = []
        class Desktop:
            def guest(self, domain, operation, **arguments):
                calls.append(operation)
                if operation == "departed":
                    return {"original_process_departed": arguments["actor"]["crashed"]}
                return record
            def await_state(self, label, read, predicate, timeout=10):
                value = read()
                if not predicate(value):
                    raise TimeoutError(label)
                return value
            def start(self, app_id, search_name):
                calls.append("start")
                return {"pid": 2, "start_ticks": 3, "crashed": False}
        def run(actor, relaunched):
            outcome = outcomes.pop(0)
            if outcome:
                actor["crashed"] = outcome == "crash"
                raise TimeoutError("tree reads failed")
            return {"relaunched": relaunched}
        return Desktop(), run, calls

    def matching(self):
        return {"ready": True, "journal": {"pid": 47210, "exe": "/usr/bin/snapshot", "signal": 11,
                                            "coredump_message": SNAPSHOT_COREDUMP},
                "core": SNAPSHOT_CORE, "faulting_rip_mapping": SNAPSHOT_CORE["registers"]["rip"]["mapping"],
                "unmapped_buffer_plane": {"plane": "Cr", "buffer_offset": 0x278D3F, "plane_offset": 0x278D00}}

    def snapshot(self):
        return [{"pid": 47210, "start_ticks": 1, "crashed": False}]

    def test_one_matching_crash_relaunches_once(self):
        d, run, calls = self.desktop(self.matching(), ["crash", None])
        guard, live = {"crashes": []}, self.snapshot()
        self.assertEqual(core_apps_media._streaming(d, guard, live, run), {"relaunched": True})
        self.assertEqual(calls, ["departed", "camera-crash", "start"])
        self.assertEqual(live[0]["pid"], 2)
        self.assertEqual(len(guard["crashes"]), 1)

    def test_crashes_in_separate_steps_each_relaunch(self):
        guard = {"crashes": []}
        for pid in (47210, 47211):
            record = self.matching()
            record["journal"]["pid"] = pid
            record["journal"]["coredump_message"] = SNAPSHOT_COREDUMP.replace("47210", str(pid))
            d, run, _ = self.desktop(record, ["crash", None])
            live = [{"pid": pid, "start_ticks": 1, "crashed": False}]
            self.assertEqual(core_apps_media._streaming(d, guard, live, run), {"relaunched": True})
        self.assertEqual(len(guard["crashes"]), 2)

    def test_the_relaunched_step_is_not_relaunched_again(self):
        d, run, calls = self.desktop(self.matching(), ["crash", "crash"])
        with self.assertRaises(TimeoutError):
            core_apps_media._streaming(d, {"crashes": []}, self.snapshot(), run)
        self.assertEqual(calls.count("start"), 1)

    def test_a_crash_past_the_leg_cap_fails(self):
        d, run, _ = self.desktop(self.matching(), ["crash"])
        spent = [{"journal": {"pid": n}} for n in range(core_apps_media.MAX_LLVMPIPE_CRASHES)]
        with self.assertRaisesRegex(RuntimeError, "again"):
            core_apps_media._streaming(d, {"crashes": spent}, self.snapshot(), run)

    def test_an_already_recorded_core_fails(self):
        d, run, _ = self.desktop(self.matching(), ["crash"])
        with self.assertRaisesRegex(RuntimeError, "again"):
            core_apps_media._streaming(d, {"crashes": [{"journal": {"pid": 47210}}]},
                                       self.snapshot(), run)

    def test_a_failure_without_a_crash_is_not_relaunched(self):
        d, run, calls = self.desktop(self.matching(), ["fail"])
        with self.assertRaises(TimeoutError):
            core_apps_media._streaming(d, {"crashes": []}, self.snapshot(), run)
        self.assertNotIn("start", calls)

    def test_a_different_crash_fails(self):
        for change in ({"unmapped_buffer_plane": None},
                       {"faulting_rip_mapping": {"path": "/usr/lib/libgtk-4.so.1", "offset": "0x10"}},
                       {"journal": {"exe": "/usr/bin/snapshot", "signal": 6, "coredump_message": SNAPSHOT_COREDUMP}},
                       {"journal": {"exe": "/usr/bin/snapshot", "signal": 11,
                                    "coredump_message": SNAPSHOT_COREDUMP.replace("gdk_texture_downloader", "gsk")}}):
            d, run, _ = self.desktop(dict(self.matching(), **change), ["crash"])
            with self.subTest(change=change), self.assertRaisesRegex(RuntimeError, "not the recorded"):
                core_apps_media._streaming(d, {"crashes": []}, self.snapshot(), run)

    def no_backtrace(self, **overrides):
        """Run 48944140730: the journal carried no coredump backtrace text,
        only ANOM_ABEND lines naming llvmpipe threads, while the core's own
        structured evidence matched the recorded crash."""
        record = self.matching()
        record["journal"] = {"exe": "/usr/bin/snapshot", "signal": 11, "coredump_message": "",
                             "app_messages": ['ANOM_ABEND auid=1000 uid=1000 gid=1000 ses=3 pid=45842 '
                                              'comm="llvmpipe-1" exe="/usr/bin/snapshot" sig=11 res=1']}
        record["core"] = dict(SNAPSHOT_CORE, stack_qwords=[
            {"value": "0x7f419c002600",
             "mapping": SNAPSHOT_CORE["registers"]["rip"]["mapping"]}])
        record.update(overrides)
        return record

    def test_no_backtrace_text_still_matches_on_core_evidence(self):
        d, run, calls = self.desktop(self.no_backtrace(), ["crash", None])
        self.assertEqual(core_apps_media._streaming(d, {"crashes": []}, self.snapshot(), run),
                         {"relaunched": True})
        self.assertIn("start", calls)

    def test_no_backtrace_text_without_llvmpipe_thread_fails(self):
        record = self.no_backtrace()
        record["journal"]["app_messages"] = []
        d, run, _ = self.desktop(record, ["crash"])
        with self.assertRaisesRegex(RuntimeError, "not the recorded"):
            core_apps_media._streaming(d, {"crashes": []}, self.snapshot(), run)

    def test_no_backtrace_text_with_stack_top_elsewhere_fails(self):
        record = self.no_backtrace()
        record["core"]["stack_qwords"] = [
            {"value": "0x7f41ad25a99d",
             "mapping": {"path": "/usr/lib/libgallium.so", "offset": "0x10"}}]
        d, run, _ = self.desktop(record, ["crash"])
        with self.assertRaisesRegex(RuntimeError, "not the recorded"):
            core_apps_media._streaming(d, {"crashes": []}, self.snapshot(), run)


class CrashJournalRecord(unittest.TestCase):
    """crash_journal hands the caller the crash's backtrace-bearing record."""

    @staticmethod
    def context(dumped, worker=(), own=()):
        class Context:
            uid = 1000

            def command(self, argv, check=True):
                if argv[-1].startswith("COREDUMP_PID="):
                    entries = dumped
                elif argv[-1] == "_COMM=coredump-worker":
                    entries = worker
                elif argv[-1].startswith("_PID="):
                    entries = own
                else:
                    entries = ()
                stdout = "".join(json.dumps(entry) + "\n" for entry in entries)
                return mock.Mock(returncode=0, stdout=stdout, stderr="")

        return Context()

    @staticmethod
    def entry(message):
        return {"COREDUMP_UID": "1000", "COREDUMP_EXE": "/usr/bin/snapshot",
                "COREDUMP_SIGNAL": "11", "MESSAGE": message}

    def test_the_backtrace_record_wins_over_a_later_empty_one(self):
        # Run 47981407963: the last COREDUMP_PID record's message was
        # empty, so the exact-signature check rejected the recorded
        # llvmpipe crash on a text another record of it held.
        record = native_guest.crash_journal(
            self.context([self.entry(SNAPSHOT_COREDUMP), self.entry("")]), 47210)
        self.assertIn("Stack trace of thread", record["coredump_message"])

    def test_the_backtrace_record_wins_over_an_earlier_empty_one(self):
        record = native_guest.crash_journal(
            self.context([self.entry(""), self.entry(SNAPSHOT_COREDUMP)]), 47210)
        self.assertIn("Stack trace of thread", record["coredump_message"])

    def test_repeated_warnings_do_not_push_out_the_crashed_threads(self):
        # Run 52735604201: 40 assertion lines followed the audit record.
        abend = 'ANOM_ABEND auid=1000 uid=1000 pid=47210 comm="llvmpipe-0" sig=11 res=1'
        own = [{"_UID": "1000", "MESSAGE": message} for message in [abend] + ["assertion failed"] * 45]
        messages = native_guest.crash_journal(
            self.context([self.entry("")], own=own), 47210)["app_messages"]
        self.assertEqual(messages, ["assertion failed"] * 40 + [abend])

    def test_no_backtrace_anywhere_keeps_the_last_record(self):
        record = native_guest.crash_journal(self.context([self.entry("")]), 47210)
        self.assertEqual(record["coredump_message"], "")
        self.assertEqual(record["exe"], "/usr/bin/snapshot")

    def test_the_worker_entry_supplies_the_backtrace_the_structured_records_lack(self):
        # Run 48211350771: on the image's systemd the coredump worker
        # logs the "dumped core" message as its own entry, outside the
        # COREDUMP_PID match, and every structured record's message is
        # empty; the preference above then has nothing to prefer and
        # the exact-signature check rejects the recorded crash again.
        worker = [{"MESSAGE": SNAPSHOT_COREDUMP}]
        record = native_guest.crash_journal(
            self.context([self.entry(""), self.entry("")], worker), 47210)
        self.assertIn("Stack trace of thread", record["coredump_message"])
        self.assertEqual(record["exe"], "/usr/bin/snapshot")
        self.assertEqual(record["signal"], 11)

    def test_a_worker_entry_for_another_crash_is_not_adopted(self):
        worker = [{"MESSAGE": SNAPSHOT_COREDUMP.replace("Process 47210 (", "Process 9999 (")}]
        record = native_guest.crash_journal(
            self.context([self.entry("")], worker), 47210)
        self.assertEqual(record["coredump_message"], "")

    def test_a_structured_backtrace_still_wins_over_the_worker_entry(self):
        worker = [{"MESSAGE": SNAPSHOT_COREDUMP.replace("47232", "11111")}]
        record = native_guest.crash_journal(
            self.context([self.entry(SNAPSHOT_COREDUMP)], worker), 47210)
        self.assertIn("Stack trace of thread 47232", record["coredump_message"])


class CameraServiceOutage(unittest.TestCase):
    """The camera backend stays down for the whole loss proof (run 51460800990).

    02041 read pipewire and wireplumber inactive right after the stop, but
    pipewire-pulse.socket was still listening. 4.8 s later gsd-media-keys
    asked PulseAudio for its default sink (serial.log 1617.66) and socket
    activation started the whole stack again, so 02045's "restore" found the
    processes that had started then.
    """

    UNITS = ("pipewire.socket", "pipewire-pulse.socket", "pipewire-pulse.service",
             "pipewire.service", "wireplumber.service")
    # What each started unit pulls in (the units' Requires=/Wants=).
    PULLS = {"pipewire-pulse.service": ("pipewire-pulse.socket", "pipewire.service"),
             "pipewire.service": ("pipewire.socket", "wireplumber.service")}

    def setUp(self):
        self.active = set(self.UNITS)
        self.state = {"camera_stopped": False}
        self.pid = 100
        test = self

        class Context:
            def user(self, argv, **kwargs):
                verb, units = argv[2], [a for a in argv[3:] if not a.startswith("--")]
                if verb == "stop":
                    test.active -= set(units)
                elif verb == "start":
                    for unit in units:
                        test.start(unit)
                rows = ["Id=%s\nActiveState=%s\nMainPID=%d\nUnitFileState=enabled\n"
                        % (unit, "active" if unit in test.active else "inactive",
                           test.pid if unit in test.active else 0) for unit in units]
                return mock.Mock(stdout="\n".join(rows), returncode=0)

        def process(c, unit):
            self.pid += 1
            return {"unit": unit, "state": {"MainPID": str(self.pid)}, "start_ticks": str(self.pid),
                    "package": unit.split(".")[0]}

        for name, replacement in (("_state", lambda c: self.state), ("_save", lambda c, s: None),
                                  ("_service_process", process), ("_owner", lambda c, bus: {})):
            patch = mock.patch.object(guest, name, replacement)
            patch.start()
            self.addCleanup(patch.stop)
        self.c = Context()

    def start(self, unit):
        if unit not in self.active:
            self.active.add(unit)
            for pulled in self.PULLS.get(unit, ()):
                self.start(pulled)

    def pulse_client(self):
        if "pipewire-pulse.socket" in self.active:
            self.start("pipewire-pulse.service")

    def test_a_pulse_client_cannot_restart_the_stopped_backend(self):
        guest._camera_service(self.c, "stop")
        self.pulse_client()
        self.assertEqual(self.active, set())

    def test_status_reports_every_unit_of_the_outage(self):
        guest._camera_service(self.c, "stop")
        units = guest._camera_service(self.c, "status")["units"]
        self.assertEqual([row["Id"] for row in units], list(self.UNITS))
        self.assertEqual({row["ActiveState"] for row in units}, {"inactive"})

    def test_restore_returns_every_unit_that_was_active(self):
        guest._camera_service(self.c, "stop")
        self.assertEqual(guest._camera_service(self.c, "restore")["status"], "restored")
        self.assertEqual(self.active, set(self.UNITS))


class CameraProcessEvidence(unittest.TestCase):
    """Where Snapshot's threads wait and what it logged, for the lost-stream step."""

    def test_reports_each_thread_and_the_journal(self):
        with tempfile.TemporaryDirectory() as scratch:
            for tid, comm, state, wchan in (("7", "snapshot", "S", "futex_do_wait"),
                                            ("9", "pw-data (loop)", "D", "v4l2_ioctl")):
                task = Path(scratch) / "7" / "task" / tid
                task.mkdir(parents=True)
                (task / "comm").write_text(comm + "\n")
                (task / "stat").write_text("%s (%s) %s 1 1\n" % (tid, comm, state))
                (task / "wchan").write_text(wchan)
            c = mock.Mock()
            c.command.return_value = mock.Mock(stdout="Bus Error from None\n")
            seen = guest._camera_process(c, 7, 1000, proc=Path(scratch))
        self.assertEqual(seen["threads"], [
            {"tid": 7, "comm": "snapshot", "state": "S", "wchan": "futex_do_wait"},
            {"tid": 9, "comm": "pw-data (loop)", "state": "D", "wchan": "v4l2_ioctl"}])
        self.assertEqual(seen["journal"], "Bus Error from None\n")
        for argument in ("_PID=7", "--since=@1000", "--all"):
            self.assertIn(argument, c.command.call_args.args[0])
        self.assertNotIn("-n", c.command.call_args.args[0])

    def consumer(self, scratch):
        for tid in ("7", "9"):
            task = Path(scratch) / "7" / "task" / tid
            task.mkdir(parents=True)
            (task / "comm").write_text("snapshot\n")
            (task / "stat").write_text("%s (snapshot) S 1 1\n" % tid)
            (task / "wchan").write_text("do_sys_poll")
        c = mock.Mock()
        c.command.return_value = mock.Mock(stdout="last words\n")
        return c

    def test_a_thread_that_ends_while_read_keeps_the_rest(self):
        # An already open /proc file of an ended thread reads as ESRCH, not ENOENT.
        read_text = Path.read_text

        def ended(path, *args, **kwargs):
            if path.parent.name == "7" and path.parent.parent.name == "task":
                raise ProcessLookupError(errno.ESRCH, "No such process")
            return read_text(path, *args, **kwargs)

        with tempfile.TemporaryDirectory() as scratch:
            c = self.consumer(scratch)
            with mock.patch.object(Path, "read_text", ended):
                seen = guest._camera_process(c, 7, 1000, proc=Path(scratch))
        self.assertEqual([row["tid"] for row in seen["threads"]], [9])
        self.assertEqual(seen["journal"], "last words\n")

    def test_an_exited_consumer_still_returns_its_journal(self):
        for error in (None, ProcessLookupError(errno.ESRCH, "No such process")):
            with self.subTest(error=error), tempfile.TemporaryDirectory() as scratch:
                c = self.consumer(scratch)
                if error:
                    with mock.patch.object(Path, "iterdir", side_effect=error):
                        seen = guest._camera_process(c, 7, 1000, proc=Path(scratch))
                else:
                    seen = guest._camera_process(c, 8, 1000, proc=Path(scratch))
                self.assertEqual(seen, {"threads": [], "output_in_journal": False,
                                        "journal": "last words\n"})

    def test_an_unreadable_journal_keeps_the_threads(self):
        with tempfile.TemporaryDirectory() as scratch:
            c = self.consumer(scratch)
            c.command.side_effect = RuntimeError("journalctl timed out")
            seen = guest._camera_process(c, 7, 1000, proc=Path(scratch))
        self.assertEqual([row["tid"] for row in seen["threads"]], [7, 9])
        self.assertIn("journalctl timed out", seen["journal"])
        self.assertTrue(seen["journal_unreadable"])


class CameraStreamLossEvidence(unittest.TestCase):
    """The loss step keeps a frame and the unit states, and the outage must hold."""

    def desktop(self, tree_error=None, unit_state="inactive"):
        events = []

        class Desktop:
            def guest(self, domain, operation, **arguments):
                events.append((operation, arguments.get("mode", arguments.get("pid"))))
                if operation == "camera-process":
                    return {"threads": [], "journal": "Bus Error"}
                return {"units": [{"Id": "pipewire.service", "ActiveState": unit_state}]}
            def observe(self, label):
                events.append(("frame", label))
                return {"frame_path": label + ".png"}
            def tree(self, actor):
                raise AssertionError("read only through await_state")
            def await_state(self, label, read, predicate, timeout):
                events.append(("await", label))
                if tree_error:
                    raise tree_error
                return {"nodes": []}
            def retain(self, label, value):
                events.append(("retain", label, value))

        return Desktop(), events

    def test_frame_is_taken_before_the_tree_is_waited_for(self):
        d, events = self.desktop()
        self.assertEqual(core_apps_media._camera_stream_lost(d, {"pid": 4711}),
                         {"native_no_stream": {"nodes": []}})
        self.assertEqual(events, [("frame", "camera-pipewire-loss-after-stop"),
                                  ("await", "camera-real-pipewire-loss")])

    def test_expired_wait_keeps_unit_states_and_a_frame(self):
        # 02044: no tree was ever read, so nothing showed what was on screen.
        expired = TimeoutError("actual readiness absolute deadline expired: camera-real-pipewire-loss")
        d, events = self.desktop(tree_error=expired)
        with self.assertRaises(TimeoutError) as raised:
            core_apps_media._camera_stream_lost(d, {"pid": 4711})
        self.assertIs(raised.exception, expired)
        label, value = events[-1][1:]
        self.assertEqual(label, "camera-pipewire-loss-diagnostic")
        self.assertEqual(value["services"]["units"][0]["ActiveState"], "inactive")
        self.assertEqual(value["frame"]["frame_path"], "camera-pipewire-loss-expired.png")
        # A hung main thread and a stream that stalled silently look alike in a frame.
        self.assertIn(("camera-process", 4711), events)
        self.assertEqual(value["snapshot"]["journal"], "Bus Error")

    def test_a_failing_diagnostic_does_not_replace_the_verdict(self):
        d, events = self.desktop(tree_error=TimeoutError("expired"))
        d.guest = mock.Mock(side_effect=RuntimeError("guest gone"))
        with self.assertRaisesRegex(TimeoutError, "expired"):
            core_apps_media._camera_stream_lost(d, {"pid": 4711})
        self.assertIn("guest gone", events[-1][2]["services"])

    def test_outage_that_did_not_hold_fails(self):
        d, _ = self.desktop(unit_state="active")
        with self.assertRaisesRegex(RuntimeError, "came back"):
            core_apps_media._camera_outage_held(d)

    def test_outage_that_held_is_recorded(self):
        d, _ = self.desktop()
        self.assertEqual(core_apps_media._camera_outage_held(d)["units"][0]["ActiveState"], "inactive")


class CameraSilentDisconnect(unittest.TestCase):
    """The lost stream Snapshot did not report, reduced from run 51859607353.

    Every unit inactive, the same Snapshot answering a tree read every 0.8 s
    with its normal controls and no message, and a picture that stopped.
    """

    ACTOR = {"pid": 51201}
    UNITS = guest.CAMERA_UNITS
    SHUTTER = {"role": "button", "name": "Take Picture", "showing": True, "sensitive": True}

    def frame(self, path, pattern):
        image = Image.new("RGB", (800, 640), "black")
        draw = ImageDraw.Draw(image)
        # The viewfinder is mirrored: blue, red, magenta, green, cyan, yellow.
        colors = ((0, 0, 255), (255, 0, 0), (255, 0, 255), (0, 255, 0), (0, 255, 255), (255, 255, 0))
        for index, color in enumerate(colors):
            fill = (255, 255, 255) if pattern == "white" else color
            draw.rectangle((100 + 100 * index, 95, 199 + 100 * index, 544), fill=fill)
        image.save(path)

    def lost(self, *, unit_state="inactive", departed=False, main_state="S", journal="",
             journal_unreadable=False, captured=True, live=False, frozen="bars", photos=("a.jpeg",),
             toast=False, toast_at=None, label=None, label_between=None, frame_toast=False,
             read_every=0.8, read_takes=0.0, call_takes=0.0, stop_to_wait=2.0):
        """_camera_stream_lost against that guest, with one fact changed."""
        test, clock, retained, patterns = self, [100.0], {}, []
        nodes = [{"role": "frame", "name": "Camera", "showing": True, "sensitive": True}, self.SHUTTER]
        if label:
            nodes.append({"role": "label", "name": label, "showing": True, "sensitive": True})

        message = lambda name: {"role": "label", "name": name, "showing": True, "sensitive": True}

        def seen():
            now = clock[0] - 100.0
            shown = list(nodes)
            # An AdwToast stays for five seconds.
            if toast or (toast_at is not None and toast_at <= now < toast_at + 5):
                shown.append(message("Could not play camera stream"))
            if label_between and label_between[0] <= now < label_between[1]:
                shown.append(message("No Camera Found"))
            return {"nodes": shown}

        class Desktop:
            def guest(self, domain, operation, **arguments):
                clock[0] += call_takes
                if operation == "camera-service":
                    return {"units": [{"Id": unit, "ActiveState": unit_state} for unit in test.UNITS]}
                if operation == "departed":
                    return {"original_process_departed": departed}
                if operation == "camera-process":
                    test.assertEqual(arguments["since"], 1000)
                    process = {"threads": [{"tid": 51201, "comm": "snapshot", "state": main_state,
                                            "wchan": "do_sys_poll"}], "journal": journal,
                               "output_in_journal": captured}
                    if journal_unreadable:
                        process["journal_unreadable"] = True
                    return process
                if operation == "camera-files":
                    return {"files": list(photos)}
                patterns.append(arguments["mode"])
                return {}
            def observe(self, name, actor=None):
                path = Path(scratch) / (name + ".png")
                pattern = patterns[-1] if patterns else "bars"
                test.frame(path, pattern if live else frozen)
                value = {"frame_path": str(path), "frame_bounds": [0, 0, 800, 640]}
                if actor:
                    value.update(seen())
                    if frame_toast:
                        value["nodes"].append(message("Could not play camera stream"))
                return value
            def tree(self, actor):
                # Sampled as the read starts, answered read_takes later.
                value = seen()
                clock[0] += read_takes
                return value
            def await_state(self, name, read, predicate, timeout):
                end = clock[0] + timeout
                while clock[0] + read_every < end:
                    clock[0] += read_every
                    tree = read()
                    if predicate(tree):
                        return tree
                clock[0] = end
                raise TimeoutError("actual readiness absolute deadline expired: " + name)
            def retain(self, name, value):
                retained[name] = value

        with tempfile.TemporaryDirectory() as scratch, \
                mock.patch.object(core_apps_media.time, "monotonic", lambda: clock[0]):
            since = clock[0]
            clock[0] += stop_to_wait
            try:
                result = core_apps_media._camera_stream_lost(
                    Desktop(), self.ACTOR, photos=["a.jpeg"], since=since, journal_since=1000)
            except TimeoutError as error:
                result = error
        return result, retained, patterns

    def test_the_proof_and_the_guest_agree_on_the_camera_units(self):
        self.assertEqual(core_apps_media.CAMERA_UNITS, guest.CAMERA_UNITS)

    def test_observed_state_is_recorded_as_a_silent_disconnect_not_a_toast(self):
        result, retained, patterns = self.lost()
        self.assertEqual(list(result), ["native_silent_disconnect"])
        self.assertEqual(result["native_silent_disconnect"]["outage"]["units"][0]["ActiveState"], "inactive")
        self.assertEqual(patterns, ["white", "bars"])
        self.assertIn("camera-pipewire-loss-diagnostic", retained)

    def test_the_toast_is_still_accepted(self):
        result, retained, patterns = self.lost(toast=True)
        self.assertEqual(list(result), ["native_no_stream"])
        self.assertEqual(patterns, [])
        self.assertEqual(retained, {})

    def test_a_toast_read_after_the_wait_is_still_the_toast(self):
        # The wait expires 32 s after the stop.
        for change in ({"toast_at": 32.5, "call_takes": 0.5}, {"toast_at": 34.0, "call_takes": 1.0}, {"frame_toast": True}):
            with self.subTest(change=change):
                result, retained, patterns = self.lost(**change)
                self.assertEqual(list(result), ["native_no_stream"])
                self.assertIn("camera-pipewire-loss-diagnostic", retained)

    def test_every_other_outcome_fails(self):
        for reason, change in (
                ("came back", {"unit_state": "active"}),
                ("departed", {"departed": True}),
                ("main thread", {"main_state": "D"}),
                ("journal", {"journal": "ERROR aperture::viewfinder: Bus Error from pipewiresrc0\n"}),
                ("journal", {"journal_unreadable": True}),
                ("does not reach the journal", {"captured": False}),
                ("another message", {"label_between": (10.0, 12.0)}),
                # Diagnostics, or two slow reads, that could hide a whole toast.
                ("five-second toast", {"call_takes": 6.0}),
                ("five-second toast", {"read_every": 0.1, "read_takes": 2.6}),
                ("still moving", {"live": True}),
                ("Vivid bars", {"frozen": "white"}),
                ("photo", {"photos": ("a.jpeg", "b.jpeg")}),
                ("another message", {"label": "No Camera Found"}),
                ("five-second toast", {"read_every": 6.0}),
                ("five-second toast", {"stop_to_wait": 9.0})):
            with self.subTest(change=change):
                result, retained, patterns = self.lost(**change)
                self.assertIsInstance(result, TimeoutError)
                self.assertIn(reason, retained["camera-pipewire-loss-diagnostic"]["silent_disconnect_rejected"])
                self.assertEqual(patterns[-1:], ["bars"] if patterns else [])


class CameraOutputCapture(unittest.TestCase):
    """Snapshot's output must reach the journal before its silence means anything."""

    def test_only_the_stream_systemd_cat_opened_counts(self):
        with tempfile.TemporaryDirectory() as scratch:
            process = Path(scratch)
            (process / "fd").mkdir()
            (process / "stream").write_text("")
            row = (process / "stream").stat()
            stream = "%d:%d" % (row.st_dev, row.st_ino)
            for number in ("1", "2"):
                (process / "fd" / number).symlink_to(process / "stream")
            environ = lambda value: (process / "environ").write_bytes(
                b"HOME=/h\0JOURNAL_STREAM=" + value.encode() + b"\0")
            environ(stream)
            self.assertTrue(guest._output_in_journal(process))
            environ("8:1")  # inherited from the shell, not what the output is
            self.assertFalse(guest._output_in_journal(process))
            environ(stream)
            (process / "fd" / "1").unlink()
            (process / "fd" / "1").symlink_to("/dev/null")
            self.assertFalse(guest._output_in_journal(process))
            self.assertFalse(guest._output_in_journal(process / "exited"))

    def test_removing_the_copy_is_allowed_after_the_leg_budget_is_spent(self):
        self.assertTrue(core_apps._restores({"operation": "camera-capture", "arguments": {"mode": "restore"}}))
        self.assertIn('d.guest("media", "camera-capture", mode="restore")',
                      (ROOT / "scripts/lib/core_apps_media.py").read_text())

    def test_the_copied_entry_launches_through_systemd_cat_and_is_removed(self):
        with tempfile.TemporaryDirectory() as scratch:
            home, system = Path(scratch) / "home", Path(scratch) / "system"
            home.mkdir()
            system.mkdir()
            (system / "org.gnome.Snapshot.desktop").write_text("[Desktop Entry]\nName=Camera\nExec=snapshot\n")

            def user(argv, input=None):
                subprocess.run(argv, input=input, text=True, check=True)

            c = mock.Mock(home=home.resolve(), user=user)
            with mock.patch.object(guest.time, "sleep"):
                guest._camera_capture(c, "install", system=system)
            override = home / ".local/share/applications/org.gnome.Snapshot.desktop"
            self.assertIn("Exec=systemd-cat --identifier=tuna-camera-consumer -- snapshot\n",
                          override.read_text())
            guest._camera_capture(c, "restore")
            self.assertFalse(override.exists())
            override.write_text("[Desktop Entry]\nExec=mine\n")
            guest._camera_capture(c, "restore")
            self.assertTrue(override.exists())


class SnapshotLaunchStart(unittest.TestCase):
    """A Snapshot launch that dies to the recorded crash relaunches once."""

    LAUNCH_FAILURE = ("guest lifecycle core-apps timed out; "
                      "child retired late (exit=0) within 10s grace")

    def record(self, **change):
        journal = {"pid": 47210, "exe": "/usr/bin/snapshot", "signal": 11,
                   "coredump_message": SNAPSHOT_COREDUMP}
        return dict({"ready": True, "journal": journal, "core": SNAPSHOT_CORE,
                     "faulting_rip_mapping": SNAPSHOT_CORE["registers"]["rip"]["mapping"],
                     "unmapped_buffer_plane": {"plane": "Cr", "buffer_offset": 0x278D3F,
                                               "plane_offset": 0x278D00}},
                    **change)

    def desktop(self, launches, *stored):
        """A start that fails per `launches`; each read of the stored launch crash
        returns the next of `stored`, the last one for good, or raises it."""
        calls, records = [], list(stored)
        class Desktop:
            def guest(self, domain, operation, **arguments):
                calls.append(operation)
                record = records.pop(0) if len(records) > 1 else records[0]
                if isinstance(record, Exception):
                    raise record
                return record
            def start(self, app_id, search_name):
                calls.append("start")
                outcome = launches.pop(0)
                if outcome != "ok":
                    raise TimeoutError(SnapshotLaunchStart.LAUNCH_FAILURE)
                return {"pid": 2, "start_ticks": 3}
        return Desktop(), calls

    def test_launch_crash_relaunches_the_start_once(self):
        d, calls = self.desktop(["crash", "ok"], self.record())
        guard = {"crashes": []}
        self.assertEqual(core_apps_media._snapshot_start(d, guard)["pid"], 2)
        self.assertEqual(calls, ["start", "camera-launch-crash", "start"])
        self.assertTrue(guard["crashes"][0]["ready"])

    def test_launch_crashes_in_separate_steps_each_relaunch(self):
        guard = {"crashes": []}
        for pid in (47210, 47300):
            d, _ = self.desktop(["crash", "ok"], self.crash(pid))
            self.assertEqual(core_apps_media._snapshot_start(d, guard)["pid"], 2)
        self.assertEqual(len(guard["crashes"]), 2)

    def test_launch_without_a_stored_crash_reraises(self):
        d, calls = self.desktop(["crash"], {"ready": False})
        with self.assertRaisesRegex(TimeoutError, "child retired late"):
            core_apps_media._snapshot_start(d, {"crashes": []})
        self.assertEqual(calls, ["start", "camera-launch-crash"])

    def test_launch_with_a_different_crash_fails(self):
        d, _ = self.desktop(["crash"], self.record(unmapped_buffer_plane=None))
        with self.assertRaisesRegex(RuntimeError, "not the recorded"):
            core_apps_media._snapshot_start(d, {"crashes": []})

    def test_launch_past_the_leg_cap_fails_by_its_name(self):
        d, calls = self.desktop(["crash"], self.record())
        spent = [{"journal": {"pid": n}} for n in range(core_apps_media.MAX_LLVMPIPE_CRASHES)]
        with self.assertRaisesRegex(RuntimeError, "crashed again") as raised:
            core_apps_media._snapshot_start(d, {"crashes": spent})
        self.assertIsInstance(raised.exception.__cause__, TimeoutError)
        self.assertEqual(calls, ["start", "camera-launch-crash"])

    def test_second_launch_crash_of_another_kind_fails(self):
        d, calls = self.desktop(["crash"], self.record(unmapped_buffer_plane=None))
        with self.assertRaisesRegex(RuntimeError, "not the recorded"):
            core_apps_media._snapshot_start(d, {"crashes": [{"journal": {"pid": 47000}}]})
        self.assertEqual(calls.count("start"), 1)

    def test_launch_failure_without_a_new_crash_keeps_its_error(self):
        # The newest stored core can still be the one already relaunched after.
        for record in ({"ready": False}, self.record()):
            d, calls = self.desktop(["crash"], record)
            with self.subTest(ready=record["ready"]), \
                    self.assertRaisesRegex(TimeoutError, "child retired late"):
                core_apps_media._snapshot_start(d, {"crashes": [{"journal": {"pid": 47210}}]})
            self.assertEqual(calls.count("start"), 1)

    def crash(self, pid):
        record = self.record()
        record["journal"]["pid"] = pid
        record["journal"]["coredump_message"] = SNAPSHOT_COREDUMP.replace("47210", str(pid))
        return record

    SPENT = {"journal": {"pid": 47000}}

    def test_the_relaunch_crashing_too_fails_by_its_name(self):
        d, calls = self.desktop(["crash", "crash"], self.crash(47210), self.crash(47300))
        with self.assertRaisesRegex(RuntimeError, "crashed again"):
            core_apps_media._snapshot_start(d, {"crashes": []})
        self.assertEqual(calls, ["start", "camera-launch-crash"] * 2)

    def test_the_mid_run_relaunch_crashing_at_launch_relaunches_once_more(self):
        d, calls = self.desktop(["crash", "crash"], self.crash(47300), self.crash(47400))
        def run(actor, relaunched):
            raise TimeoutError("tree reads failed")
        def mid_run(d, guard, actor, failed):
            guard["crashes"].append(self.SPENT)
            return self.SPENT
        with mock.patch.object(core_apps_media, "_llvmpipe_crash", side_effect=mid_run), \
                self.assertRaisesRegex(RuntimeError, "crashed again"):
            core_apps_media._streaming(d, {"crashes": []}, [{}], run)
        self.assertEqual(calls, ["start", "camera-launch-crash"] * 2)

    def test_an_unreadable_core_keeps_the_launch_error(self):
        # The guest refuses the read after an unretired child, and reading an
        # old core needs the Vivid device that the device-lost launch removed.
        for guard in ({"crashes": []}, {"crashes": [self.SPENT]}):
            d, calls = self.desktop(["crash"], RuntimeError("retirement unconfirmed"))
            with self.subTest(guard=guard), \
                    self.assertRaisesRegex(TimeoutError, "child retired late") as raised:
                core_apps_media._snapshot_start(d, guard)
            self.assertIn("retirement unconfirmed", raised.exception.__notes__[0])
            self.assertEqual(calls.count("start"), 1)

    def test_an_unreadable_mid_run_crash_keeps_the_run_error(self):
        # A restart inside the crosscut that fails leaves the closed actor here:
        # it departed, and it left no core to read.
        for read in ("departed", "camera-crash"):
            class Desktop:
                def guest(self, domain, operation, **arguments):
                    if operation == read:
                        raise TimeoutError("no record")
                    return {"original_process_departed": True}
                def await_state(self, label, probe, predicate, timeout):
                    return probe()
            def run(actor, relaunched):
                raise RuntimeError("the run's own error")
            with self.subTest(read=read), \
                    self.assertRaisesRegex(RuntimeError, "own error") as raised:
                core_apps_media._streaming(Desktop(), {"crashes": []},
                                           [{"pid": 2, "start_ticks": 3}], run)
            self.assertIn("no record", raised.exception.__notes__[0])

    def camera_restart(self, failing, *stored, departed=True):
        """Run `_camera` up to its `failing`th restart, which raises; the first
        launch has crashed once if `stored` holds two records, the last being
        what a failed restart finds stored."""
        d = mock.MagicMock()
        reads = list(stored)
        d.guest.side_effect = lambda domain, operation, **arguments: (
            (reads.pop(0) if len(reads) > 1 else reads[0]) if operation == "camera-launch-crash"
            else {"original_process_departed": departed} if operation == "departed"
            else mock.MagicMock())
        d.start.side_effect = ([TimeoutError("first launch")] if len(reads) > 1 else []) \
            + [mock.MagicMock()] * 8
        restarts = []
        def restart(actor, search):
            restarts.append(search)
            if len(restarts) == failing:
                raise TimeoutError("restart failed")
            return mock.MagicMock()
        d.restart.side_effect = restart
        d.crosscut.side_effect = lambda actor, probe, restart_probe, restart: restart(actor, "Camera")
        def streaming(d, guard, live, run):
            if run.__name__ == "crosscut":
                return run(live[0], False)
            return {"consumer": None, "baseline": None, "ime": None}
        patches = {name: mock.DEFAULT for name in (
            "_camera_inventory", "_camera_denied", "_camera_stream_lost",
            "_camera_outage_held", "_wait_text", "_button")}
        with mock.patch.multiple(core_apps_media, _streaming=streaming, **patches) as mocks:
            mocks["_camera_stream_lost"].return_value = {}
            core_apps_media._camera(d)

    def test_a_restart_taking_a_new_crash_relaunches_once(self):
        for failing in range(1, 6):
            with self.subTest(restart=failing):
                self.camera_restart(failing, self.crash(47210), self.crash(47300))

    def test_a_restart_whose_old_process_did_not_depart_keeps_its_error(self):
        for failing in range(1, 6):
            with self.subTest(restart=failing), \
                    self.assertRaisesRegex(TimeoutError, "restart failed"):
                self.camera_restart(failing, self.crash(47210), self.crash(47300), departed=False)

    def test_a_restart_crash_past_the_leg_cap_fails_by_its_name(self):
        guard = {"crashes": [{"journal": {"pid": n}} for n in range(core_apps_media.MAX_LLVMPIPE_CRASHES)]}
        d = mock.MagicMock()
        d.restart.side_effect = TimeoutError("restart failed")
        d.guest.side_effect = lambda domain, operation, **arguments: (
            self.crash(47300) if operation == "camera-launch-crash"
            else {"original_process_departed": True})
        with self.assertRaisesRegex(RuntimeError, "crashed again"):
            core_apps_media._snapshot_restart(d, guard, {"pid": 1})

    def test_a_restart_failure_without_a_second_crash_keeps_its_error(self):
        for stored in ((self.crash(47210), self.crash(47210)), ()):
            for failing in range(1, 6):
                with self.subTest(restart=failing, spent=bool(stored)), \
                        self.assertRaisesRegex(TimeoutError, "restart failed"):
                    self.camera_restart(failing, *stored)

    def test_healthy_start_never_queries_a_crash(self):
        d, calls = self.desktop(["ok"], self.record())
        core_apps_media._snapshot_start(d, {"crashes": []})
        self.assertEqual(calls, ["start"])

    def launch_context(self, rows):
        class Context:
            uid = 1000
            owner = mock.Mock(pw_uid=1000)
            def command(self, argv, check=True, **kwargs):
                if argv[:2] == ["v4l2-ctl", "--device"]:
                    return mock.Mock(stdout=VIVID_FORMAT, returncode=0)
                if "dump" in argv:
                    Path(argv[-1].split("=", 1)[1]).write_bytes(b"core")
                    return mock.Mock(stdout="", returncode=0)
                return mock.Mock(stdout=json.dumps(rows))
        native = mock.Mock(crash_journal=lambda c, pid: {
            "pid": pid, "exe": "/usr/bin/snapshot", "signal": 11,
            "coredump_message": SNAPSHOT_COREDUMP, "app_messages": []})
        return Context(), native

    def scoped(self, root):
        def scoped(path):
            return Path(root) / (Path(path).name if str(path).startswith("/var/tmp/") else "absent")
        return mock.patch.object(guest, "Path", side_effect=scoped)

    def test_launch_crash_reads_the_newest_snapshot_core(self):
        rows = [{"pid": 111, "uid": 1000, "exe": "/usr/bin/snapshot", "corefile": "present", "time": 1},
                {"pid": 222, "uid": 1000, "exe": "/usr/bin/snapshot", "corefile": "present", "time": 2},
                {"pid": 333, "uid": 1000, "exe": "/usr/bin/snapshot", "corefile": "present", "time": 3}]
        context, native = self.launch_context(rows)
        with tempfile.TemporaryDirectory() as root, \
                mock.patch.dict(sys.modules, {"native": native}), \
                mock.patch.object(guest, "_core_report",
                                  return_value=json.loads(json.dumps(SNAPSHOT_CORE))), \
                self.scoped(root):
            record = guest._camera_launch_crash(context)
        self.assertEqual(record["journal"]["pid"], 333)
        self.assertEqual(record["unmapped_buffer_plane"]["plane"], "Cr")

    def test_launch_crash_without_a_snapshot_core_is_not_ready(self):
        rows = [{"pid": 111, "uid": 1000, "exe": "/usr/bin/decibels", "corefile": "present", "time": 1}]
        context, native = self.launch_context(rows)
        with mock.patch.dict(sys.modules, {"native": native}):
            self.assertEqual(guest._camera_launch_crash(context), {"ready": False})

class EmulatedScanner(unittest.TestCase):
    """The eSCL scanner the Document Scanner leg scans with, over real HTTP."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.mode = Path(temporary.name) / "scanner-mode"
        self.mode.write_text("ready\n")
        server = guest.scanner_server(0, self.mode)
        server.RequestHandlerClass.log_message = lambda *_args: None
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.port = server.server_address[1]

    def request(self, method, path, body=None):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        self.addCleanup(connection.close)
        connection.request(method, path, body)
        response = connection.getresponse()
        return response.status, response.getheader("Location"), response.read()

    def job(self, color):
        status, location, _ = self.request("POST", "/eSCL/ScanJobs", (
            "<scan:ScanSettings><pwg:Width>1180</pwg:Width><pwg:Height>1180</pwg:Height>"
            f"<scan:ColorMode>{color}</scan:ColorMode><scan:XResolution>75</scan:XResolution>"
            "<scan:YResolution>75</scan:YResolution></scan:ScanSettings>"))
        self.assertEqual(status, 201)
        return urllib.parse.urlsplit(location).path + "/NextDocument"

    def test_a_colour_job_is_one_page_of_the_checked_pattern(self):
        from PIL import Image
        next_document = self.job("RGB24")
        status, _, body = self.request("GET", next_document)
        self.assertEqual(status, 200)
        with Image.open(io.BytesIO(body)) as page:
            self.assertEqual(guest.sane_pattern(page, expected_size=(295, 295))
                             ["mean_absolute_error"], 0)
        self.assertEqual(self.request("GET", next_document)[0], 404)

    def test_the_read_error_control_fails_the_page(self):
        self.mode.write_text("io-error\n")
        self.assertEqual(self.request("GET", self.job("RGB24"))[0], 500)

if __name__ == "__main__":
    unittest.main()
