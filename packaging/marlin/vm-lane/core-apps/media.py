"""Independent media readback and narrowly owned native backend controls.

Fixture generation is never an application result.  Product operations belong to
normal desktop actors in core_apps_media.  Camera and SANE evidence is explicitly
emulated, and cannot qualify physical hardware or a signed release.
"""
from __future__ import annotations

import array
import hashlib
import http.client
import http.server
import io
import json
import math
import mmap
import os
from pathlib import Path
import re
import shutil
import sys
import time
import urllib.parse
import wave


APPS = {"org.gnome.Decibels", "org.gnome.Music", "org.gnome.Showtime",
        "org.gnome.Snapshot", "org.gnome.SimpleScan"}
SANE_DIR = Path("/home/tuna-test/tuna-core-apps/media-sane")
# The emulated scanner. It is an eSCL (AirScan) network scanner on loopback, not
# SANE's `test` backend: Simple Scan 50 leaves out every device whose SANE type
# is "virtual device" (scanner.vala do_redetect), which is what `test` reports,
# so it only ever showed "No Scanners Detected" (run 52872838793). sane-airscan
# reports a network scanner as an ordinary one.
SCANNER_NAME = "Tuna Test Scanner"
SCANNER_PORT = 8095
SCANNER_UNIT = "tuna-core-scanner"
SCANNER_FILES = ("dll.conf", "airscan.conf", "scanner-mode")
CAMERA = "/dev/video42"
INDEX_BUS = "org.freedesktop.Tracker3.Miner.Files"
SOURCES = {
    "decibels": "https://github.com/GNOME/decibels/blob/main/src/window.ts",
    "music": "https://github.com/GNOME/gnome-music/blob/master/gnomemusic/trackerwrapper.py",
    "showtime": "https://github.com/GNOME/showtime/blob/main/showtime/play.py",
    "snapshot": "https://github.com/GNOME/snapshot/blob/main/src/widgets/camera.rs",
    "scanner": "https://github.com/GNOME/simple-scan/blob/master/src/scanner.vala",
    "sane_pattern": "https://gitlab.com/sane-project/backends/-/blob/master/backend/test-picture.c",
    "escl": "https://github.com/alexpevzner/sane-airscan",
}


class MediaUnavailable(RuntimeError):
    """Required real backend is absent; this is not a successful denial."""


def _require(condition, message):
    if not condition:
        raise RuntimeError(message)


def _path(c, relative):
    return c.path("media/" + relative)


_USER_FILE = r"""
import os, pathlib, stat, sys
operation, name = sys.argv[1:]
path = pathlib.Path(name)
if not path.is_absolute() or ".." in path.parts or os.geteuid() == 0:
    raise RuntimeError("ordinary original user and absolute consumer path required")
descriptor = os.open("/", os.O_RDONLY | os.O_DIRECTORY)
try:
    for part in path.parts[1:-1]:
        try:
            child = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW,
                            dir_fd=descriptor)
        except FileNotFoundError:
            if operation == "remove":
                sys.exit(0)
            raise
        os.close(descriptor)
        descriptor = child
    parent = os.fstat(descriptor)
    if parent.st_uid != os.geteuid():
        raise RuntimeError("consumer directory is not owned by the original user")
    if operation == "directory":
        try:
            os.mkdir(path.name, mode=0o700, dir_fd=descriptor)
        except FileExistsError:
            pass
        child = os.open(path.name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW,
                        dir_fd=descriptor)
        try:
            if os.fstat(child).st_uid != os.geteuid():
                raise RuntimeError("consumer directory ownership differs")
        finally:
            os.close(child)
    elif operation == "remove":
        try:
            os.unlink(path.name, dir_fd=descriptor)
        except FileNotFoundError:
            pass
    elif operation == "write":
        child = os.open(path.name, os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK,
                        0o600, dir_fd=descriptor)
        with os.fdopen(child, "wb") as output:
            metadata = os.fstat(output.fileno())
            if (not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != os.geteuid()
                    or metadata.st_nlink != 1):
                raise RuntimeError("consumer file type/owner/link count differs")
            output.truncate(0)
            output.write(sys.stdin.buffer.read())
    else:
        raise ValueError("unknown consumer file operation")
finally:
    os.close(descriptor)
"""


def _user_file(c, operation, path, data=None):
    # Fixed SANE_DIR is intentionally outside c.path(): the native desktop
    # frontend inherits it. It is consumer input, never privileged authority.
    sane_path = path == SANE_DIR or path.parent == SANE_DIR
    _require(path.is_absolute() and ".." not in path.parts and
             (path.is_relative_to(c.fixture) or
              (sane_path and SANE_DIR.parent.resolve(strict=True) == c.root)),
             "unsafe media consumer path")
    if sane_path:
        # Context.home is canonical (e.g. a stock /home -> /var/home link).
        # Admit only that exact original home, then traverse its consumer
        # directories without following user-controlled symlinks.
        directory = c.root / SANE_DIR.name
        path = directory if path == SANE_DIR else directory / path.name
    return c.user(["python3", "-c", _USER_FILE, operation, str(path)], input=data)


def _owned(c, path, data):
    _user_file(c, "write", path, data.decode() if isinstance(data, bytes) else data)


def _state(c):
    state = c.read_control("media-state")
    _require(isinstance(state, dict) and type(state.get("schema")) is int and state["schema"] == 1,
             "invalid authoritative media state")
    for key in ("vivid_owned", "vivid_bound", "audio_stopped", "index_stopped",
                "camera_stopped", "sane_owned", "permission_owned", "restored"):
        _require(type(state.get(key)) is bool, "invalid media effect state: " + key)
    _require(all(key in state for key in ("music_dir", "pictures", "old_photos", "permission")),
             "incomplete authoritative media state")
    _require(isinstance(state["music_dir"], str) and
             Path(state["music_dir"]).is_relative_to(c.home) and
             Path(state["music_dir"]).name == "Tuna-core-" + c.nonce,
             "invalid original media directory")
    _require(isinstance(state["old_photos"], list) and
             all(isinstance(path, str) for path in state["old_photos"]) and
             isinstance(state["pictures"], str) and Path(state["pictures"]).is_relative_to(c.home),
             "invalid original photo inventory")
    if state["vivid_owned"]:
        module = state.get("vivid_module")
        _require(isinstance(module, dict) and module.get("package") == "linux" and
                 isinstance(module.get("path"), str) and
                 module["path"].startswith("/usr/lib/modules/" + os.uname().release + "/") and
                 re.fullmatch(r"[0-9a-f]{64}", module.get("sha256", "")) is not None,
                 "invalid original Vivid source")
        _require(state.get("vivid_original") == {"module_present": False, "device_present": False},
                 "invalid original Vivid ownership")
    if "vivid_platform" in state:
        _require(isinstance(state["vivid_platform"], str) and
                 re.fullmatch(r"vivid\.\d+", state["vivid_platform"]) is not None,
                 "invalid fixture-owned Vivid platform")
    _require(not state["vivid_bound"] or state["vivid_owned"], "unowned Vivid binding")
    for flag, key, units in (
            ("audio_stopped", "audio_before", AUDIO_UNITS),
            ("index_stopped", "index_before", ("localsearch-3.service",)),
            ("camera_stopped", "camera_units_before", CAMERA_UNITS)):
        if state[flag]:
            rows = state.get(key)
            _require(isinstance(rows, list) and len(rows) == len(units) and
                     all(isinstance(row, dict) and row.get("Id") == unit and
                         row.get("ActiveState") in ("active", "inactive") and
                         isinstance(row.get("UnitFileState"), str)
                         for row, unit in zip(rows, units)), "invalid original media unit state")
    if state["index_stopped"]:
        _require(state.get("index_unit") == "localsearch-3.service", "invalid owned index unit")
    if state["camera_stopped"]:
        rows = state.get("camera_before")
        _require(isinstance(rows, list) and len(rows) == 2 and
                 all(isinstance(row, dict) and isinstance(row.get("state"), dict) and
                     isinstance(row["state"].get("MainPID"), str) and
                     isinstance(row.get("start_ticks"), str) for row in rows),
                 "invalid original camera processes")
    permission = state["permission"]
    if permission is not None:
        _require(isinstance(permission, dict) and type(permission.get("entry_exists")) is bool and
                 isinstance(permission.get("all_permissions"), dict) and "permissions" in permission and
                 (permission["permissions"] is None or
                  (isinstance(permission["permissions"], list) and
                   len(permission["permissions"]) == 1 and
                   permission["permissions"][0] in ("yes", "no", "ask"))),
                 "invalid original camera permission")
    _require(not state["permission_owned"] or permission is not None,
             "owned camera permission lacks its original receipt")
    _require(not state["restored"] or not any(state[key] for key in
             ("vivid_owned", "audio_stopped", "index_stopped", "camera_stopped",
              "sane_owned", "permission_owned")),
             "restored media state still has owned effects")
    return state


def _save(c, state):
    c.save_control("media-state", state)


def _user_dir(c, kind):
    value = c.user(["xdg-user-dir", kind], timeout=3).stdout.strip()
    result = Path(value)
    if result == c.home:
        raise MediaUnavailable("real XDG " + kind + " directory is disabled/unconfigured")
    _require(result.is_absolute() and result.is_relative_to(c.home) and
             not result.is_symlink(), "unsafe XDG " + kind)
    return result


