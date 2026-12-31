#!/usr/bin/python3
"""Inside the session-restore-gtk container (scripts/tuna-session-restore-gtk-proof).

Usage: qt.py --out DIR --compositor PATH [--break-store]

The candidate compositor runs nested on Xvfb, as for run.py, with Fedora
45's Qt 6 and qt-client.cpp. Real xdotool input arranges two windows.

  G-SESSION-RESTORE-QT  a Qt 6.12 app's two windows, one moved, resized and
                        sent to workspace 2, the other maximized, come back
                        so after SIGTERM and a fresh compositor, through the
                        session id the app saved and passed to `-session`;
                        the same app without it is placed as usual

The desktop is Tuna's, Tuna:GNOME. Qt's 6.12 branch after 6.12.1 does not
bind the protocol on a GNOME desktop unless
QT_WAYLAND_ENABLE_XDG_SESSION_MANAGER is set, so a later Qt runs with it
set. DIR/receipt.json records the Qt version and both variables.

--break-store truncates the compositor's store between the two compositors:
G-SESSION-RESTORE-QT must then fail (the gate's own check).
"""
import argparse
import json
import os
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

WIDTH, HEIGHT, PANEL = 1280, 800, 32
SOCKET = "tuna-qt-restore"
APP = "org.tuna.SessionRestoreQt"
MAXIMIZED = [0, PANEL, WIDTH, HEIGHT - PANEL]

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("--out", type=Path, required=True)
parser.add_argument("--compositor", type=Path, required=True)
parser.add_argument("--break-store", action="store_true")
args = parser.parse_args()
out = args.out
proof = Path(__file__).resolve().parent
home = out / "home"
shutil.rmtree(home, ignore_errors=True)
runtime = Path("/tmp/tuna-qt-restore")
shutil.rmtree(runtime, ignore_errors=True)
runtime.mkdir(mode=0o700)
data, state_home = home / "data", home / "state"
for d in (data, state_home, home / "config"):
    d.mkdir(parents=True)
store = data / "tuna" / "window-sessions.json"
state = out / "compositor-state.json"
stub_shell = out / "stub-shell"
stub_shell.write_text("#!/bin/sh\nexec sleep 2147483647\n")
stub_shell.chmod(0o755)

env = {k: v for k, v in os.environ.items()
       if k not in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DBUS_SESSION_BUS_ADDRESS")
       and not k.startswith("QT_")}
env.update(HOME=str(home), XDG_RUNTIME_DIR=str(runtime), XDG_CONFIG_HOME=str(home / "config"),
           XDG_DATA_HOME=str(data), XDG_STATE_HOME=str(state_home), GSETTINGS_BACKEND="memory",
           LIBGL_ALWAYS_SOFTWARE="1", TUNA_XWAYLAND="0", TUNA_COMPOSITOR_STATE=str(state), DISPLAY=":98")
children, logs = [], []
receipt = {"scope": "a Qt 6 client restored through xdg_session_manager_v1 (P-SY-08, #4018)", "steps": []}


def spawn(argv, name, extra=None):
    log = (out / f"{name}.log").open("wb")
    logs.append(log)
    proc = subprocess.Popen(argv, env=env | (extra or {}), stdout=log, stderr=subprocess.STDOUT,
                            start_new_session=True)
    children.append(proc)
    return proc


def wait(check, label, seconds=20):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        try:
            result = check()
            if result:
                return result
        except (OSError, ValueError, KeyError, IndexError, subprocess.SubprocessError):
            pass
        time.sleep(0.05)
    raise AssertionError(f"timed out: {label}")


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def run(argv):
    return subprocess.check_output(argv, env=env, text=True, stderr=subprocess.STDOUT, timeout=10).strip()


def read(path):
    return json.loads(path.read_text())


def log_of(name):
    return (out / f"{name}.log").read_text(errors="replace")


def windows(doc):
    return sorted((w for w in doc["windows"] if w.get("app_id") == APP), key=lambda w: w["id"])


def settle(test, label, seconds=20):
    return wait(lambda: (doc if test(doc := read(state)) else False), label, seconds)


def window(doc, ident):
    return next(w for w in windows(doc) if w["id"] == ident)


def start_compositor(name):
    state.unlink(missing_ok=True)
    proc = spawn([str(args.compositor), "--backend", "winit", "--width", str(WIDTH), "--height", str(HEIGHT),
                  "--socket", SOCKET, "--shell-bin", str(stub_shell)], name)
    settle(lambda d: d["rendered_frames"] >= 1, f"{name} ready")
    found = wait(lambda: run(["xdotool", "search", "--pid", str(proc.pid), "--name", "Smithay"]), f"{name} window")
    run(["xdotool", "windowfocus", "--sync", found.splitlines()[0]])
    return proc, found.splitlines()[0]


def stop(proc, label):
    proc.send_signal(signal.SIGTERM)
    try:
        return proc.wait(timeout=15)
    except subprocess.TimeoutExpired:
        raise AssertionError(f"{label} did not exit on SIGTERM")


