#!/usr/bin/python3
"""App relaunch after logout (#1634), inside the session-restore-gtk container.

Usage: relaunch.py --out DIR --compositor PATH --gtk PREFIX --schemas DIR

The candidate compositor runs nested on Xvfb with a private session bus,
GSettings keyfile backend, XDG_DATA_HOME, XDG_STATE_HOME and Tuna's own
schemas compiled from DIR. session-client.c, built against the pinned GTK
4.23.2 (build-gtk.sh), is installed as org.tuna.SessionRestoreGtk.Relaunch
with a desktop file. Each logout is gnome-session's forced
`Logout(2)` on org.gnome.SessionManager, which ends the nested session as
the hardware session's does (TUNA_SESSION_KIND=hardware); each login is a
new compositor on the same home.

  G-APP-RESTORE-OFF      with org.tuna.desktop.session app-restore off (it
                         is on by default) RestoreSupported is false and the
                         app's RegisterRestore is UnknownMethod, as on
                         GNOME 51
  G-APP-RESTORE          with it on, RestoreSupported is true; the app,
                         launched from its desktop file and moved, is
                         relaunched after logout and login with reason
                         restore and its window comes back where it was
  G-APP-RESTORE-CRASH    the app killed with SIGKILL is not relaunched
                         after the next logout, and its next launch gets
                         reason recover
  G-APP-RESTORE-DISCARD  with org.gnome.desktop.session save-restore false
                         a logout saves nothing: nothing is relaunched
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

WIDTH, HEIGHT = 1280, 800
SOCKET = "tuna-app-restore"
APP = "org.tuna.SessionRestoreGtk.Relaunch"
MAIN = (440, 320)

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("--out", type=Path, required=True)
parser.add_argument("--compositor", type=Path, required=True)
parser.add_argument("--gtk", type=Path, required=True)
parser.add_argument("--schemas", type=Path, required=True)
args = parser.parse_args()
out = args.out
out.mkdir(parents=True, exist_ok=True)
proof = Path(__file__).resolve().parent
home = out / "home"
shutil.rmtree(home, ignore_errors=True)
runtime = Path("/tmp/tuna-app-restore")
shutil.rmtree(runtime, ignore_errors=True)
runtime.mkdir(mode=0o700)
data, state_home, config = home / "data", home / "state", home / "config"
for d in (data / "applications", state_home, config):
    d.mkdir(parents=True)
store = state_home / "tuna" / "app-sessions.json"
state = out / "compositor-state.json"
stub_shell = out / "stub-shell"
stub_shell.write_text("#!/bin/sh\nexec sleep 2147483647\n")
stub_shell.chmod(0o755)
schemas = out / "schemas"
schemas.mkdir(exist_ok=True)
subprocess.run(["glib-compile-schemas", "--strict", "--targetdir", str(schemas), str(args.schemas)], check=True)

env = {k: v for k, v in os.environ.items()
       if k not in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DBUS_SESSION_BUS_ADDRESS")}
env.update(HOME=str(home), XDG_RUNTIME_DIR=str(runtime), XDG_CONFIG_HOME=str(config), XDG_DATA_HOME=str(data),
           XDG_STATE_HOME=str(state_home), GSETTINGS_BACKEND="keyfile", GSETTINGS_SCHEMA_DIR=str(schemas),
           LIBGL_ALWAYS_SOFTWARE="1", TUNA_XWAYLAND="0", TUNA_COMPOSITOR_STATE=str(state), DISPLAY=":99",
           # Logout ends this nested session as it ends the hardware one.
           TUNA_SESSION_KIND="hardware",
           # What a relaunched GTK client inherits from the compositor.
           GDK_BACKEND="wayland", GTK_DEBUG="session-mgmt", GDK_DEBUG="misc", GSK_RENDERER="cairo",
           GTK_A11Y="none")
children, logs = [], []
receipt = {"scope": "app relaunch through RegisterRestore (#1634)", "steps": []}
results = {}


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
    return [w for w in doc["windows"] if w.get("app_id") == APP]


def settle(test, label, seconds=20):
    return wait(lambda: (doc if test(doc := read(state)) else False), label, seconds)


def bus_call(method, *call_args):
    return run(["gdbus", "call", "--session", "--dest", "org.gnome.SessionManager",
                "--object-path", "/org/gnome/SessionManager", "--method", method, *call_args])


def restore_supported():
    reply = bus_call("org.freedesktop.DBus.Properties.Get", "org.gnome.SessionManager", "RestoreSupported")
    return "true" in reply


def start_compositor(name):
    state.unlink(missing_ok=True)
    proc = spawn([str(args.compositor), "--backend", "winit", "--width", str(WIDTH), "--height", str(HEIGHT),
                  "--socket", SOCKET, "--shell-bin", str(stub_shell)], name)
    settle(lambda d: d["rendered_frames"] >= 1, f"{name} ready")
    wait(lambda: "serving org.gnome.SessionManager" in log_of(name), f"{name} serves org.gnome.SessionManager")
    window = wait(lambda: run(["xdotool", "search", "--pid", str(proc.pid), "--name", "Smithay"]), f"{name} window")
    window = window.splitlines()[0]
    run(["xdotool", "windowfocus", "--sync", window])
    return proc, window


def logout(core, name):
    """gnome-session's forced logout: the compositor ends the session."""
    bus_call("org.gnome.SessionManager.Logout", "2")
    try:
        code = core.wait(timeout=30)
    except subprocess.TimeoutExpired:
        raise AssertionError(f"{name} did not end the session on Logout")
    check(code == 0, f"{name} exited {code}")