def _dbus(c, destination, path, method, *args, check=True):
    result = c.user(["gdbus", "call", "--session", "--dest", destination,
                     "--object-path", path, "--method", method, *args], check=check)
    if result.returncode:
        return {"returncode": result.returncode, "stderr": result.stderr}
    from gi.repository import GLib
    return GLib.Variant.parse(None, result.stdout.strip(), None, None).unpack()


def _owner(c, name):
    result = _dbus(c, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                   "org.freedesktop.DBus.GetConnectionUnixProcessID", name)
    pid = int(result[0])
    proc = Path("/proc") / str(pid)
    _require(proc.stat().st_uid == c.owner.pw_uid, "wrong media service owner")
    exe = proc.joinpath("exe").resolve(strict=True)
    _require(exe.stat().st_uid == 0 and not exe.stat().st_mode & 0o022,
             "media service executable is not an immutable installed principal")
    package = c.command(["pacman", "-Qqo", str(exe)]).stdout.strip()
    return {"bus": name, "pid": pid, "uid": proc.stat().st_uid,
            "exe": str(exe), "exe_sha256": hashlib.sha256(exe.read_bytes()).hexdigest(),
            "package": c.command(["pacman", "-Q", package]).stdout.strip(),
            "start_ticks": proc.joinpath("stat").read_text().rsplit(")", 1)[1].split()[19]}


def _permission(c, action, value=None):
    dest = "org.freedesktop.impl.portal.PermissionStore"
    path = "/org/freedesktop/impl/portal/PermissionStore"
    prefix = dest + "."
    if action == "read":
        response = _dbus(c, dest, path, prefix + "Lookup", "devices", "camera", check=False)
        if isinstance(response, dict):
            _require("org.freedesktop.portal.Error.NotFound" in response["stderr"],
                     "permission store unavailable: " + response["stderr"])
            return {"entry_exists": False, "permissions": None, "all_permissions": {},
                    "owner": _owner(c, dest)}
        return {"entry_exists": True, "owner": _owner(c, dest), "all_permissions": response[0],
                "permissions": response[0].get("org.gnome.Snapshot")}
    if action == "set":
        _require(value in ("no", "yes", "ask"), "invalid camera permission")
        _dbus(c, dest, path, prefix + "SetPermission", "devices", "true", "camera",
              "org.gnome.Snapshot", "['" + value + "']")
    elif action == "delete":
        before = _permission(c, "read")
        if before["permissions"] is not None:
            _dbus(c, dest, path, prefix + "DeletePermission", "devices", "camera",
                  "org.gnome.Snapshot")
    else:
        raise ValueError("unknown permission action")
    return _permission(c, "read")


def _prepare(c):
    for executable in ("ffmpeg", "ffprobe", "pactl", "pw-dump", "gdbus", "xdg-user-dir",
                       "v4l2-ctl", "scanimage", "pdfinfo", "pdfimages", "pdftocairo", "gst-inspect-1.0"):
        if shutil.which(executable) is None:
            raise MediaUnavailable("required native media tool unavailable: " + executable)
    # --exists looks the name up as any registry feature. A bare
    # `gst-inspect-1.0 <name>` resolves only elements, typefinders, tracers
    # and plugins (gst-inspect.c: "TODO: handle DEVICE_PROVIDER_FACTORY"),
    # so it exits 255 for pipewiredeviceprovider even when the PipeWire
    # plugin provides it (runs 44383940246, 44538201237, 44850865831).
    for plugin in ("oggdemux", "vorbisdec", "vp8dec", "matroskademux", "gtk4paintablesink",
                   "pipewiresrc", "pipewiredeviceprovider"):
        available = c.user(["gst-inspect-1.0", "--exists", plugin], timeout=2, check=False)
        if available.returncode:
            raise MediaUnavailable("required native GStreamer feature absent: " + plugin
                                   + " " + available.stderr)
    _require(not c.control_exists("media-state"), "media fixture already prepared")
    music = _user_dir(c, "MUSIC") / ("Tuna-core-" + c.nonce)
    _require(not music.exists() and not music.is_symlink(), "refusing existing Music content")
    pictures = _user_dir(c, "PICTURES") / "Camera"
    old_photos = sorted(str(p) for p in pictures.glob("*") if p.is_file())
    _require(SANE_DIR.parent.resolve(strict=True) == c.root and not SANE_DIR.is_symlink(),
             "unsafe fixed SANE fixture directory")
    _require(not SANE_DIR.exists() or
             (SANE_DIR.is_dir() and SANE_DIR.stat().st_uid == c.owner.pw_uid and
              not any(SANE_DIR.iterdir())), "SANE fixture directory not empty or not user-owned")
    state = {"schema": 1, "music_dir": str(music), "pictures": str(pictures), "old_photos": old_photos,
             "vivid_owned": False, "vivid_bound": False, "audio_stopped": False,
             "index_stopped": False, "camera_stopped": False, "permission": None,
             "sane_owned": True, "permission_owned": False, "restored": False}
    _save(c, state)
    _user_file(c, "directory", _path(c, ""))
    # XDG directories can be localized, so create through the user's own API,
    # not a privileged mkdir/chown against the reported path.
    c.user(["mkdir", "--", str(music)])
    _user_file(c, "directory", SANE_DIR)
    _owned(c, _path(c, "broken.ogg"), b"Not an Ogg bitstream: native decoder negative control\n")
    _owned(c, _path(c, "broken.webm"), b"Not an EBML bitstream: native decoder negative control\n")
    _sane(c, "ready")
    return {"status": "prepared-control-directories", "audio": str(_path(c, "tone.ogg")),
            "video": str(_path(c, "moving-control.webm")), "music": str(music / "native-control.ogg"),
            "sane_config_dir": str(SANE_DIR), "sources": SOURCES,
            "installed_signed_release_qualified": False}


def _control_codecs(c, path):
    return json.loads(c.user(["ffprobe", "-v", "error", "-show_entries",
        "stream=codec_name,codec_type:format_tags=title,artist,album", "-of", "json", str(path)],
        timeout=4).stdout)


def _prepare_audio(c):
    state = _state(c)
    audio = _path(c, "tone.ogg")
    indexed = Path(state["music_dir"]) / "native-control.ogg"
    _require(not audio.exists() and not indexed.exists(), "audio control already exists")
    c.user(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i",
            "aevalsrc=0.18*sin(2*PI*997*t)+0.18*sin(2*PI*1499*t):s=48000:d=300",
            "-c:a", "libvorbis", "-q:a", "5", "-metadata", "title=Tuna Media Control",
            "-metadata", "artist=Tuna Native Artist", "-metadata", "album=Tuna Native Album",
            str(audio)], timeout=18)
    c.user(["cp", "--no-target-directory", "--", str(audio), str(indexed)])
    controls = _control_codecs(c, audio)
    _require([s["codec_name"] for s in controls["streams"]] == ["vorbis"], "audio control codec differs")
    return {"status": "prepared-control-only", "audio": str(audio), "indexed_file": str(indexed),
            "expected_frequencies_hz": [997, 1499], "negative_frequencies_hz": [613, 2203],
            "encoded_metadata": controls}


def _prepare_video(c):
    _state(c)
    video = _path(c, "moving-control.webm")
    _require(not video.exists(), "video control already exists")
    graph = ("color=c=red:s=648x360:r=15:d=180,"
             "drawbox=x=108:y=0:w=108:h=360:c=0x00ff00:t=fill,"
             "drawbox=x=216:y=0:w=108:h=360:c=blue:t=fill,"
             "drawbox=x=324:y=0:w=108:h=360:c=yellow:t=fill,"
             "drawbox=x=432:y=0:w=108:h=360:c=magenta:t=fill,"
             "drawbox=x=540:y=0:w=108:h=360:c=cyan:t=fill[base];"
             "color=c=white:s=48x48:r=15:d=180[box];"
             # Without an explicit opaque format, overlay negotiates yuva420p
             # with libvpx, whose encoder then refuses to open
             # ("Transparency encoding with auto_alt_ref does not work") and
             # ffmpeg exits 234 (-EINVAL) before writing a packet.
             "[base][box]overlay=x=mod(t*81\\,594):y=220,format=yuv420p[out]")
    c.user(["ffmpeg", "-nostdin", "-v", "error", "-filter_complex", graph,
            "-f", "lavfi", "-i", "aevalsrc=0.18*sin(2*PI*997*t)+0.18*sin(2*PI*1499*t):s=48000:d=180",
            "-map", "[out]", "-map", "0:a", "-c:v", "libvpx", "-deadline", "realtime",
            "-cpu-used", "8", "-b:v", "600k", "-c:a", "libvorbis", str(video)], timeout=18)
    controls = _control_codecs(c, video)
    _require({s["codec_name"] for s in controls["streams"]} == {"vp8", "vorbis"},
             "video control codecs differ")
    return {"status": "prepared-control-only", "video": str(video), "encoded_metadata": controls,
            "color_order": ["red", "green", "blue", "yellow", "magenta", "cyan"],
            "square_size": [48, 48], "square_y": 220, "square_x": "mod(t*81,594)",
            "expected_frequencies_hz": [997, 1499]}


