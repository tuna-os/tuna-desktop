"""tuna-dictation-proof's driver: a private ibus-daemon, a stub
transcription server and a libibus input context (#1915).

Run by scripts/tuna-dictation-proof inside dbus-run-session with a private
environment; writes ARTIFACT_DIR/assertions.txt (`GATE pass|fail text`).
"""

import http.server
import json
import os
import shutil
import subprocess
import sys
import threading
import time

import gi

gi.require_version("IBus", "1.0")
from gi.repository import GLib, IBus  # noqa: E402

# libibus deserializes by GType name, so the types the engine sends must be
# registered in this process before its first signal arrives.
for _t in (IBus.Text, IBus.AttrList, IBus.Attribute, IBus.Property, IBus.PropList):
    _t.__gtype__

ART = sys.argv[1]
ASSERTIONS = os.path.join(ART, "assertions.txt")
RECORDER_LOG = os.environ["TUNA_DICTATION_PROOF_LOG"]
KEYFILE = os.path.join(os.environ["XDG_CONFIG_HOME"], "glib-2.0", "settings", "keyfile")
F9 = 0xFFC6
RELEASE = 1 << 30

requests = []
failures = 0


def gate(name, ok, text):
    global failures
    with open(ASSERTIONS, "a") as f:
        f.write(f"{name} {'pass' if ok else 'fail'} {text}\n")
    if not ok:
        failures += 1
    print(f"{name}: {'pass' if ok else 'FAIL'} {text}", flush=True)


class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        requests.append((self.path, self.headers.get("Content-Type", ""), body))
        answer = json.dumps({"text": " hello from tuna "}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(answer)))
        self.end_headers()
        self.wfile.write(answer)

    def log_message(self, *args):
        pass


def settings(endpoint, enabled=False):
    os.makedirs(os.path.dirname(KEYFILE), exist_ok=True)
    with open(KEYFILE, "w") as f:
        f.write(f"[org/tuna/dictation]\nendpoint='{endpoint}'\nmodel='proof-model'\n"
                f"enabled={'true' if enabled else 'false'}\n")
    # GLib's keyfile backend watches the file; give it a moment.
    time.sleep(0.5)


def builtin_settings():
    """No server set up (neither endpoint nor model): the built-in recogniser."""
    with open(KEYFILE, "w") as f:
        f.write("[org/tuna/dictation]\nlanguage='en'\n")
    time.sleep(0.5)


def prop_keys(props):
    keys = []
    while (prop := props.get(len(keys))) is not None:
        keys.append(prop.get_key())
    return keys


def pump(seconds, until=lambda: False):
    end = time.monotonic() + seconds
    ctx = GLib.MainContext.default()
    while time.monotonic() < end and not until():
        ctx.iteration(False)
        time.sleep(0.01)
    return until()


def recorder_lines():
    with open(RECORDER_LOG) as f:
        return f.read().splitlines()