def launch(name, extra=None):
    """The app as a user starts it: its desktop file, through GLib."""
    return spawn(["gio", "launch", str(data / "applications" / f"{APP}.desktop")], name,
                 {"WAYLAND_DISPLAY": SOCKET, **(extra or {})})


def client_pids():
    pids = []
    for proc in Path("/proc").iterdir():
        if proc.name.isdigit():
            try:
                cmdline = (proc / "cmdline").read_bytes().split(b"\0")
            except OSError:
                continue
            if cmdline and cmdline[0].endswith(b"session-client-gtk-4.23.2") and APP.encode() in cmdline:
                pids.append(int(proc.name))
    return pids


def drag(window, start, end):
    run(["xdotool", "mousemove", "--window", window, str(start[0]), str(start[1])])
    time.sleep(0.2)
    run(["xdotool", "mousedown", "1"])
    time.sleep(0.2)
    nudge = (start[0] + 8, start[1] + 8)
    run(["xdotool", "mousemove", "--window", window, str(nudge[0]), str(nudge[1])])
    time.sleep(1.3)
    for step in range(1, 7):
        x = start[0] + (end[0] - start[0]) * step // 6
        y = start[1] + (end[1] - start[1]) * step // 6
        run(["xdotool", "mousemove", "--window", window, str(x), str(y)])
        time.sleep(0.05)
    time.sleep(0.2)
    run(["xdotool", "mouseup", "1"])


def registered(text):
    """GTK's own words for what RegisterRestore answered."""
    return [line.split("Registered restore, ", 1)[1].strip() for line in text.splitlines()
            if "Registered restore, " in line]