def audio_metrics(samples, rate):
    """Measure actual PCM against both encoded tones and independent off-tone controls."""
    _require(rate == 48000 and len(samples) >= 24000, "short or wrong-rate audio capture")
    values = [v / 32768 for v in samples]
    rms = math.sqrt(sum(v * v for v in values) / len(values))
    amplitudes = {}
    for frequency in (997, 1499, 613, 2203):
        coefficient = 2 * math.cos(2 * math.pi * frequency / rate)
        previous = previous2 = 0.0
        for value in values:
            current = value + coefficient * previous - previous2
            previous2, previous = previous, current
        power = previous * previous + previous2 * previous2 - coefficient * previous * previous2
        amplitudes[str(frequency)] = 2 * math.sqrt(max(0, power)) / len(values)
    signal = min(amplitudes["997"], amplitudes["1499"])
    control = max(amplitudes["613"], amplitudes["2203"], 0.00001)
    return {"rms": rms, "tone_amplitudes": amplitudes, "signal_to_control": signal / control,
            "matches_tones": signal > 0.008 and signal / control > 25,
            "silence": rms < 0.002}


def _monitor(c, args):
    app = args["app"]
    _require(app in APPS and type(args["pid"]) is int, "invalid audio actor")
    proc = Path("/proc") / str(args["pid"])
    _require(proc.stat().st_uid == c.owner.pw_uid, "audio actor ownership changed")
    _require(proc.joinpath("stat").read_text().rsplit(")", 1)[1].split()[19] ==
             str(args["start_ticks"]), "audio actor PID reused")
    inputs = json.loads(c.user(["pactl", "--format=json", "list", "sink-inputs"]).stdout)
    live = [i for i in inputs if not i["corked"]]
    _require(all(str(i["properties"].get("application.process.id")) == str(args["pid"])
                 for i in live), "monitor contaminated by another application's audio")
    sink = c.user(["pactl", "get-default-sink"]).stdout.strip()
    sources = json.loads(c.user(["pactl", "--format=json", "list", "sources"]).stdout)
    monitors = [s for s in sources if s["name"] == sink + ".monitor"]
    _require(len(monitors) == 1, "no unique real output monitor")
    label = args["label"]
    _require(re.fullmatch(r"[a-zA-Z0-9_-]{1,100}", label), "invalid capture label")
    output = _path(c, label + ".wav")
    _require(not output.exists(), "refusing audio capture overwrite")
    c.user(["ffmpeg", "-nostdin", "-v", "error", "-f", "pulse", "-i", sink + ".monitor",
            "-ss", "0.3", "-t", "1.2", "-ac", "1", "-ar", "48000", "-c:a", "pcm_s16le", str(output)], timeout=10)
    with wave.open(str(output), "rb") as stream:
        _require(stream.getsampwidth() == 2 and stream.getnchannels() == 1, "invalid monitor PCM")
        samples = array.array("h", stream.readframes(stream.getnframes()))
        if os.sys.byteorder != "little":
            samples.byteswap()
        measured = audio_metrics(samples, stream.getframerate())
    return {"status": "observed", "actor_pid": args["pid"], "active_sink_inputs": live,
            "sink": sink, "monitor": monitors[0], "capture": str(output),
            "sha256": hashlib.sha256(output.read_bytes()).hexdigest(), **measured}


def _unit_states(c, units):
    rows = []
    for unit in units:
        output = c.user(["systemctl", "--user", "show", unit,
                         "--property=Id,ActiveState,UnitFileState"]).stdout
        row = dict(line.split("=", 1) for line in output.splitlines() if "=" in line)
        _require(row.get("Id") == unit and row.get("ActiveState") in ("active", "inactive") and
                 isinstance(row.get("UnitFileState"), str) and
                 not row["UnitFileState"].startswith("masked"), "unsafe original media unit: " + output)
        rows.append(row)
    return rows


def _restore_units(c, rows):
    active = [row["Id"] for row in rows if row["ActiveState"] == "active"]
    if active:
        c.user(["systemctl", "--user", "start", *active])
    _require(_unit_states(c, [row["Id"] for row in rows]) == rows,
             "original media service/socket state was not restored")


# Both sockets too: a listening pipewire-pulse.socket lets any PulseAudio
# client (gsd-media-keys, run 51460800990) start the whole stack again.
CAMERA_UNITS = ("pipewire.socket", "pipewire-pulse.socket", "pipewire-pulse.service",
                "pipewire.service", "wireplumber.service")
# The audio outage takes the same stack: with only pipewire-pulse stopped,
# Decibels' GStreamer sink fell back to ALSA and kept playing through
# PipeWire (run 51756905775).
AUDIO_UNITS = CAMERA_UNITS


def _audio_service(c, mode):
    state = _state(c)
    if mode == "stop":
        _require(not state["audio_stopped"], "audio service already stopped")
        before = _service_process(c, "pipewire-pulse.service")
        state["audio_before"] = _unit_states(c, AUDIO_UNITS)
        state["audio_process_before"] = before
        state["audio_stopped"] = True
        _save(c, state)
        c.user(["systemctl", "--user", "stop", *AUDIO_UNITS])
        unavailable = c.user(["pactl", "info"], check=False)
        _require(unavailable.returncode != 0, "Pulse backend remained reachable after stop")
        return {"status": "expected-unavailable", "baseline": before,
                "returncode": unavailable.returncode, "stderr": unavailable.stderr}
    _require(mode == "restore" and state["audio_stopped"], "invalid audio service transition")
    _restore_units(c, state["audio_before"])
    info = c.user(["pactl", "info"]).stdout
    state["audio_stopped"] = False
    _save(c, state)
    return {"status": "restored", "info": info,
            "owner": _service_process(c, "pipewire-pulse.service")}


def _playback_devices(pid, proc=Path("/proc")):
    """The ALSA playback devices `pid` holds open."""
    targets = []
    for descriptor in (proc / str(pid) / "fd").iterdir():
        try:
            targets.append(os.readlink(descriptor))
        except FileNotFoundError:  # Closed since the listing.
            continue
    return sorted(t for t in targets if re.fullmatch(r"/dev/snd/pcmC\d+D\d+p", t))


def _audio_service_observe(c, args):
    _require(_state(c)["audio_stopped"], "audio loss observation requires the owned outage")
    _require(args["app"] in ("org.gnome.Decibels", "org.gnome.Showtime")
             and type(args["pid"]) is int, "invalid native audio loss consumer")
    proc = Path("/proc") / str(args["pid"])
    _require(proc.stat().st_uid == c.uid and
             proc.joinpath("stat").read_text().rsplit(")", 1)[1].split()[19] == str(args["start_ticks"]),
             "audio loss consumer identity changed")
    unavailable = c.user(["pactl", "info"], check=False)
    _require(unavailable.returncode != 0, "owned Pulse outage unexpectedly became available")
    def pipewire_dump():
        dump = c.user(["pw-dump"], check=False, timeout=5)
        _require(dump.returncode != 0, "owned PipeWire outage unexpectedly became available")
        return {"returncode": dump.returncode, "stderr": dump.stderr}

    pipewire_unavailable = pipewire_dump()
    # With no PipeWire graph, the app can only play through a kernel device it
    # holds itself. It closes one asynchronously, so sample until it has none
    # or the bound expires. Every sample is returned and the verdict is the
    # host's, so a device that stays open is retained evidence.
    samples = []
    deadline = time.monotonic() + 5
    while True:
        devices = _playback_devices(args["pid"])
        samples.append({"monotonic": time.monotonic(), "open_playback_devices": devices})
        if not devices or time.monotonic() >= deadline:
            break
        time.sleep(0.25)
    return {"actor_pid": args["pid"], "start_ticks": str(args["start_ticks"]),
            "pulse_unavailable": {"returncode": unavailable.returncode, "stderr": unavailable.stderr},
            "pipewire_unavailable": pipewire_unavailable, "open_playback_devices": devices,
            "device_samples": samples, "no_running_original_audio_stream": not devices}


def _scanner_preferences(c):
    result = c.user(["/usr/bin/python", "-c",
        "import json,os; from gi.repository import Gio; "
        "assert os.geteuid() != 0; s=Gio.Settings.new('org.gnome.SimpleScan'); "
        "print(json.dumps({k:s.get_value(k).unpack() for k in "
        "('postproc-enabled','postproc-arguments','postproc-script','document-type',"
        "'photo-dpi','paper-width','paper-height')}))"])
    return json.loads(result.stdout)