def client(binary, name, *flags):
    extra = {"WAYLAND_DISPLAY": SOCKET, "QT_QPA_PLATFORM": "wayland", "WAYLAND_DEBUG": "client",
             "QT_LOGGING_RULES": "qt.qpa.wayland*=true", "XDG_CURRENT_DESKTOP": "Tuna:GNOME", **qt_env}
    return spawn([str(binary), APP, *flags], name, extra)


def client_lines(name):
    return [line[len("CLIENT "):] for line in log_of(name).splitlines() if line.startswith("CLIENT ")]


def session_of(name):
    """The session id the client printed."""
    line = next(l for l in client_lines(name) if l.startswith("session "))
    return line.split()[1]


def placed(label):
    """The two windows, main (the wider) first, once both are up and still."""
    settle(lambda d: len(windows(d)) == 2, label)
    time.sleep(1)
    return sorted(windows(read(state)), key=lambda w: -w["rect"][2])


def super_drag(xwin, button, start, dx, dy):
    """Mutter's Super+drag: button 1 moves a window, button 2 resizes it."""
    run(["xdotool", "mousemove", "--window", xwin, str(start[0]), str(start[1])])
    time.sleep(0.2)
    run(["xdotool", "keydown", "super"])
    run(["xdotool", "mousedown", button])
    time.sleep(0.2)
    for step in range(1, 7):
        run(["xdotool", "mousemove", "--window", xwin, str(start[0] + dx * step // 6),
             str(start[1] + dy * step // 6)])
        time.sleep(0.05)
    time.sleep(0.2)
    run(["xdotool", "mouseup", button])
    run(["xdotool", "keyup", "super"])


def focus(xwin, ident, point):
    run(["xdotool", "mousemove", "--window", xwin, str(point[0]), str(point[1]), "click", "1"])
    settle(lambda d: d["focused"] == ident, f"window {ident} focused")


def key(*keys):
    run(["xdotool", "key", "--clearmodifiers", *keys])


def exposed(rect, cover):
    """A point inside rect and outside cover."""
    x, y, w, h = rect
    cx, cy, cw, ch = cover
    for p in ((x + 20, y + h // 2), (x + w - 20, y + h // 2), (x + w // 2, y + h - 20), (x + w // 2, y + 20),
              (x + w - 20, y + h - 20), (x + 20, y + h - 20)):
        if not (cx <= p[0] < cx + cw and cy <= p[1] < cy + ch):
            return p
    raise AssertionError(f"no exposed point on {rect} under {cover}")


success = False
result = ""
try:
    binary = out / "qt-client"
    flags = subprocess.check_output(["pkg-config", "--cflags", "--libs", "Qt6Widgets"], text=True).split()
    subprocess.run(["g++", "-std=c++17", "-O1", "-Wall", "-Werror", "-fPIC", "-o", str(binary),
                    str(proof / "qt-client.cpp"), *flags], check=True)
    version = subprocess.check_output(["pkg-config", "--modversion", "Qt6Widgets"], text=True).strip()
    number = tuple(int(part) for part in version.split("."))
    check(number >= (6, 12), f"Qt {version} is older than 6.12")
    qt_env = {"QT_WAYLAND_ENABLE_XDG_SESSION_MANAGER": "1"} if number > (6, 12, 1) else {}
    receipt["qt"] = {"version": version, "XDG_CURRENT_DESKTOP": "Tuna:GNOME", "environment": qt_env}
    receipt["compositor_sha256"] = subprocess.check_output(["sha256sum", str(args.compositor)], text=True).split()[0]

    bus = runtime / "bus"
    spawn(["dbus-daemon", "--session", "--nofork", f"--address=unix:path={bus}"], "bus")
    wait(bus.exists, "session bus")
    env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={bus}"
    spawn(["Xvfb", env["DISPLAY"], "-screen", "0", f"{WIDTH}x{HEIGHT}x24", "-nolisten", "tcp", "-noreset"], "xvfb")
    wait(lambda: subprocess.run(["xdotool", "getdisplaygeometry"], env=env, capture_output=True).returncode == 0, "Xvfb")

    core, xwin = start_compositor("compositor-1")
    app = client(binary, "qt-1")
    main, aux = placed("Qt windows placed")
    receipt["steps"].append({"placed": [main, aux]})
    check(client_lines("qt-1")[0] == f"qt {version} platform wayland", client_lines("qt-1"))
    text = log_of("qt-1")
    bound = "xdg_session_manager_v1#" in text and ".get_session(" in text
    receipt["qt"]["bound_xdg_session_manager_v1"] = bound
    check(bound, "Qt did not bind xdg_session_manager_v1 and ask for a session")
    check(text.count(".restore_toplevel(") == 2, "Qt did not name both windows")
    session_id = session_of("qt-1")
    check(session_id and "restored no" in client_lines("qt-1")[1], client_lines("qt-1"))

    # Move and resize main, send it to workspace 2; maximize aux.
    x, y = exposed(main["rect"], aux["rect"])
    focus(xwin, main["id"], (x, y))
    before = window(read(state), main["id"])["rect"]
    super_drag(xwin, "1", (x, y), -150, -90)
    moved = window(settle(lambda d: window(d, main["id"])["rect"][:2] != before[:2], "main moved"),
                   main["id"])["rect"]
    # The middle button resizes from the corner nearest the pointer.
    grab = (moved[0] + moved[2] - 30, moved[1] + moved[3] - 30)
    super_drag(xwin, "2", grab, 130, 80)
    settle(lambda d: window(d, main["id"])["rect"][2] > moved[2] and window(d, main["id"])["rect"][3] > moved[3],
           "main resized")
    time.sleep(0.5)
    key("super+shift+Next")
    settle(lambda d: window(d, main["id"])["workspace"] == 1, "main on workspace 2")
    key("super+Prior")
    settle(lambda d: d["active_workspace"] == 0, "back on workspace 1")
    rect = window(read(state), aux["id"])["rect"]
    focus(xwin, aux["id"], (rect[0] + rect[2] // 2, rect[1] + rect[3] // 2))
    key("super+Up")
    arranged = settle(lambda d: window(d, aux["id"])["rect"] == MAXIMIZED, "aux maximized")
    saved_main = window(arranged, main["id"])
    check(saved_main["rect"] != main["rect"], saved_main)
    receipt["steps"].append({"arranged": windows(arranged)})
    check(stop(core, "compositor-1") == 0, "compositor-1 exited uncleanly")
    app.wait(timeout=10)
    saved = read(store)
    check(list(saved["sessions"]) == [session_id], f"the store holds {list(saved['sessions'])}, not {session_id}")
    tops = saved["sessions"][session_id]["toplevels"]
    check(sorted(tops) == ["aux", "main"], tops)
    check(tops["main"]["floating-rect"] == saved_main["rect"] and tops["main"]["workspace"] == 1, tops)
    check(tops["aux"]["state"] == 2 and tops["aux"]["workspace"] == 0, tops)
    receipt["steps"].append({"store": saved})
    if args.break_store:
        store.write_text(store.read_text()[: len(store.read_text()) // 2])
        receipt["steps"].append({"break_store": True})

    core, xwin = start_compositor("compositor-2")
    app = client(binary, "qt-2")
    back = placed("restored Qt windows mapped")
    receipt["steps"].append({"restored": back, "client": client_lines("qt-2")})
    r_main = [w for w in back if w["workspace"] == 1]
    r_aux = [w for w in back if w["workspace"] == 0]
    check(len(r_main) == 1 and r_main[0]["rect"] == saved_main["rect"],
          f"main is back at {saved_main['rect']} on workspace 2: {back}")
    check(len(r_aux) == 1 and r_aux[0]["rect"] == MAXIMIZED, f"aux is back maximized on workspace 1: {back}")
    check(session_of("qt-2") == session_id and "restored yes" in client_lines("qt-2")[1], client_lines("qt-2"))
    text = log_of("qt-2")
    check(f'"{session_id}"' in text and ".restored()" in text, "Qt did not hear `restored`")
    app.send_signal(signal.SIGTERM)
    app.wait(timeout=10)

    # Control: the same app without its saved session, on a compositor that has one.
    app = client(binary, "qt-fresh", "--fresh")
    fresh = placed("fresh Qt windows placed")
    receipt["steps"].append({"fresh": fresh})
    check(session_of("qt-fresh") != session_id, "the control reused the saved session")
    check(all(w["workspace"] == 0 and w["rect"] not in (saved_main["rect"], MAXIMIZED) for w in fresh),
          f"the control was not placed as usual: {fresh}")
    app.send_signal(signal.SIGTERM)
    app.wait(timeout=10)
    check(stop(core, "compositor-2") == 0, "compositor-2 exited uncleanly")
    result = (f"a Qt {version} app's moved, resized, workspace-2 window and its maximized window come back after "
              "SIGTERM and a new compositor, through the session id it passed to -session; without it, it is "
              "placed as usual")
    success = True
except (AssertionError, OSError, subprocess.SubprocessError) as error:
    receipt["failure"] = str(error)
    if state.exists():
        shutil.copy(state, out / "compositor-state-at-failure.json")
    print(f"session-restore-qt: FAIL {error}", file=sys.stderr)
finally:
    for proc in reversed(children):
        if proc.poll() is None:
            try:
                os.killpg(proc.pid, signal.SIGTERM)
                proc.wait(timeout=5)
            except (ProcessLookupError, subprocess.TimeoutExpired):
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
    for log in logs:
        log.close()
    receipt["passed"] = success
    (out / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
    (out / "assertions.txt").write_text(
        f"G-SESSION-RESTORE-QT {'pass' if success else 'fail'} {result or 'not reached'}\n")
sys.exit(0 if success else 1)