def main():
    server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    endpoint = f"http://127.0.0.1:{server.server_port}/v1"
    settings(endpoint)

    address = f"unix:path={os.environ['XDG_RUNTIME_DIR']}/ibus-proof"
    os.environ["IBUS_ADDRESS"] = address
    daemon_log = open(os.path.join(ART, "ibus-daemon.log"), "w")
    daemon = subprocess.Popen(
        ["ibus-daemon", "--single", "--panel=disable", "--emoji-extension=disable",
         "--config=disable", "--cache=refresh", f"--address={address}", "--verbose"],
        stdout=daemon_log, stderr=subprocess.STDOUT)
    try:
        bus = IBus.Bus.new()
        if not pump(15, bus.is_connected):
            gate("G-DICTATION-COMMIT", False, "ibus-daemon did not come up")
            return
        names = [e.get_name() for e in bus.list_engines()]
        desc = [e for e in bus.list_engines() if e.get_name() == "tuna-dictation"]
        gate("G-DICTATION-LISTED", bool(desc) and desc[0].get_longname() == "Dictation (Tuna)",
             f"the component path lists tuna-dictation as 'Dictation (Tuna)' ({len(names)} engines)")

        ctx = bus.create_input_context("tuna-dictation-proof")
        ctx.set_capabilities(IBus.Capabilite.PREEDIT_TEXT | IBus.Capabilite.AUXILIARY_TEXT
                             | IBus.Capabilite.FOCUS | IBus.Capabilite.PROPERTY)
        events = []
        ctx.connect("commit-text", lambda _c, t: events.append(("commit", t.get_text())))
        ctx.connect("update-preedit-text",
                    lambda _c, t, _p, v: events.append(("preedit", t.get_text(), v)))
        ctx.connect("update-auxiliary-text",
                    lambda _c, t, v: events.append(("aux", t.get_text(), v)))
        ctx.connect("register-properties",
                    lambda _c, props: events.append(
                        ("props", prop_keys(props))))
        ctx.connect("update-property",
                    lambda _c, prop: events.append(
                        ("prop", prop.get_key(), prop.get_label().get_text(), prop.get_visible())))
        ctx.focus_in()
        # As GNOME Shell's input source switch does.
        bus.set_global_engine("tuna-dictation")
        engine_up = pump(15, lambda: ctx.get_engine() is not None
                         and ctx.get_engine().get_name() == "tuna-dictation")
        if not engine_up:
            gate("G-DICTATION-COMMIT", False, "the engine did not start")
            return
        pump(1)

        def key(keyval, state=0):
            return ctx.process_key_event(keyval, 0, state)

        def preedit_seen(text):
            return any(e[0] == "preedit" and e[1] == text and e[2] for e in events)

        # G-DICTATION-KEYS
        passed = not key(ord("a")) and not key(ord("a"), RELEASE)
        passed = passed and not key(F9, 1 << 2)  # Ctrl+F9 belongs to the app
        gate("G-DICTATION-KEYS", passed, "'a' and Ctrl+F9 pass through to the application")

        # G-DICTATION-COMMIT
        all_events = list(events)
        events.clear()
        took = key(F9) and key(F9, RELEASE)
        listening = pump(5, lambda: preedit_seen("Listening…"))
        recording = pump(5, lambda: any(l.startswith("record ") for l in recorder_lines()))
        pump(0.5)
        key(F9)
        key(F9, RELEASE)
        transcribing = pump(5, lambda: preedit_seen("Transcribing…"))
        committed = pump(20, lambda: ("commit", "hello from tuna") in events)
        all_events += events
        args_ok = any(l == "record --format s16 --rate 16000 --channels 1 "
                      + l.split()[-1] for l in recorder_lines()) and \
            recorder_lines()[-1] == "stopped"
        req_ok = False
        if requests:
            path, ctype, body = requests[-1]
            req_ok = (path == "/v1/audio/transcriptions"
                      and ctype.startswith("multipart/form-data; boundary=")
                      and b'name="model"\r\n\r\nproof-model\r\n' in body
                      and b'name="response_format"\r\n\r\njson\r\n' in body
                      and b'filename="audio.wav"' in body and b"RIFF" in body)
        gate("G-DICTATION-COMMIT",
             took and listening and recording and transcribing and committed and args_ok
             and req_ok and len(requests) == 1,
             f"F9 took={took} listening={listening} recorder={recording} args={args_ok} "
             f"transcribing={transcribing} request={req_ok} committed={committed}")

        registered = any(e[0] == "props" and e[1] == ["InputMode", "dictation.toggle",
                                                       "dictation.cancel"] for e in all_events)
        stop_shown = any(e[:3] == ("prop", "dictation.toggle", "Stop dictation (F9)")
                         for e in all_events)
        gate("G-DICTATION-PROPERTIES", registered and stop_shown,
             f"the engine registers InputMode/toggle/cancel ({registered}) and the toggle "
             f"reads 'Stop dictation (F9)' while listening ({stop_shown})")

        # G-DICTATION-CANCEL
        events.clear()
        before = len(requests)
        starts = sum(1 for l in recorder_lines() if l.startswith("record "))
        key(F9)
        key(F9, RELEASE)
        started = pump(5, lambda: sum(1 for l in recorder_lines()
                                      if l.startswith("record ")) > starts)
        ctx.focus_out()
        hidden = pump(5, lambda: any(e[0] == "preedit" and not e[2] for e in events))
        pump(2)
        ctx.focus_in()
        pump(1)
        gate("G-DICTATION-CANCEL",
             started and hidden and len(requests) == before
             and not any(e[0] == "commit" for e in events),
             f"focus-out while listening: recorder started={started}, preedit hidden={hidden}, "
             f"requests sent={len(requests) - before}, nothing committed")

        # G-DICTATION-REMOTE
        settings("http://192.0.2.10:8000/v1")
        events.clear()
        before = len(requests)
        starts = sum(1 for l in recorder_lines() if l.startswith("record "))
        key(F9)
        key(F9, RELEASE)
        refused = pump(5, lambda: any(e[0] == "aux" and e[2] and "off this computer" in e[1]
                                      for e in events))
        pump(1)
        no_record = sum(1 for l in recorder_lines() if l.startswith("record ")) == starts
        gate("G-DICTATION-REMOTE",
             refused and no_record and len(requests) == before
             and not any(e[0] == "commit" for e in events),
             f"a 192.0.2.10 endpoint with allow-remote off: refused={refused}, "
             f"recorder not started={no_record}, no request, nothing committed")

        # G-DICTATION-GLOBAL: the dictation key from another input source.
        settings(endpoint)
        other = "xkb:us::eng"
        bus.set_global_engine(other)
        pump(15, lambda: ctx.get_engine() is not None and ctx.get_engine().get_name() == other)
        pump(1)
        engine = os.environ["TUNA_DICTATION_ENGINE"]

        def global_key():
            return subprocess.run([engine, "--toggle"], timeout=30).returncode == 0

        def current_engine():
            engine_now = bus.get_global_engine()
            return engine_now.get_name() if engine_now else None

        events.clear()
        starts = sum(1 for l in recorder_lines() if l.startswith("record "))
        off_ok = global_key()
        pump(1.5)
        off_quiet = (off_ok and current_engine() == other and not preedit_seen("Listening…")
                     and sum(1 for l in recorder_lines() if l.startswith("record ")) == starts)

        settings(endpoint, enabled=True)
        before = len(requests)
        first = global_key()
        listening = pump(10, lambda: preedit_seen("Listening…"))
        in_dictation = current_engine() == "tuna-dictation"
        pump(0.5)
        second = global_key()
        committed = pump(20, lambda: ("commit", "hello from tuna") in events)
        restored = pump(10, lambda: current_engine() == other)

        ctx.focus_out()
        pump(1)
        events.clear()
        global_key()
        pump(5, lambda: current_engine() == other)
        untouched = (current_engine() == other and not preedit_seen("Listening…")
                     and len(requests) == before + 1)
        ctx.focus_in()
        pump(1)
        gate("G-DICTATION-GLOBAL",
             off_quiet and first and second and listening and in_dictation and committed
             and restored and untouched and len(requests) == before + 1,
             f"from {other}: off does nothing={off_quiet}; on: listening={listening} "
             f"engine={in_dictation} committed={committed} source restored={restored}; "
             f"no focused field changes nothing={untouched}")
        # G-DICTATION-BUILTIN: speech recognised in the engine itself.
        builtin_settings()
        shutil.copyfile(os.environ["TUNA_DICTATION_PROOF_FIXTURE"],
                        os.environ["TUNA_DICTATION_PROOF_SPEECH"])
        bus.set_global_engine("tuna-dictation")
        pump(15, lambda: ctx.get_engine() is not None
             and ctx.get_engine().get_name() == "tuna-dictation")
        pump(1)
        events.clear()
        before = len(requests)
        starts = sum(1 for l in recorder_lines() if l.startswith("record "))
        key(F9)
        key(F9, RELEASE)
        started = pump(5, lambda: sum(1 for l in recorder_lines()
                                      if l.startswith("record ")) > starts)
        pump(0.5)
        key(F9)
        key(F9, RELEASE)

        def typed():
            return [e[1] for e in events if e[0] == "commit"]

        pump(60, typed)
        heard = typed()
        gate("G-DICTATION-BUILTIN",
             started and len(heard) == 1 and "meeting notes" in heard[0].lower()
             and len(requests) == before,
             f"no server set up: recorder started={started}, typed={heard}, "
             f"requests sent={len(requests) - before}")
    finally:
        with open(os.path.join(ART, "events.json"), "w") as f:
            json.dump({"requests": len(requests)}, f)
        daemon.terminate()
        try:
            daemon.wait(10)
        except subprocess.TimeoutExpired:
            daemon.kill()
        server.shutdown()


if __name__ == "__main__":
    open(ASSERTIONS, "w").close()
    main()
    sys.exit(1 if failures else 0)