def _showtime_position(c, args, history=False):
    bus = "org.mpris.MediaPlayer2.org.gnome.Showtime"
    owner = _owner(c, bus)
    _require(owner["pid"] == args["pid"] and owner["start_ticks"] == str(args["start_ticks"]),
             "Showtime MPRIS readback is not the original native frontend")
    position = _dbus(c, bus, "/org/mpris/MediaPlayer2", "org.freedesktop.DBus.Properties.Get",
                     "org.mpris.MediaPlayer2.Player", "Position")[0]
    if hasattr(position, "unpack"):
        position = position.unpack()
    result = {"owner": owner, "position_us": int(position)}
    if history:
        proc = Path("/proc") / str(args["pid"])
        environment = dict(item.split(b"=", 1) for item in proc.joinpath("environ").read_bytes().split(b"\0")
                           if b"=" in item)
        state_dir = Path(os.fsdecode(environment.get(b"XDG_STATE_HOME", str(c.home / ".local/state").encode())))
        _require(state_dir.is_absolute() and state_dir.resolve().is_relative_to(c.home),
                 "unsafe original native Showtime state directory")
        path = state_dir / "showtime/playback_history.json"
        _require(path.is_file() and not path.is_symlink() and path.stat().st_uid == c.owner.pw_uid,
                 "native Showtime did not persist playback history")
        uri = _path(c, "moving-control.webm").as_uri()
        key = hashlib.sha256(uri.encode()).hexdigest()
        saved = json.loads(path.read_text())[key]
        _require(type(saved) is int and saved >= 60_000_000_000,
                 "native Showtime has no resumable saved position for the actual payload URI")
        result.update(history_file=str(path), saved_position_ns=saved, payload_uri=uri)
    return result


def _library(c):
    owner = _owner(c, INDEX_BUS)
    # LocalSearch 3 names each nfo:FileDataObject by its file URL and keeps
    # that object's own triples (nie:url among them) in tracker:FileSystem;
    # only the extracted nmm:MusicPiece, album and artist live in
    # tracker:Audio. `?f nie:url ?url` inside the Audio graph therefore never
    # matches (run 46155322618: `Results: None` while the file was indexed).
    # The piece's nie:isStoredAs object is the URL itself, as GNOME Music's
    # own queries read it.
    query = ("SELECT ?title ?album ?artist ?url WHERE { GRAPH tracker:Audio { "
             "?song a nmm:MusicPiece ; nie:title ?title ; nmm:musicAlbum ?a ; "
             "nmm:performer ?p ; nie:isStoredAs ?url . ?a nie:title ?album . "
             "?p nmm:artistName ?artist . "
             "FILTER (?title = 'Tuna Media Control') } }")
    service = Path("/usr/share/dbus-1/services/" + INDEX_BUS + ".service")
    _require(service.is_file(), "installed indexer D-Bus activation identity missing")
    if shutil.which("tinysparql") is None:
        raise MediaUnavailable("installed TinySPARQL reader unavailable")
    # TinySPARQL 3.8 renamed tracker3's `sparql` subcommand to `query`
    # (src/cli/tracker-main.c): `tinysparql sparql` exits 1 as unknown.
    result = c.user(["tinysparql", "query", "--dbus-service", INDEX_BUS, "--query", query])
    expected = (Path(_state(c)["music_dir"]) / "native-control.ogg").resolve(strict=True)
    # The indexer crawls its own unresolved $HOME (/home is a symlink to
    # /var/home on this image), so its URL names the same file through
    # another spelling than the resolved fixture path: compare files.
    fields = [line.strip().split(", ") for line in result.stdout.splitlines()[1:] if line.strip()]
    matches = [row for row in fields if len(row) == 4
               and row[:3] == ["Tuna Media Control", "Tuna Native Album", "Tuna Native Artist"]
               and row[3].startswith("file:///")
               and Path(urllib.parse.unquote(urllib.parse.urlsplit(row[3]).path)).resolve() == expected]
    return {"owner": owner, "query": query, "rows": result.stdout, "matches_metadata": len(matches) == 1}


def _index_service(c, mode):
    state = _state(c)
    if mode == "stop":
        _require(not state["index_stopped"], "index service already stopped")
        baseline = _library(c)
        _require(baseline["matches_metadata"], "indexer negative lacks indexed baseline")
        service = Path("/usr/share/dbus-1/services/" + INDEX_BUS + ".service").read_text()
        match = re.search(r"^SystemdService=(.+)$", service, re.M)
        _require(match and match[1] == "localsearch-3.service",
                 "indexer lacks the installed Arch LocalSearch systemd activation owner")
        state["index_unit"] = match[1]
        state["index_before"] = _unit_states(c, [match[1]])
        state["index_process_before"] = baseline["owner"]
        state["index_stopped"] = True
        _save(c, state)
        c.user(["systemctl", "--user", "mask", "--runtime", "--now", match[1]])
        response = _dbus(c, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                         "org.freedesktop.DBus.NameHasOwner", INDEX_BUS)
        _require(response[0] is False, "index service owner survived stop")
        return {"status": "expected-unavailable", "baseline": baseline, "unit": match[1]}
    _require(mode == "restore" and state["index_stopped"], "invalid indexer transition")
    c.user(["systemctl", "--user", "unmask", "--runtime", state["index_unit"]])
    _restore_units(c, state["index_before"])
    state["index_stopped"] = False
    _save(c, state)
    return {"status": "restored", "owner": _owner(c, INDEX_BUS)}