success = False
try:
    pkg = env | {"PKG_CONFIG_PATH": str(args.gtk / "lib64/pkgconfig")}
    flags = subprocess.check_output(["pkg-config", "--cflags", "--libs", "gtk4"], env=pkg, text=True).split()
    client = out / "session-client-gtk-4.23.2"
    subprocess.run(["cc", "-O1", "-Wall", "-Werror", "-o", str(client), str(proof / "session-client.c"), *flags,
                    f"-Wl,-rpath,{args.gtk / 'lib64'}"], check=True)
    (data / "applications" / f"{APP}.desktop").write_text(
        "[Desktop Entry]\nType=Application\nName=Session Restore Proof\n"
        f"Exec={client} {APP} 1\nTerminal=false\n")
    receipt["compositor_sha256"] = subprocess.check_output(["sha256sum", str(args.compositor)], text=True).split()[0]

    bus = runtime / "bus"
    spawn(["dbus-daemon", "--session", "--nofork", f"--address=unix:path={bus}"], "bus")
    wait(bus.exists, "session bus")
    env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={bus}"
    spawn(["Xvfb", ":99", "-screen", "0", f"{WIDTH}x{HEIGHT}x24", "-nolisten", "tcp", "-noreset"], "xvfb")
    wait(lambda: subprocess.run(["xdotool", "getdisplaygeometry"], env=env, capture_output=True).returncode == 0, "Xvfb")
    check(run(["gsettings", "get", "org.tuna.desktop.session", "app-restore"]) == "true", "the switch is on by default")
    run(["gsettings", "set", "org.tuna.desktop.session", "app-restore", "false"])

    # --- Off: GNOME 51's answers.
    core, xwin = start_compositor("compositor-off")
    check(not restore_supported(), "RestoreSupported is true with the switch off")
    app = launch("app-off")
    wait(lambda: "gnome-session does not support session saving" in log_of("app-off"), "GTK hears UnknownMethod")
    check(not registered(log_of("app-off")), "registered with the switch off")
    check(not store.exists() or not read(store)["apps"], "the switch off stores no app")
    results["G-APP-RESTORE-OFF"] = ("with app-restore off RestoreSupported is false and RegisterRestore is "
                                    "UnknownMethod, as on GNOME 51")
    for pid in client_pids():
        os.kill(pid, signal.SIGTERM)
    core.send_signal(signal.SIGTERM)
    core.wait(timeout=15)

    # --- On: launched, moved, logged out, relaunched.
    run(["gsettings", "reset", "org.tuna.desktop.session", "app-restore"])
    core, xwin = start_compositor("compositor-1")
    check(restore_supported(), "RestoreSupported is false with the switch on")
    launch("app-1")
    wait(lambda: registered(log_of("app-1")), "the app registers for restore")
    first = registered(log_of("app-1"))[0]
    check(first.startswith("reason launch instance-id tuna-"), first)
    instance = first.rsplit(" ", 1)[1]
    placed = settle(lambda d: len(windows(d)) == 1 and tuple(windows(d)[0]["rect"][2:]) == MAIN, "window placed")
    x, y, w, h = windows(placed)[0]["rect"]
    drag(xwin, (x + 40, y + 16), (x + 40 - 260, y + 16 - 140))
    moved = settle(lambda d: windows(d)[0]["rect"][:2] == [x - 260, y - 140], "window moved")
    saved_rect = windows(moved)[0]["rect"]
    gtk_state = state_home / f"{APP}@{instance}.state"
    moved_at = time.time()
    wait(lambda: gtk_state.stat().st_mtime > moved_at + 0.1, "GTK saved its state under the instance id", 10)
    logout(core, "compositor-1")
    saved = read(store)
    check(saved["sealed"] is True, f"the store is sealed at logout: {saved}")
    check([i["id"] for i in saved["apps"][APP]["instances"]] == [instance], saved)
    check(saved["apps"][APP]["instances"][0]["state"] == "running", saved)
    receipt["steps"].append({"logout_store": saved, "rect": saved_rect})

    core, xwin = start_compositor("compositor-2")
    wait(lambda: f"relaunching {APP} ({instance})" in log_of("compositor-2"), "the app is relaunched", 15)
    wait(lambda: registered(log_of("compositor-2")), "the relaunched app registers", 15)
    again = registered(log_of("compositor-2"))[0]
    check(again == f"reason restore instance-id {instance}", again)
    wait(lambda: "CLIENT restore-window main reason 3" in log_of("compositor-2"), "GTK restores its window")
    back = settle(lambda d: len(windows(d)) == 1, "the relaunched window maps")
    time.sleep(0.5)
    back = windows(read(state))[0]
    check(back["rect"] == saved_rect, f"the window is back at {saved_rect}: {back['rect']}")
    receipt["steps"].append({"relaunched": back, "registered": again})
    results["G-APP-RESTORE"] = ("with app-restore on RestoreSupported is true; a GTK 4.23.2 app open at logout is "
                                "relaunched at login with reason restore and its moved window comes back")

    # --- A crash is not relaunched; the next launch recovers.
    pids = client_pids()
    check(len(pids) == 1, f"one relaunched client: {pids}")
    os.kill(pids[0], signal.SIGKILL)
    wait(lambda: read(store)["apps"][APP]["instances"][0]["state"] == "crashed", "the kill is a crash")
    logout(core, "compositor-2")
    core, xwin = start_compositor("compositor-3")
    wait(lambda: "0 saved instance(s) to relaunch" in log_of("compositor-3"), "nothing to relaunch")
    time.sleep(4)
    check(not windows(read(state)) and not client_pids(), "a crashed app was relaunched")
    launch("app-3")
    wait(lambda: registered(log_of("app-3")), "the app registers again")
    recovered = registered(log_of("app-3"))[0]
    check(recovered == f"reason recover instance-id {instance}", recovered)
    results["G-APP-RESTORE-CRASH"] = ("a relaunched app killed with SIGKILL is not relaunched after the next logout, "
                                      "and its next launch gets reason recover")

    # --- save-restore false: the logout saves nothing.
    settle(lambda d: len(windows(d)) == 1, "the recovered window maps")
    run(["gsettings", "set", "org.gnome.desktop.session", "save-restore", "false"])
    logout(core, "compositor-3")
    discarded = read(store)
    check(discarded["sealed"] is True and not discarded["apps"][APP]["instances"], discarded)
    check(instance in discarded["apps"][APP]["discarded"], discarded)
    core, xwin = start_compositor("compositor-4")
    wait(lambda: "0 saved instance(s) to relaunch" in log_of("compositor-4"), "nothing to relaunch")
    time.sleep(4)
    check(not windows(read(state)) and not client_pids(), "an app was relaunched with save-restore off")
    receipt["steps"].append({"discarded_store": discarded})
    results["G-APP-RESTORE-DISCARD"] = ("with org.gnome.desktop.session save-restore false a logout saves nothing "
                                        "and nothing is relaunched")
    core.send_signal(signal.SIGTERM)
    core.wait(timeout=15)
    success = True
except (AssertionError, subprocess.CalledProcessError) as error:
    receipt["failure"] = str(error)
    print(f"app-restore: FAIL {error}", file=sys.stderr)
finally:
    for pid in client_pids():
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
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
    with (out / "assertions.txt").open("w") as fh:
        for gate in ("G-APP-RESTORE-OFF", "G-APP-RESTORE", "G-APP-RESTORE-CRASH", "G-APP-RESTORE-DISCARD"):
            fh.write(f"{gate} {'pass' if gate in results else 'fail'} {results.get(gate, 'not reached')}\n")
sys.exit(0 if success else 1)
