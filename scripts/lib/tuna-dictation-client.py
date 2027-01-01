"""tuna-dictation-proof's driver: a private ibus-daemon, a stand-in Hex and a
libibus input context (#1915).

Run by scripts/tuna-dictation-proof inside dbus-run-session with a private
environment; writes ARTIFACT_DIR/assertions.txt (`GATE pass|fail text`).
"""

import os
import subprocess
import sys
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
HEX = os.environ["TUNA_DICTATION_PROOF_HEX"]
KEYFILE = os.path.join(os.environ["XDG_CONFIG_HOME"], "glib-2.0", "settings", "keyfile")
F9 = 0xFFC6
RELEASE = 1 << 30

failures = 0


def gate(name, ok, text):
    global failures
    with open(ASSERTIONS, "a") as f:
        f.write(f"{name} {'pass' if ok else 'fail'} {text}\n")
    if not ok:
        failures += 1
    print(f"{name}: {'pass' if ok else 'FAIL'} {text}", flush=True)


def settings(enabled=False):
    os.makedirs(os.path.dirname(KEYFILE), exist_ok=True)
    with open(KEYFILE, "w") as f:
        f.write(f"[org/tuna/dictation]\nenabled={'true' if enabled else 'false'}\n")
    # GLib's keyfile backend watches the file; give it a moment.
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


def calls(command=None):
    """What Hex was asked, or how many times it was asked `command`."""
    try:
        with open(os.path.join(HEX, "calls")) as f:
            lines = f.read().splitlines()
    except FileNotFoundError:
        lines = []
    return lines if command is None else lines.count(command)


START = "dictation start"
STOP = "dictation stop --print"
CANCEL = "dictation cancel"


def main():
    settings()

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
        recording = pump(5, lambda: calls(START) == 1)
        pump(0.5)
        key(F9)
        key(F9, RELEASE)
        transcribing = pump(5, lambda: preedit_seen("Transcribing…"))
        committed = pump(20, lambda: ("commit", "hello from tuna") in events)
        all_events += events
        asked = calls() == [START, STOP]
        gate("G-DICTATION-COMMIT",
             took and listening and recording and transcribing and committed and asked,
             f"F9 took={took} listening={listening} hex records={recording} "
             f"transcribing={transcribing} committed={committed} calls={calls()}")

        registered = any(e[0] == "props" and e[1] == ["InputMode", "dictation.toggle",
                                                       "dictation.cancel"] for e in all_events)
        stop_shown = any(e[:3] == ("prop", "dictation.toggle", "Stop dictation (F9)")
                         for e in all_events)
        gate("G-DICTATION-PROPERTIES", registered and stop_shown,
             f"the engine registers InputMode/toggle/cancel ({registered}) and the toggle "
             f"reads 'Stop dictation (F9)' while listening ({stop_shown})")

        # G-DICTATION-CANCEL
        events.clear()
        starts, stops, cancels = calls(START), calls(STOP), calls(CANCEL)
        key(F9)
        key(F9, RELEASE)
        started = pump(5, lambda: calls(START) > starts)
        ctx.focus_out()
        hidden = pump(5, lambda: any(e[0] == "preedit" and not e[2] for e in events))
        cancelled = pump(5, lambda: calls(CANCEL) > cancels)
        pump(1)
        ctx.focus_in()
        pump(1)
        gate("G-DICTATION-CANCEL",
             started and hidden and cancelled and calls(STOP) == stops
             and not any(e[0] == "commit" for e in events),
             f"focus-out while listening: started={started}, preedit hidden={hidden}, "
             f"cancelled={cancelled}, nothing committed")

        # G-DICTATION-SETUP
        open(os.path.join(HEX, "no-model"), "w").close()
        events.clear()
        starts, installs = calls(START), calls("model install")
        key(F9)
        key(F9, RELEASE)
        told = pump(5, lambda: any(e[0] == "aux" and e[2] and "speech model" in e[1]
                                   for e in events))
        downloaded = pump(10, lambda: calls("model install") > installs
                          and not os.path.exists(os.path.join(HEX, "no-model")))
        gate("G-DICTATION-SETUP",
             told and downloaded and calls(START) == starts
             and not any(e[0] == "commit" for e in events),
             f"no speech model: told={told}, downloaded={downloaded}, "
             f"nothing recorded={calls(START) == starts}")

        # G-DICTATION-PREPARE: `--prepare`, what the shell runs when dictation
        # is on, from a Hex that is not running and has no model.
        def flag(name, on=True):
            if on:
                open(os.path.join(HEX, name), "w").close()
            elif os.path.exists(os.path.join(HEX, name)):
                os.remove(os.path.join(HEX, name))

        def missing(name):
            return not os.path.exists(os.path.join(HEX, name))

        prepare = [os.environ["TUNA_DICTATION_ENGINE"], "--prepare"]
        settings(enabled=True)
        flag("not-running")
        flag("no-model")
        before = len(calls())
        done = subprocess.run(prepare, timeout=60).returncode == 0
        asked = calls()[before:]
        gate("G-DICTATION-PREPARE",
             done and asked == ["app --hidden", "model install"] and missing("no-model"),
             f"--prepare starts Hex and downloads its model: exit ok={done}, asked={asked}")

        # A download that fails is tried again (after 30 s).
        flag("no-model")
        flag("fail-download")
        installs = calls("model install")
        child = subprocess.Popen(prepare)
        failed = pump(20, lambda: not missing("download-error"))
        flag("fail-download", False)
        retried = pump(60, lambda: calls("model install") >= installs + 2
                       and missing("no-model"))
        try:
            done = child.wait(20) == 0
        except subprocess.TimeoutExpired:
            child.kill()
            done = False
        gate("G-DICTATION-RETRY", failed and retried and done,
             f"a failed download is tried again: failed={failed}, downloaded={retried}, "
             f"exit ok={done}")

        # G-DICTATION-GLOBAL: the dictation key from another input source.
        settings()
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
        starts = calls(START)
        off_ok = global_key()
        pump(1.5)
        off_quiet = (off_ok and current_engine() == other and not preedit_seen("Listening…")
                     and calls(START) == starts)

        settings(enabled=True)
        before = calls(STOP)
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
                     and calls(STOP) == before + 1)
        ctx.focus_in()
        pump(1)
        gate("G-DICTATION-GLOBAL",
             off_quiet and first and second and listening and in_dictation and committed
             and restored and untouched,
             f"from {other}: off does nothing={off_quiet}; on: listening={listening} "
             f"engine={in_dictation} committed={committed} source restored={restored}; "
             f"no focused field changes nothing={untouched}")
    finally:
        daemon.terminate()
        try:
            daemon.wait(10)
        except subprocess.TimeoutExpired:
            daemon.kill()


if __name__ == "__main__":
    open(ASSERTIONS, "w").close()
    main()
    sys.exit(1 if failures else 0)