def _pattern_pixel(x, y):
    """The `test` backend's "Color pattern", which the exports are checked against."""
    if y % 5 == 0 or x % 5 == 0:
        return (85, 85, 85)
    band = (y % 30) // 5
    value = (x // 5) & 255
    if band & 1:
        value = 255 - value
    pixel = [0, 0, 0]
    pixel[band // 2] = value
    return tuple(pixel)


_ESCL_NS = ('xmlns:scan="http://schemas.hp.com/imaging/escl/2011/05/03" '
            'xmlns:pwg="http://www.pwg.org/schemas/2010/12/sm"')
# A 100 mm square flatbed at 75 dpi. eSCL sizes are in 1/300 inch, so the whole
# bed is 1180 units and 295 pixels.
_ESCL_CAPABILITIES = (
    f'<?xml version="1.0" encoding="UTF-8"?><scan:ScannerCapabilities {_ESCL_NS}>'
    f'<pwg:Version>2.0</pwg:Version><pwg:MakeAndModel>{SCANNER_NAME}</pwg:MakeAndModel>'
    '<scan:Platen><scan:PlatenInputCaps>'
    '<scan:MinWidth>16</scan:MinWidth><scan:MaxWidth>1180</scan:MaxWidth>'
    '<scan:MinHeight>16</scan:MinHeight><scan:MaxHeight>1180</scan:MaxHeight>'
    '<scan:MaxScanRegions>1</scan:MaxScanRegions><scan:SettingProfiles><scan:SettingProfile>'
    '<scan:ColorModes><scan:ColorMode>Grayscale8</scan:ColorMode>'
    '<scan:ColorMode>RGB24</scan:ColorMode></scan:ColorModes>'
    '<scan:DocumentFormats><pwg:DocumentFormat>image/png</pwg:DocumentFormat></scan:DocumentFormats>'
    '<scan:SupportedResolutions><scan:DiscreteResolutions><scan:DiscreteResolution>'
    '<scan:XResolution>75</scan:XResolution><scan:YResolution>75</scan:YResolution>'
    '</scan:DiscreteResolution></scan:DiscreteResolutions></scan:SupportedResolutions>'
    '</scan:SettingProfile></scan:SettingProfiles></scan:PlatenInputCaps></scan:Platen>'
    '</scan:ScannerCapabilities>')
_ESCL_STATUS = (f'<?xml version="1.0" encoding="UTF-8"?><scan:ScannerStatus {_ESCL_NS}>'
                '<pwg:Version>2.0</pwg:Version><pwg:State>Idle</pwg:State></scan:ScannerStatus>')


def scanner_server(port, mode_file):
    """An eSCL scanner that scans the colour pattern, or fails on request."""
    jobs = {}

    class Handler(http.server.BaseHTTPRequestHandler):
        def reply(self, status, body=b"", kind="text/xml", location=None):
            self.send_response(status)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            if location:
                self.send_header("Location", location)
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            if self.path == "/eSCL/ScannerCapabilities":
                return self.reply(200, _ESCL_CAPABILITIES.encode())
            if self.path == "/eSCL/ScannerStatus":
                return self.reply(200, _ESCL_STATUS.encode())
            parts = self.path.split("/")
            # A platen job has one page: the next request after it finds none.
            if parts[-1] != "NextDocument" or len(parts) < 3 or parts[-2] not in jobs:
                return self.reply(404)
            width, height, gray = jobs.pop(parts[-2])
            if Path(mode_file).read_text().strip() == "io-error":
                return self.reply(500)
            from PIL import Image
            page = Image.new("RGB", (width, height))
            page.putdata([_pattern_pixel(x, y) for y in range(height) for x in range(width)])
            output = io.BytesIO()
            (page.convert("L") if gray else page).save(output, "PNG")
            return self.reply(200, output.getvalue(), "image/png")

        def do_POST(self):
            request = self.rfile.read(int(self.headers["Content-Length"])).decode()

            def setting(name):
                found = re.search(rf"<(?:\w+:)?{name}>([^<]+)<", request)
                _require(found is not None, "scan request has no " + name)
                return found.group(1)

            size = [int(setting(name)) * int(setting(axis + "Resolution")) // 300
                    for name, axis in (("Width", "X"), ("Height", "Y"))]
            _require(all(0 < side <= 295 for side in size), "scan request outside the bed")
            job = str(time.monotonic_ns())
            jobs[job] = (*size, setting("ColorMode") == "Grayscale8")
            self.reply(201, location=f"http://{self.headers['Host']}/eSCL/ScanJobs/{job}")

        def do_DELETE(self):
            self.reply(200)

    return http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)


def _start_scanner(c):
    if c.user(["systemctl", "--user", "is-active", "--quiet", SCANNER_UNIT],
              check=False).returncode:
        c.user(["systemd-run", "--user", "--collect", "--quiet", "--unit=" + SCANNER_UNIT,
                "/usr/bin/python", str(Path(__file__).resolve()), "scanner",
                str(SCANNER_PORT), str(SANE_DIR / "scanner-mode")])
    deadline = time.monotonic() + 10
    while True:
        connection = http.client.HTTPConnection("127.0.0.1", SCANNER_PORT, timeout=2)
        try:
            connection.request("GET", "/eSCL/ScannerStatus")
            if connection.getresponse().status == 200:
                return
        except OSError:
            if time.monotonic() >= deadline:
                raise MediaUnavailable("emulated eSCL scanner did not start")
        finally:
            connection.close()
        time.sleep(0.1)


def _sane(c, mode):
    _require(_state(c)["sane_owned"], "SANE configuration is not owned by this run")
    _require(mode in ("ready", "missing", "io-error"), "invalid SANE condition")
    _require(not SANE_DIR.is_symlink() and SANE_DIR.is_dir(), "unsafe SANE fixture")
    config = "[devices]\n"
    if mode != "missing":
        config += f'"{SCANNER_NAME}" = http://127.0.0.1:{SCANNER_PORT}/eSCL, eSCL\n'
    config += "[options]\ndiscovery = disable\n"
    _owned(c, SANE_DIR / "dll.conf", "airscan\n")
    _owned(c, SANE_DIR / "airscan.conf", config)
    _owned(c, SANE_DIR / "scanner-mode", mode + "\n")
    _start_scanner(c)
    devices = c.user(["env", "SANE_CONFIG_DIR=" + str(SANE_DIR), "scanimage", "-L"], timeout=10)
    if mode == "missing":
        _require("airscan:" not in devices.stdout, "SANE device loss control ineffective")
    elif SCANNER_NAME not in devices.stdout:
        raise MediaUnavailable("emulated eSCL scanner unavailable: " + devices.stdout)
    return {"status": "control-configured", "condition": mode, "devices": devices.stdout,
            "config": config, "emulated": True, "physical_scanner_qualified": False}


def sane_pattern(image, tolerance=0, expected_size=None):
    """Validate every driver pixel, including page edges and gray separators."""
    image = image.convert("RGB")
    _require(image.width >= 200 and image.height >= 200, "short scanned raster")
    if expected_size is not None:
        _require(image.size == tuple(expected_size), "native scanned raster geometry differs from the device control")
    errors = [0] * 256
    total = 0
    for y in range(image.height):
        for x in range(image.width):
            expected = _pattern_pixel(x, y)
            for actual, wanted in zip(image.getpixel((x, y)), expected):
                error = abs(actual - wanted)
                errors[error] += 1
                total += error
    count = image.width * image.height * 3
    mean, cumulative = total / count, 0
    for percentile, frequency in enumerate(errors):
        cumulative += frequency
        if cumulative > int(count * .95):
            break
    _require(mean <= tolerance and percentile <= max(1, tolerance * 3),
             f"export is not the consumed SANE RGB pattern: mean={mean}, p95={percentile}")
    return {"width": image.width, "height": image.height, "samples": count // 3,
            "decoded_rgb_sha256": hashlib.sha256(image.tobytes()).hexdigest(),
            "mean_absolute_error": mean, "p95_error": percentile,
            "reference": SOURCES["sane_pattern"], "emulated": True}


def _scan_export(c, args):
    from PIL import Image
    relative = args["relative"]
    _require(re.fullmatch(r"scan-[a-z0-9-]+\.(png|pdf)", relative), "invalid scan export path")
    path = _path(c, relative)
    _require(path.is_file() and path.stat().st_uid == c.owner.pw_uid, "scan export missing/wrong owner")
    # Simple Scan's Automatic page choice asks for the whole bed, which the
    # emulated scanner declares as 1180/300 inch: 295 pixels at 75 dpi.
    expected_size = (295, 295)
    if path.suffix == ".png":
        with Image.open(path) as image:
            _require(image.mode == "RGB", "native scanner PNG is not its 8-bit RGB device payload")
            observation = sane_pattern(image, expected_size=expected_size)
    else:
        info = c.user(["pdfinfo", str(path)], timeout=5).stdout
        _require(re.search(r"^Pages:\s+1\s*$", info, re.M) is not None,
                 "native scanner PDF does not contain exactly one document page")
        prefix = _path(c, relative + "-embedded")
        c.user(["pdfimages", "-png", str(path), str(prefix)], timeout=5)
        images = sorted(prefix.parent.glob(prefix.name + "-*.png"))
        _require(len(images) == 1, "scanner PDF does not contain exactly the single scanned raster")
        with Image.open(images[0]) as image:
            embedded = sane_pattern(image, expected_size=expected_size)
        # Independently render the PDF page as well, rejecting hidden/unpainted XObjects.
        rendered = _path(c, relative + "-rendered")
        # pdftocairo, not pdftoppm: Splash draws this image one pixel larger than
        # its page, which drifted the 5 px grid (mean error 26 on a correct PDF).
        c.user(["pdftocairo", "-singlefile", "-r", "75", "-png", str(path), str(rendered)], timeout=5)
        with Image.open(str(rendered) + ".png") as image:
            # PDF decimal point rounding/antialiasing is bounded separately from PNG exactness.
            observation = {"embedded": embedded,
                           "rendered": sane_pattern(image, tolerance=22, expected_size=expected_size),
                           "pdfinfo": info}
    return {"status": "observed", "file": str(path), "payload": observation,
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
            "physical_scanner_qualified": False}


def _service_process(c, unit):
    output = c.user(["systemctl", "--user", "show", unit,
                     "--property=ActiveState,MainPID,ExecMainStartTimestampMonotonic"]).stdout
    state = dict(line.split("=", 1) for line in output.splitlines() if "=" in line)
    _require(state["ActiveState"] == "active" and int(state["MainPID"]) > 0,
             "required media service unavailable: " + unit + " " + output)
    proc = Path("/proc") / state["MainPID"]
    _require(proc.stat().st_uid == c.owner.pw_uid, "media service has wrong native owner")
    exe = proc.joinpath("exe").resolve(strict=True)
    return {"unit": unit, "state": state, "uid": proc.stat().st_uid, "exe": str(exe),
            "package": c.command(["pacman", "-Qqo", str(exe)]).stdout.strip(),
            "start_ticks": proc.joinpath("stat").read_text().rsplit(")", 1)[1].split()[19]}


CAMERA_CAPTURE_MARK = "# tuna-core-apps camera output capture\n"


def _camera_capture(c, mode, system=Path("/usr/share/applications")):
    """Send the stdout and stderr of the next Snapshot launches to the journal.

    The shell starts applications with both on /dev/null, so nothing Snapshot
    logs can be read back. A per-user copy of its desktop entry runs it under
    systemd-cat, which execs it in the same process: the launch stays the
    ordinary one from the overview. "restore" only deletes that copy.
    """
    name = "org.gnome.Snapshot.desktop"
    override = c.home / ".local/share/applications" / name

    def user_file(operation, path, data=None):
        c.user(["python3", "-c", _USER_FILE, operation, str(path)], input=data)

    if mode == "restore":
        if override.is_file() and override.read_text().startswith(CAMERA_CAPTURE_MARK):
            user_file("remove", override)
        return {"status": "restored"}
    _require(mode == "install" and not override.exists(), "Snapshot already has a user desktop entry")
    entry, count = re.subn(r"(?m)^Exec=", "Exec=systemd-cat --identifier=tuna-camera-consumer -- ",
                           (system / name).read_text())
    _require(count, "Snapshot desktop entry has no Exec line")
    if not override.parent.is_dir():
        for directory in (override.parents[2], override.parents[1], override.parent):
            user_file("directory", directory)
        # The shell's monitor of a directory that did not exist polls for it.
        time.sleep(5)
    user_file("write", override, CAMERA_CAPTURE_MARK + entry)
    return {"status": "installed", "desktop_file": str(override)}


def _output_in_journal(process):
    """Whether stdout and stderr are both the journal stream systemd-cat opened."""
    try:
        environment = (process / "environ").read_bytes().split(b"\0")
        outputs = {"%d:%d" % (row.st_dev, row.st_ino)
                   for row in ((process / "fd" / number).stat() for number in ("1", "2"))}
    except OSError:
        return False
    return any(outputs == {item[len(b"JOURNAL_STREAM="):].decode()}
               for item in environment if item.startswith(b"JOURNAL_STREAM="))


def _camera_process(c, pid, since, proc=Path("/proc")):
    """Where each thread of the camera consumer waits, and what it logged.

    A frame cannot tell a hung main loop from a stream that stalled without
    an error; the thread states and the app's own journal lines can. Either
    one is kept when the other cannot be read; an exited consumer has no
    threads left and its journal still reads. The journal is read from
    `since` (the stop of the backend), and says nothing about an error unless
    output_in_journal shows that the consumer's own output reaches it.
    """
    _require(type(pid) is int and type(since) is int, "invalid camera consumer")
    gone = (FileNotFoundError, ProcessLookupError)  # ENOENT, or ESRCH once opened
    threads = []
    try:
        tasks = sorted((proc / str(pid) / "task").iterdir(), key=lambda path: int(path.name))
    except gone:
        tasks = []
    for task in tasks:
        try:
            stat = (task / "stat").read_text()
            threads.append({"tid": int(task.name), "comm": (task / "comm").read_text().strip(),
                            "state": stat.rsplit(")", 1)[1].split()[0],
                            "wchan": (task / "wchan").read_text().strip()})
        except gone:
            continue  # the thread ended while it was being read
    seen = {"threads": threads, "output_in_journal": _output_in_journal(proc / str(pid))}
    try:
        # --all: Snapshot colours its log, which journalctl otherwise hides as blob data.
        seen["journal"] = c.command(["journalctl", "-b", "_PID=%d" % pid, "--since=@%d" % since,
                                     "--all", "--no-pager", "-o", "cat"]).stdout
    except Exception as error:
        seen.update(journal=repr(error)[:2000], journal_unreadable=True)
    return seen


def _camera_service(c, mode):
    state = _state(c)
    services = ("pipewire.service", "wireplumber.service")
    if mode == "status":
        output = c.user(["systemctl", "--user", "show", *CAMERA_UNITS,
                         "--property=Id,ActiveState,MainPID"]).stdout
        return {"units": [dict(line.split("=", 1) for line in block.splitlines() if "=" in line)
                          for block in output.strip().split("\n\n")]}
    if mode == "stop":
        _require(not state["camera_stopped"], "camera backend already stopped")
        before = [_service_process(c, unit) for unit in services]
        _require([row["package"] for row in before] == ["pipewire", "wireplumber"],
                 "camera services do not belong to normal native packages")
        state["camera_before"] = before
        state["camera_units_before"] = _unit_states(c, CAMERA_UNITS)
        state["camera_stopped"] = True
        _save(c, state)
        stopped_at = int(time.time())
        c.user(["systemctl", "--user", "stop", *CAMERA_UNITS])
        observed = c.user(["systemctl", "--user", "show", *CAMERA_UNITS,
                          "--property=Id,ActiveState,MainPID"]).stdout
        _require(observed.count("ActiveState=inactive") == len(CAMERA_UNITS),
                 "real camera backend did not stop: " + observed)
        return {"status": "expected-service-unavailable", "baseline": before, "stopped_at": stopped_at,
                "stopped": observed, "portal_owner": _owner(c, "org.freedesktop.portal.Desktop")}
    _require(mode == "restore" and state["camera_stopped"], "invalid camera service restore")
    _restore_units(c, state["camera_units_before"])
    after = [_service_process(c, unit) for unit in services]
    _require(all((a["state"]["MainPID"], a["start_ticks"]) !=
                 (b["state"]["MainPID"], b["start_ticks"])
                 for a,b in zip(after, state["camera_before"])),
             "camera service restart retained original process identity")
    state["camera_stopped"] = False
    _save(c, state)
    return {"status": "restored", "new_backend_processes": after}


def _scanner_backend(c, args):
    _require(type(args["pid"]) is int, "invalid scanner process")
    proc = Path("/proc") / str(args["pid"])
    _require(proc.stat().st_uid == c.owner.pw_uid and
             proc.joinpath("stat").read_text().rsplit(")", 1)[1].split()[19] == str(args["start_ticks"]),
             "scanner consumer identity changed")
    exe = proc.joinpath("exe").resolve(strict=True)
    _require(c.command(["pacman", "-Qqo", str(exe)]).stdout.strip() == "simple-scan",
             "scanner consumer is not the installed native application")
    environment = dict(item.split(b"=", 1) for item in proc.joinpath("environ").read_bytes().split(b"\0")
                       if b"=" in item)
    _require(environment.get(b"SANE_CONFIG_DIR") == str(SANE_DIR).encode(),
             "normal scanner desktop process did not inherit the supported SANE fixture directory")
    paths = sorted({line.split()[-1] for line in proc.joinpath("maps").read_text().splitlines()
                    if "/sane/libsane-airscan.so" in line})
    _require(len(paths) == 1, "native scanner did not load the packaged eSCL backend")
    package = c.command(["pacman", "-Qqo", paths[0]]).stdout.strip()
    _require(package == "sane-airscan", "eSCL backend is not the normal packaged SANE driver")
    return {"native_pid": args["pid"], "driver": paths[0], "package": package,
            "sane_config_dir": str(SANE_DIR), "service_applicability":
                "Simple Scan calls libsane-airscan in-process, which talks to an emulated eSCL "
                "scanner on loopback; no physical scanner is claimed.",
            "emulated": True, "physical_scanner_qualified": False}


def _camera_device(c, mode):
    state = _state(c)
    driver = Path("/sys/bus/platform/drivers/vivid")
    if mode == "prepare":
        _require(not state["vivid_owned"], "Vivid load already journaled")
        _require(not Path("/sys/module/vivid").exists() and not Path(CAMERA).exists(),
                 "refusing pre-existing Vivid/device ownership")
        located = c.command(["modinfo", "-n", "vivid"], check=False)
        if located.returncode:
            raise MediaUnavailable("running original kernel lacks the Vivid module: " + located.stderr)
        module = str(Path(located.stdout.strip()).resolve(strict=True))
        _require(module.startswith("/usr/lib/modules/" + os.uname().release + "/"),
                 "Vivid is not from the running original kernel module archive")
        package = c.command(["pacman", "-Qqo", module]).stdout.strip()
        _require(package == "linux", "Vivid is not owned by the original native linux package")
        metadata = Path(module).stat()
        _require(metadata.st_uid == 0 and not metadata.st_mode & 0o022,
                 "Vivid module archive is not an immutable installed source")
        state["vivid_original"] = {"module_present": False, "device_present": False}
        state["vivid_module"] = {"path": module, "package": package,
                                  "sha256": hashlib.sha256(Path(module).read_bytes()).hexdigest()}
        state["vivid_owned"] = True
        state["vivid_bound"] = True
        # Journal responsibility and source BEFORE modprobe: a failed or timed
        # out load must still leave cleanup able to unload its actual effects.
        _save(c, state)
        c.command(["modprobe", "vivid", "n_devs=1", "node_types=1", "num_inputs=1",
                   "input_types=0", "vid_cap_nr=42"])
        devices = [p.name for p in driver.iterdir()
                   if re.fullmatch(r"vivid\.\d+", p.name) and p.is_symlink()]
        _require(len(devices) == 1, "no unique fixture-owned Vivid platform device")
        state["vivid_platform"] = devices[0]
        _save(c, state)
    elif mode == "remove":
        _require(state["vivid_owned"] and state["vivid_bound"], "Vivid is not fixture-bound")
        state["vivid_bound"] = False
        _save(c, state)
        c.command(["tee", str(driver / "unbind")], input=state["vivid_platform"] + "\n")
        _require(not Path(CAMERA).exists(), "Vivid device survived actual driver unbind")
        return {"status": "expected-device-unavailable", "device": CAMERA,
                "platform": state["vivid_platform"], "emulated": True}
    elif mode == "restore":
        _require(state["vivid_owned"] and not state["vivid_bound"], "invalid Vivid rebind")
        state["vivid_bound"] = True
        _save(c, state)
        c.command(["tee", str(driver / "bind")], input=state["vivid_platform"] + "\n")
    else:
        raise ValueError("unknown camera device transition")
    identity = c.command(["v4l2-ctl", "--device", CAMERA, "--all"]).stdout
    _require("vivid" in identity.lower() and Path(CAMERA).exists(), "named Vivid camera unavailable")
    return {"status": "available", "device": CAMERA, "identity": identity,
            "module": state["vivid_module"], "emulated": True,
            "physical_camera_qualified": False}


def _camera_pattern(c, mode):
    _require(_state(c)["vivid_owned"], "camera control requires fixture-owned Vivid")
    _require(mode in ("bars", "white"), "invalid Vivid payload control")
    controls = c.command(["v4l2-ctl", "--device", CAMERA, "--list-ctrls-menus"]).stdout
    menu = re.search(r"test_pattern\s.*?(?=\n\s*\w+\s+0x|\Z)", controls, re.S)
    _require(menu is not None, "Vivid test_pattern control unavailable")
    desired = "100% Colorbar" if mode == "bars" else "100% White"
    choice = re.search(r"^\s*(\d+):\s*" + re.escape(desired) + r"\s*$", menu[0], re.M)
    _require(choice is not None, "Vivid lacks named pattern " + desired)
    c.command(["v4l2-ctl", "--device", CAMERA, "--set-ctrl", "test_pattern=" + choice[1]])
    readback = c.command(["v4l2-ctl", "--device", CAMERA, "--get-ctrl", "test_pattern"]).stdout
    _require(re.search(r"test_pattern:\s*" + choice[1] + r"\b", readback) is not None,
             "Vivid pattern control did not take effect")
    return {"status": "control-configured", "pattern": desired, "readback": readback,
            "emulated": True}


def camera_pixels(image, mode):
    image = image.convert("RGB")
    _require(image.width >= 300 and image.height >= 200, "camera output too small")
    pixels = [image.getpixel((x, y)) for y in range(image.height // 4, image.height * 3 // 4, 7)
              for x in range(image.width // 10, image.width * 9 // 10, 7)]
    white_fraction = sum(min(p) > 225 for p in pixels) / len(pixels)
    if mode == "white":
        _require(white_fraction > .97, "captured image is not Vivid's white control")
        return {"pattern": "100% White", "white_fraction": white_fraction}
    _require(mode == "bars", "unknown camera pixel expectation")
    palette = [(255,255,255), (255,255,0), (0,255,255), (0,255,0),
               (255,0,255), (255,0,0), (0,0,255), (0,0,0)]
    # Webcam preview may mirror; exported photo must still contain all eight ordered bars.
    rows = []
    for y in (image.height // 3, image.height // 2, image.height * 2 // 3):
        colors = [image.getpixel((int(image.width * (i + .5) / 8), y)) for i in range(8)]
        error = min(sum(abs(a-b) for p,q in zip(colors, order) for a,b in zip(p,q)) / 24
                    for order in (palette, list(reversed(palette))))
        rows.append(error)
    _require(max(rows) < 32 and white_fraction < .3, "captured photo lacks ordered Vivid colorbars")
    return {"pattern": "100% Colorbar", "row_mean_errors": rows, "white_fraction": white_fraction}


def _camera_files(c, args):
    from PIL import Image
    state = _state(c)
    directory = Path(state["pictures"])
    old = set(state["old_photos"])
    files = sorted(p for p in directory.glob("*") if str(p) not in old and p.is_file())
    after = args.get("after", [])
    _require(isinstance(after, list) and all(isinstance(p, str) for p in after), "invalid photo baseline")
    files = [p for p in files if str(p) not in after]
    if args.get("mode") == "inventory":
        return {"files": [str(p) for p in files]}
    _require(len(files) == 1, "expected exactly one new native camera output")
    path = files[0]
    _require(path.stat().st_uid == c.owner.pw_uid and not path.is_symlink(), "wrong photo owner")
    with Image.open(path) as image:
        measured = camera_pixels(image, args["mode"])
    return {"status": "observed", "file": str(path), "payload": measured,
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
            "physical_camera_qualified": False}




def _cleanup_vivid(c):
    state = _state(c)
    # Unloading the wholly owned module also removes a still-bound platform
    # device. Do not depend on a post-modprobe platform receipt: load may have
    # succeeded immediately before a failed/retired guest operation.
    if Path("/sys/module/vivid").exists():
        c.command(["modprobe", "-r", "vivid"])
    _require(not Path("/sys/module/vivid").exists() and not Path(CAMERA).exists(),
             "fixture-owned Vivid effects remain after cleanup")
    state["vivid_owned"] = False
    state["vivid_bound"] = False
    _save(c, state)


def _cleanup_permission(c):
    state = _state(c)
    original = state["permission"]
    old = original["permissions"]
    if old is None:
        _permission(c, "delete")
        current = _permission(c, "read")
        if not original["entry_exists"] and not current["all_permissions"] and current["entry_exists"]:
            _dbus(c, "org.freedesktop.impl.portal.PermissionStore",
                  "/org/freedesktop/impl/portal/PermissionStore",
                  "org.freedesktop.impl.portal.PermissionStore.Delete", "devices", "camera")
    else:
        _permission(c, "set", old[0])
    current = _permission(c, "read")
    _require(current["permissions"] == old, "original native camera permission was not restored")
    _require(original["entry_exists"] or current["all_permissions"] or not current["entry_exists"],
             "fixture-created empty camera permission entry remains")
    state["permission_owned"] = False
    _save(c, state)


def _cleanup_sane(c):
    state = _state(c)
    c.user(["systemctl", "--user", "stop", SCANNER_UNIT], check=False)
    for name in SCANNER_FILES:
        _user_file(c, "remove", SANE_DIR / name)
    state["sane_owned"] = False
    _save(c, state)


def _cleanup(c):
    if not c.control_exists("media-state"):
        return {"status": "no-owned-effects-preparation-not-reached"}
    _state(c)  # Malformed/missing authority fails closed, never means restored.
    errors = []
    for flag, restore in (
            ("audio_stopped", lambda: _audio_service(c, "restore")),
            ("index_stopped", lambda: _index_service(c, "restore")),
            ("camera_stopped", lambda: _camera_service(c, "restore")),
            ("vivid_owned", lambda: _cleanup_vivid(c)),
            ("permission_owned", lambda: _cleanup_permission(c)),
            ("sane_owned", lambda: _cleanup_sane(c))):
        if _state(c)[flag]:
            try:
                restore()
            except Exception as error:
                # A failed restoration must not strand independent owned
                # module/service effects. Retain failure, never report green.
                errors.append(flag + ": " + str(error))
    try:
        _camera_capture(c, "restore")
    except Exception as error:
        errors.append("camera capture: " + str(error))
    if errors:
        raise RuntimeError("media cleanup incomplete: " + "; ".join(errors))
    state = _state(c)
    state["restored"] = True
    _save(c, state)
    return {"status": "restored", "installed_signed_release_qualified": False}


_GPRS = ("r15", "r14", "r13", "r12", "rbp", "rbx", "r11", "r10", "r9", "r8", "rax", "rcx",
         "rdx", "rsi", "rdi", "orig_rax", "rip", "cs", "eflags", "rsp")


def _core_report(data):
    """Fault, registers and code of one x86-64 ELF core.

    The image ships no debugger, so the core's own notes are read: the
    signal's fault address (NT_SIGINFO), each thread's registers
    (NT_PRSTATUS, struct elf_prstatus: pr_cursig at 12, pr_pid at 32,
    pr_reg at 112) and the file mappings (NT_FILE); anonymous memory is
    the PT_LOAD segments. Addresses are resolved to their mapping, and the
    faulting thread's code and stack are copied for offline disassembly.
    """
    import struct
    _require(data[:6] == b"\x7fELF\x02\x01" and struct.unpack_from("<H", data, 18)[0] == 62,
             "core is not an x86-64 little-endian ELF64 file")
    phoff, = struct.unpack_from("<Q", data, 32)
    phentsize, phnum = struct.unpack_from("<HH", data, 54)
    loads, threads, files, siginfo = [], [], [], None
    for index in range(phnum):
        kind, flags, offset, vaddr, _, filesz, memsz, _ = struct.unpack_from("<IIQQQQQQ", data, phoff + index * phentsize)
        if kind == 1:
            perm = "".join(letter for bit, letter in ((4, "r"), (2, "w"), (1, "x")) if flags & bit)
            loads.append({"start": vaddr, "end": vaddr + memsz, "flags": perm, "offset": offset, "filesz": filesz})
        elif kind == 4:
            cursor = offset
            while cursor + 12 <= offset + filesz:
                namesz, descsz, note = struct.unpack_from("<III", data, cursor)
                desc = cursor + 12 + (namesz + 3) // 4 * 4
                if note == 1:
                    regs = struct.unpack_from("<20Q", data, desc + 112)
                    threads.append({"pid": struct.unpack_from("<i", data, desc + 32)[0],
                                    "cursig": struct.unpack_from("<h", data, desc + 12)[0],
                                    "regs": dict(zip(_GPRS, regs))})
                elif note == 0x53494749:
                    signo, _, code = struct.unpack_from("<iii", data, desc)
                    siginfo = {"signo": signo, "code": code, "addr": struct.unpack_from("<Q", data, desc + 16)[0]}
                elif note == 0x46494C45:
                    count, page = struct.unpack_from("<QQ", data, desc)
                    names = data[desc + 16 + count * 24:desc + descsz].split(b"\0")
                    for entry in range(count):
                        start, end, pgoff = struct.unpack_from("<QQQ", data, desc + 16 + entry * 24)
                        files.append({"start": start, "end": end, "offset": pgoff * page,
                                      "path": names[entry].decode(errors="replace")})
                cursor = desc + (descsz + 3) // 4 * 4
    _require(siginfo is not None and threads, "core lacks its signal or thread registers")

    def where(address):
        for row in files:
            if row["start"] <= address < row["end"]:
                return {"path": row["path"], "offset": hex(address - row["start"] + row["offset"])}
        for row in loads:
            if row["start"] <= address < row["end"]:
                return {"anonymous": hex(row["start"]), "size": row["end"] - row["start"], "perm": row["flags"],
                        "dumped": row["filesz"] > 0, "at": hex(address - row["start"])}
        below = max((row for row in loads if row["end"] <= address), key=lambda row: row["end"], default=None)
        above = min((row for row in loads if row["start"] > address), key=lambda row: row["start"], default=None)
        return {"unmapped": True, "below_end": below and hex(below["end"]), "above_start": above and hex(above["start"])}

    def read(address, size):
        for row in loads:
            if row["start"] <= address and address + size <= row["start"] + row["filesz"]:
                start = row["offset"] + address - row["start"]
                return data[start:start + size]
        return None

    faulting = next((t for t in threads if t["cursig"] == siginfo["signo"]), threads[0])
    rip, rsp = faulting["regs"]["rip"], faulting["regs"]["rsp"]
    code_start = rip - 256 if read(rip - 256, 320) is not None else rip
    code = read(code_start, rip + 64 - code_start)
    stack = read(rsp, 256)
    return {"signal": {**siginfo, "addr": hex(siginfo["addr"]), "mapping": where(siginfo["addr"])},
            "faulting_thread": faulting["pid"],
            "registers": {name: {"value": hex(value), "mapping": where(value)} for name, value in faulting["regs"].items()
                          if name not in ("cs", "eflags", "orig_rax")},
            "code": {"start": hex(code_start), "hex": code.hex()} if code else None,
            "stack_qwords": [{"value": hex(value), "mapping": where(value)}
                             for value in struct.unpack_from("<32Q", stack)] if stack else None,
            "threads_with_signal": [t["pid"] for t in threads if t["cursig"]],
            "other_thread_rips": {t["pid"]: where(t["regs"]["rip"]) for t in threads if t is not faulting},
            "mapping_count": {"file": len(files), "anonymous": len(loads)}}


def _crash_reports(c):
    """The session user's crashed processes this boot, read from systemd-coredump.

    Diagnostic evidence for a failed consumer only, never a result: the
    image has no debugger, so each core's fault is reported from its own
    notes (_core_report) for offline symbolization.
    """
    listed = c.command(["coredumpctl", "--no-pager", "--json=short", "list"], check=False)
    if listed.returncode:
        return {"cores": [], "coredumpctl": listed.stderr.strip()}
    rows = [row for row in json.loads(listed.stdout) if row.get("uid") == c.owner.pw_uid and row.get("corefile") == "present"]
    reports = []
    for row in sorted(rows, key=lambda row: row["time"])[-3:]:
        # On disk, not /run: a core is hundreds of MiB and /run is RAM.
        core = Path("/var/tmp/tuna-core-apps-crash.core")
        try:
            c.command(["coredumpctl", "--no-pager", "dump", str(row["pid"]), "--output=" + str(core)])
            with core.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
                report = _core_report(data)
        except Exception as error:
            report = {"error": str(error)}
        finally:
            core.unlink(missing_ok=True)
        reports.append({"pid": row["pid"], "exe": row.get("exe"), "signal": row.get("sig"), "time": row["time"], **report})
    return {"cores": reports}


def _camera_planes(fmt):
    """Byte ranges of each plane in one V4L2 capture buffer (single-buffer layouts)."""
    height, line, size = fmt["height"], fmt["bytesperline"], fmt["sizeimage"]
    luma = line * height
    if fmt["fourcc"] in ("YU12", "YV12"):
        chroma = (line // 2) * (height // 2)
        return [("Y", 0, luma), ("Cb" if fmt["fourcc"] == "YU12" else "Cr", luma, chroma),
                ("Cr" if fmt["fourcc"] == "YU12" else "Cb", luma + chroma, chroma)]
    if fmt["fourcc"] in ("NV12", "NV21"):
        return [("Y", 0, luma), ("CbCr", luma, line * (height // 2))]
    return [("packed", 0, size)]


def _snapshot_crash_record(c, pid, rows):
    """One stored Snapshot core, set against the Vivid buffer it was sampling.

    Shared record for a departed camera consumer and for a launch that died
    before owning its application bus: the journal entry, the core's own
    fault notes, the capture format, and the camera buffer plane the fault
    falls in. The caller decides by the exact signature; nothing here
    accepts the crash.
    """
    from native import crash_journal
    journal = crash_journal(c, pid)
    if journal is None:
        return {"ready": False}
    _require(len(rows) == 1, "camera consumer has no unique stored core")
    core = Path("/var/tmp/tuna-core-apps-crash.core")
    try:
        c.command(["coredumpctl", "--no-pager", "dump", str(pid), "--output=" + str(core)])
        with core.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
            report = _core_report(data)
    finally:
        core.unlink(missing_ok=True)
    text = c.command(["v4l2-ctl", "--device", CAMERA, "--get-fmt-video"]).stdout
    def field(pattern):
        found = re.search(pattern, text)
        _require(found is not None, "Vivid capture format unreadable: " + text)
        return found
    size = field(r"Width/Height\s*:\s*(\d+)/(\d+)")
    fmt = {"width": int(size[1]), "height": int(size[2]),
           "fourcc": field(r"Pixel Format\s*:\s*'(\w{4})'")[1],
           "bytesperline": int(field(r"Bytes per Line\s*:\s*(\d+)")[1]),
           "sizeimage": int(field(r"Size Image\s*:\s*(\d+)")[1])}
    fault = report["signal"]
    plane = None
    if fault["mapping"].get("unmapped") and fault["mapping"]["above_start"] is not None:
        span = -(-fmt["sizeimage"] // mmap.PAGESIZE) * mmap.PAGESIZE
        offset = int(fault["addr"], 16) - (int(fault["mapping"]["above_start"], 16) - span)
        plane = next(({"plane": name, "buffer_offset": offset, "plane_offset": start}
                      for name, start, length in _camera_planes(fmt) if start <= offset < start + length), None)
    return {"ready": True, "journal": journal, "core": report, "camera_format": fmt,
            "faulting_rip_mapping": report["registers"]["rip"]["mapping"], "unmapped_buffer_plane": plane}


def _camera_crash(c, a):
    """A departed Snapshot's fault, set against the Vivid buffer it was sampling.

    Diagnostic evidence for the one Mesa llvmpipe use-after-unmap Snapshot
    hits on software GL (docs/upstream-reports/mesa-llvmpipe-dmabuf-unmap.md):
    PipeWire exports Vivid's buffers O_RDONLY, llvmpipe's own import maps
    dma-bufs read-write and fails, and the fallback display target is
    munmapped on the next sampler bind while a queued scene still reads it.
    The fault then lies in the hole one camera buffer left right below the
    next mapping. The caller decides; nothing here accepts the crash.
    """
    _require(type(a["pid"]) is int and type(a["start_ticks"]) is int, "invalid camera consumer")
    try:
        fields = Path(f"/proc/{a['pid']}/stat").read_text().rsplit(")", 1)[1].split()
        _require(fields[0] == "Z" or int(fields[19]) != a["start_ticks"], "camera consumer is still running")
    except FileNotFoundError:
        pass
    rows = [row for row in json.loads(c.command(["coredumpctl", "--no-pager", "--json=short", "list",
                                                  str(a["pid"])]).stdout)
            if row.get("uid") == c.owner.pw_uid and row.get("corefile") == "present"]
    return _snapshot_crash_record(c, a["pid"], rows)


def _camera_launch_crash(c):
    """A Snapshot launch that died before owning its application bus.

    discover then reports application-bus-not-owned, which is correct: the
    process is gone. The newest stored Snapshot core of this boot identifies
    the launch crash; the caller decides by its exact signature, and nothing
    here accepts the crash.
    """
    rows = [row for row in json.loads(c.command(["coredumpctl", "--no-pager", "--json=short", "list"]).stdout)
            if row.get("uid") == c.owner.pw_uid and row.get("corefile") == "present"
            and (row.get("exe") or "").rsplit("/", 1)[-1] == "snapshot"]
    if not rows:
        return {"ready": False}
    pid = sorted(rows, key=lambda row: row["time"])[-1]["pid"]
    return _snapshot_crash_record(c, pid, [row for row in rows if row["pid"] == pid])


def dispatch(operation, arguments, context):
    """Finite typed operations only; no caller-supplied commands, buses, devices or code."""
    c, a = context, arguments
    if operation == "prepare-inventory":
        return _prepare(c)
    if operation == "prepare-audio":
        return _prepare_audio(c)
    if operation == "prepare-video":
        return _prepare_video(c)
    if operation == "monitor":
        return _monitor(c, a)
    if operation == "audio-service":
        return _audio_service(c, a["mode"])
    if operation == "audio-service-observe":
        return _audio_service_observe(c, a)
    if operation == "showtime-position":
        return _showtime_position(c, a)
    if operation == "showtime-history":
        return _showtime_position(c, a, history=True)
    if operation == "library":
        return _library(c)
    if operation == "index-service":
        return _index_service(c, a["mode"])
    if operation == "sane":
        return _sane(c, a["mode"])
    if operation == "scanner-preferences":
        return _scanner_preferences(c)
    if operation == "scan-export":
        return _scan_export(c, a)
    if operation == "scanner-backend":
        return _scanner_backend(c, a)
    if operation == "camera-service":
        return _camera_service(c, a["mode"])
    if operation == "camera-process":
        return _camera_process(c, a["pid"], a["since"])
    if operation == "camera-capture":
        return _camera_capture(c, a["mode"])
    if operation == "camera-device":
        return _camera_device(c, a["mode"])
    if operation == "camera-pattern":
        return _camera_pattern(c, a["mode"])
    if operation == "camera-files":
        return _camera_files(c, a)
    if operation == "camera-permission":
        state = _state(c)
        if state["permission"] is None:
            state["permission"] = _permission(c, "read")
        _require(not state["restored"], "media controls have already been restored")
        state["permission_owned"] = True
        _save(c, state)
        return _permission(c, a["action"], a.get("value"))
    if operation == "crash-reports":
        return _crash_reports(c)
    if operation == "camera-crash":
        return _camera_crash(c, a)
    if operation == "camera-launch-crash":
        return _camera_launch_crash(c)
    if operation == "cleanup":
        return _cleanup(c)
    raise ValueError("unknown media operation: " + operation)


if __name__ == "__main__":
    _require(len(sys.argv) == 4 and sys.argv[1] == "scanner", "usage: media.py scanner PORT MODE-FILE")
    scanner_server(int(sys.argv[2]), sys.argv[3]).serve_forever()
