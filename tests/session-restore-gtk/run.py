#!/usr/bin/python3
"""Inside the session-restore-gtk container (scripts/tuna-session-restore-gtk-proof).

Usage: run.py --out DIR --compositor PATH --gtk PREFIX [--break-store]

The candidate compositor runs nested on Xvfb with a private session bus,
XDG_RUNTIME_DIR, XDG_DATA_HOME and XDG_STATE_HOME. session-client.c is
compiled twice: against the pinned GTK 4.23.2 in PREFIX (build-gtk.sh),
whose GtkApplication opts in to session save through GTK's own
xdg_session_manager_v1 code, and against Fedora 45's GTK 4.24, GNOME 51's,
which cannot. Real xdotool pointer and key input arranges the windows.

  G-SESSION-RESTORE-GTK          logout: a GTK 4.23.2 app's two windows,
                                 one moved, resized and sent to workspace
                                 2, the other maximized, come back so after
                                 SIGTERM and a fresh compositor, through
                                 GTK's saved session id (GTK logs `Found
                                 saved session ID` and `session restored`)
  G-SESSION-RESTORE-GTK-EXIT     the same app closed with Ctrl+W and
                                 launched again on the same compositor gets
                                 its window back where it left it, moved
                                 and resized, then maximized
  G-SESSION-RESTORE-GTK-PRISTINE the same binary with
                                 GTK_OVERRIDE_RESTORE_REASON=pristine opens
                                 a new session and is placed as usual
  G-SESSION-RESTORE-GTK424       the same source built against GTK 4.24
                                 (GNOME 51) never asks for a session and,
                                 moved, resized, closed and relaunched, is
                                 placed as usual, as on GNOME 51

--break-store truncates the compositor's store between the logout's two
compositors: G-SESSION-RESTORE-GTK must then fail (the gate's own check).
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
SOCKET = "tuna-gtk-restore"
APP = "org.tuna.SessionRestoreGtk"
MAIN, AUX = (440, 320), (360, 260)

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("--out", type=Path, required=True)
parser.add_argument("--compositor", type=Path, required=True)
parser.add_argument("--gtk", type=Path, required=True)
parser.add_argument("--break-store", action="store_true")
args = parser.parse_args()
out = args.out
proof = Path(__file__).resolve().parent
home = out / "home"
shutil.rmtree(home, ignore_errors=True)
runtime = Path("/tmp/tuna-gtk-restore")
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
       if k not in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DBUS_SESSION_BUS_ADDRESS")}
env.update(HOME=str(home), XDG_RUNTIME_DIR=str(runtime), XDG_CONFIG_HOME=str(home / "config"),
           XDG_DATA_HOME=str(data), XDG_STATE_HOME=str(state_home), GSETTINGS_BACKEND="memory",
           LIBGL_ALWAYS_SOFTWARE="1", TUNA_XWAYLAND="0", TUNA_COMPOSITOR_STATE=str(state), DISPLAY=":99")
children, logs = [], []
receipt = {"scope": "GTK clients restored through xdg_session_manager_v1 (P-SY-08, #1631)", "steps": []}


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


def run(argv):
    return subprocess.check_output(argv, env=env, text=True, stderr=subprocess.STDOUT, timeout=10).strip()


def read(path):
    return json.loads(path.read_text())


def windows(doc, app):
    return sorted((w for w in doc["windows"] if w.get("app_id") == app), key=lambda w: w["id"])


def settle(check, label, seconds=20):
    return wait(lambda: (doc if check(doc := read(state)) else False), label, seconds)


def start_compositor(name):
    state.unlink(missing_ok=True)
    proc = spawn([str(args.compositor), "--backend", "winit", "--width", str(WIDTH), "--height", str(HEIGHT),
                  "--socket", SOCKET, "--shell-bin", str(stub_shell)], name)
    settle(lambda d: d["rendered_frames"] >= 1, f"{name} ready")
    window = wait(lambda: run(["xdotool", "search", "--pid", str(proc.pid), "--name", "Smithay"]), f"{name} window")
    window = window.splitlines()[0]
    run(["xdotool", "windowfocus", "--sync", window])
    return proc, window


def stop(proc, label):
    proc.send_signal(signal.SIGTERM)
    try:
        return proc.wait(timeout=15)
    except subprocess.TimeoutExpired:
        raise AssertionError(f"{label} did not exit on SIGTERM")


def client(binary, app, count, name, extra=None):
    extra = {"WAYLAND_DISPLAY": SOCKET, "GDK_BACKEND": "wayland", "GTK_DEBUG": "session-mgmt",
             "GDK_DEBUG": "misc", "WAYLAND_DEBUG": "client", "GSK_RENDERER": "cairo", **(extra or {})}
    return spawn([str(binary), app, str(count)], name, extra)


def log_of(name):
    return (out / f"{name}.log").read_text(errors="replace")


def client_lines(name):
    return [line[len("CLIENT "):] for line in log_of(name).splitlines() if line.startswith("CLIENT ")]


def bound_session_manager(name):
    """Whether the client bound the global and asked for a session."""
    text = log_of(name)
    return "xdg_session_manager_v1#" in text and ".get_session(" in text


def drag(window, start, end):
    run(["xdotool", "mousemove", "--window", window, str(start[0]), str(start[1])])
    time.sleep(0.2)
    run(["xdotool", "mousedown", "1"])
    time.sleep(0.2)
    # Past GTK's drag threshold, then hold: GTK handles the motion (and
    # asks for the move or resize) on its next frame-clock tick, which
    # waits for a frame callback; a window the compositor counts as
    # hidden gets those on a one-second beat.
    nudge = (start[0] + (8 if end[0] >= start[0] else -8), start[1] + (8 if end[1] >= start[1] else -8))
    run(["xdotool", "mousemove", "--window", window, str(nudge[0]), str(nudge[1])])
    time.sleep(1.3)
    for step in range(1, 7):
        x = start[0] + (end[0] - start[0]) * step // 6
        y = start[1] + (end[1] - start[1]) * step // 6
        run(["xdotool", "mousemove", "--window", window, str(x), str(y)])
        time.sleep(0.05)
    time.sleep(0.2)
    run(["xdotool", "mouseup", "1"])


def click(window, point):
    run(["xdotool", "mousemove", "--window", window, str(point[0]), str(point[1]), "click", "1"])


def key(*keys):
    run(["xdotool", "key", "--clearmodifiers", *keys])


def free_point(rect, covers):
    """A point on rect's header bar, off its buttons and off every rect in covers."""
    x, y, w, _ = rect
    for p in ((x + 40, y + 16), (x + w // 2, y + 16), (x + w - 110, y + 16), (x + 70, y + 16)):
        if not any(cx <= p[0] < cx + cw and cy <= p[1] < cy + ch for cx, cy, cw, ch in covers):
            return p
    raise AssertionError(f"no free header point on {rect} under {covers}")


def move_and_resize(window, app, rect, covers, dx, dy, dw, dh):
    """Move rect's window by its header bar, then resize it from its bottom-right corner."""
    x, y, w, h = rect
    grip = free_point(rect, covers)
    drag(window, grip, (grip[0] + dx, grip[1] + dy))
    settle(lambda d: any(v["rect"][:2] == [x + dx, y + dy] for v in windows(d, app)), f"{app} moved")
    x, y = x + dx, y + dy
    # GTK's resize border lies just outside the window geometry.
    drag(window, (x + w + 3, y + h + 3), (x + w + 3 + dw, y + h + 3 + dh))
    done = settle(lambda d: any(v["rect"] == [x, y, w + dw, h + dh] for v in windows(d, app)), f"{app} resized")
    return next(v for v in windows(done, app) if v["rect"] == [x, y, w + dw, h + dh])


def state_file(app):
    return state_home / f"{app}@fallback.state"


def wait_exit(proc, label, seconds=10):
    try:
        return proc.wait(timeout=seconds)
    except subprocess.TimeoutExpired:
        raise AssertionError(f"{label} did not exit")


def check(condition, message):
    if not condition:
        raise AssertionError(message)


success = False
results = {}
try:
    # The client, built against each GTK.
    pkg = env | {"PKG_CONFIG_PATH": str(args.gtk / "lib64/pkgconfig")}
    flags = subprocess.check_output(["pkg-config", "--cflags", "--libs", "gtk4"], env=pkg, text=True).split()
    gtk_version = subprocess.check_output(["pkg-config", "--modversion", "gtk4"], env=pkg, text=True).strip()
    check(gtk_version == "4.23.2", f"pinned GTK is {gtk_version}")
    client_old = out / "session-client-gtk-4.23.2"
    subprocess.run(["cc", "-O1", "-Wall", "-Werror", "-o", str(client_old), str(proof / "session-client.c"), *flags,
                    f"-Wl,-rpath,{args.gtk / 'lib64'}"], check=True)
    flags = subprocess.check_output(["pkg-config", "--cflags", "--libs", "gtk4"], text=True).split()
    system_gtk = subprocess.check_output(["pkg-config", "--modversion", "gtk4"], text=True).strip()
    check(system_gtk.startswith("4.24."), f"the control GTK is {system_gtk}, not GNOME 51's 4.24")
    client_new = out / "session-client-gtk-4.24"
    subprocess.run(["cc", "-O1", "-Wall", "-Werror", "-o", str(client_new), str(proof / "session-client.c"), *flags],
                   check=True)
    receipt["gtk"] = {"pinned": gtk_version, "control": system_gtk}
    build = args.gtk / "tuna-gtk-build.json"
    if build.exists():
        receipt["gtk_build"] = read(build)
    receipt["compositor_sha256"] = subprocess.check_output(["sha256sum", str(args.compositor)], text=True).split()[0]

    bus = runtime / "bus"
    spawn(["dbus-daemon", "--session", "--nofork", f"--address=unix:path={bus}"], "bus")
    wait(bus.exists, "session bus")
    env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={bus}"
    spawn(["Xvfb", ":99", "-screen", "0", f"{WIDTH}x{HEIGHT}x24", "-nolisten", "tcp", "-noreset"], "xvfb")
    wait(lambda: subprocess.run(["xdotool", "getdisplaygeometry"], env=env, capture_output=True).returncode == 0, "Xvfb")

    # --- Logout: two windows arranged, the compositor ends, a new one starts.
    core, xwin = start_compositor("compositor-1")
    app1 = client(client_old, APP, 2, "logout-1")
    placed = settle(lambda d: sorted(tuple(w["rect"][2:]) for w in windows(d, APP)) == sorted([MAIN, AUX]),
                    "GTK windows placed")
    check(client_lines("logout-1")[0].startswith("gtk 4.23.2 support-save yes"), client_lines("logout-1"))
    main = next(w for w in windows(placed, APP) if tuple(w["rect"][2:]) == MAIN)
    aux = next(w for w in windows(placed, APP) if tuple(w["rect"][2:]) == AUX)
    receipt["steps"].append({"logout_placed": windows(placed, APP),
                             "throttled_windows": placed.get("throttled_windows")})
    main = move_and_resize(xwin, APP, main["rect"], [aux["rect"]], -250, -120, 160, 100)
    click(xwin, free_point(main["rect"], []))
    settle(lambda d: d["focused"] == main["id"], "main focused")
    key("super+shift+Next")
    settle(lambda d: next(w for w in windows(d, APP) if w["id"] == main["id"])["workspace"] == 1, "main on workspace 2")
    key("super+Prior")
    settle(lambda d: d["active_workspace"] == 0, "back on workspace 1")
    click(xwin, free_point(aux["rect"], []))
    settle(lambda d: d["focused"] == aux["id"], "aux focused")
    key("super+Up")
    arranged = settle(lambda d: next(w for w in windows(d, APP) if w["id"] == aux["id"])["rect"]
                      == [0, PANEL, WIDTH, HEIGHT - PANEL], "aux maximized")
    saved_main = next(w for w in windows(arranged, APP) if w["id"] == main["id"])
    receipt["steps"].append({"logout_arranged": windows(arranged, APP)})
    # GTK autosaves every second while it has focus (session-client.c):
    # wait for a save after the arrangement.
    arranged_at = time.time()
    wait(lambda: state_file(APP).stat().st_mtime > arranged_at + 0.1, "GTK saved its state", 10)
    check(bound_session_manager("logout-1"), "GTK 4.23.2 did not ask for a session")
    check(stop(core, "compositor-1") == 0, "compositor-1 exited uncleanly")
    wait_exit(app1, "the GTK app after its compositor ended")
    saved = read(store)
    sessions = saved["sessions"]
    check(len(sessions) == 1, f"one session saved: {list(sessions)}")
    (session_id, session), = sessions.items()
    tops = session["toplevels"]
    check(len(tops) == 2, tops)
    floating = [t for t in tops.values() if t["state"] == 1]
    maximized = [t for t in tops.values() if t["state"] == 2]
    check(len(floating) == 1 and floating[0]["floating-rect"] == saved_main["rect"] and floating[0]["workspace"] == 1, tops)
    check(len(maximized) == 1 and maximized[0]["workspace"] == 0, tops)
    receipt["steps"].append({"logout_store": saved})
    if args.break_store:
        store.write_text(store.read_text()[: len(store.read_text()) // 2])
        receipt["steps"].append({"break_store": True})

    core, xwin = start_compositor("compositor-2")
    app2 = client(client_old, APP, 2, "logout-2")
    restored = settle(lambda d: len(windows(d, APP)) == 2, "restored GTK windows mapped")
    time.sleep(0.5)
    restored = read(state)
    lines, text = client_lines("logout-2"), log_of("logout-2")
    receipt["steps"].append({"logout_restored": windows(restored, APP), "client": lines})
    check(sorted(l for l in lines if l.startswith("restore-window")) ==
          ["restore-window aux reason 1", "restore-window main reason 1"], lines)
    check(text.count("Found saved session ID") == 2, "GTK found both windows' saved session ids")
    check(f"session restored: {session_id}" in text, f"GTK did not hear `restored` for {session_id}")
    check(text.count("xdg_toplevel_session_v1#") and ".restored()" in text, "no toplevel heard `restored`")
    r_main = [w for w in windows(restored, APP) if w["workspace"] == 1]
    r_aux = [w for w in windows(restored, APP) if w["workspace"] == 0]
    check(len(r_main) == 1 and r_main[0]["rect"] == saved_main["rect"],
          f"main is back at {saved_main['rect']} on workspace 2: {windows(restored, APP)}")
    check(len(r_aux) == 1 and r_aux[0]["rect"] == [0, PANEL, WIDTH, HEIGHT - PANEL],
          f"aux is back maximized on workspace 1: {windows(restored, APP)}")
    results["G-SESSION-RESTORE-GTK"] = (
        "a GTK 4.23.2 app's moved, resized, workspace-2 window and its maximized window come back after "
        "SIGTERM and a new compositor, through GTK's saved session id")
    # Ending it: close both with Ctrl+W (aux focused, then main).
    app2.send_signal(signal.SIGTERM)
    wait_exit(app2, "the restored logout app")

    # --- App exit: one window, closed and launched again on the same compositor.
    exit_app = APP + ".Exit"
    first = client(client_old, exit_app, 1, "exit-1")
    w = settle(lambda d: len(windows(d, exit_app)) == 1 and tuple(windows(d, exit_app)[0]["rect"][2:]) == MAIN,
               "exit app placed")
    placed_rect = windows(w, exit_app)[0]["rect"]
    moved = move_and_resize(xwin, exit_app, placed_rect, [], 200, 90, -60, 70)
    click(xwin, free_point(moved["rect"], []))
    settle(lambda d: d["focused"] == moved["id"], "exit app focused")
    key("ctrl+w")
    check(wait_exit(first, "the exit app after Ctrl+W") == 0, "the exit app quit uncleanly")
    check(state_file(exit_app).exists(), "GTK saved the exit app's state at quit")
    second = client(client_old, exit_app, 1, "exit-2")
    back = settle(lambda d: len(windows(d, exit_app)) == 1, "exit app relaunched")
    time.sleep(0.5)
    back = windows(read(state), exit_app)[0]
    check(back["rect"] == moved["rect"], f"exit app back at {moved['rect']}: {back}")
    check("restore-window main reason 1" in client_lines("exit-2"), client_lines("exit-2"))
    check("session restored" in log_of("exit-2"), "exit app's session not restored")
    # The same window maximized, closed and launched again.
    key("super+Up")
    settle(lambda d: windows(d, exit_app)[0]["rect"] == [0, PANEL, WIDTH, HEIGHT - PANEL], "exit app maximized")
    key("ctrl+w")
    check(wait_exit(second, "the maximized exit app after Ctrl+W") == 0, "the exit app quit uncleanly")
    third = client(client_old, exit_app, 1, "exit-3")
    settle(lambda d: len(windows(d, exit_app)) == 1, "exit app relaunched again")
    time.sleep(0.5)
    back_max = windows(read(state), exit_app)[0]
    check(back_max["rect"] == [0, PANEL, WIDTH, HEIGHT - PANEL], f"exit app back maximized: {back_max}")
    receipt["steps"].append({"exit_moved": moved, "exit_restored": back, "exit_restored_maximized": back_max})
    results["G-SESSION-RESTORE-GTK-EXIT"] = (
        "a GTK 4.23.2 app closed with Ctrl+W and launched again gets its window back, moved and resized, "
        "then maximized")
    third.send_signal(signal.SIGTERM)
    wait_exit(third, "the third exit app")

    # --- Pristine: the same binary, told to start afresh, is placed as usual.
    pristine = client(client_old, exit_app, 1, "pristine", {"GTK_OVERRIDE_RESTORE_REASON": "pristine"})
    fresh = settle(lambda d: len(windows(d, exit_app)) == 1, "pristine app placed")
    time.sleep(0.5)
    fresh = windows(read(state), exit_app)[0]
    text = log_of("pristine")
    check(tuple(fresh["rect"][2:]) == MAIN and fresh["rect"] != moved["rect"], f"pristine placed as usual: {fresh}")
    check("Pristine start, not restoring state" in text and "session restored" not in text, "pristine restored state")
    check(not any(l.startswith("restore-window") for l in client_lines("pristine")), client_lines("pristine"))
    check(bound_session_manager("pristine") and "session created" in text, "pristine did not open a new session")
    receipt["steps"].append({"pristine": fresh})
    results["G-SESSION-RESTORE-GTK-PRISTINE"] = (
        "the same GTK 4.23.2 binary with GTK_OVERRIDE_RESTORE_REASON=pristine opens a new session and is placed "
        "as usual")
    pristine.send_signal(signal.SIGTERM)
    wait_exit(pristine, "the pristine app")

    # --- GNOME 51's GTK 4.24: moved, resized, closed, launched again.
    app424 = APP + ".Gtk424"
    c1 = client(client_new, app424, 1, "gtk424-1")
    w = settle(lambda d: len(windows(d, app424)) == 1 and tuple(windows(d, app424)[0]["rect"][2:]) == MAIN,
               "GTK 4.24 app placed")
    first_rect = windows(w, app424)[0]["rect"]
    check(client_lines("gtk424-1")[0].startswith("gtk 4.24.") and "support-save no" in client_lines("gtk424-1")[0],
          client_lines("gtk424-1"))
    moved424 = move_and_resize(xwin, app424, first_rect, [], 200, 90, -60, 70)
    click(xwin, free_point(moved424["rect"], []))
    settle(lambda d: d["focused"] == moved424["id"], "GTK 4.24 app focused")
    key("ctrl+w")
    check(wait_exit(c1, "the GTK 4.24 app after Ctrl+W") == 0, "the GTK 4.24 app quit uncleanly")
    c2 = client(client_new, app424, 1, "gtk424-2")
    settle(lambda d: len(windows(d, app424)) == 1, "GTK 4.24 app relaunched")
    time.sleep(0.5)
    again = windows(read(state), app424)[0]
    check(again["rect"] == first_rect and again["rect"] != moved424["rect"],
          f"GTK 4.24 app placed as usual at {first_rect}, not {moved424['rect']}: {again}")
    for name in ("gtk424-1", "gtk424-2"):
        check(".get_session(" not in log_of(name), f"{name} asked for a session")
    check(not state_file(app424).exists(), "GTK 4.24 saved session state")
    receipt["steps"].append({"gtk424_first": first_rect, "gtk424_moved": moved424, "gtk424_again": again})
    results["G-SESSION-RESTORE-GTK424"] = (
        "the same app built against GNOME 51's GTK 4.24 never asks for a session and, moved, resized, closed and "
        "relaunched, is placed as usual, as on GNOME 51")
    c2.send_signal(signal.SIGTERM)
    wait_exit(c2, "the relaunched GTK 4.24 app")
    check(core.poll() is None, "compositor-2 exited")
    check(stop(core, "compositor-2") == 0, "compositor-2 exited uncleanly")
    success = True
except AssertionError as error:
    receipt["failure"] = str(error)
    if state.exists():
        shutil.copy(state, out / "compositor-state-at-failure.json")
    print(f"session-restore-gtk: FAIL {error}", file=sys.stderr)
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
    with (out / "assertions.txt").open("w") as fh:
        for gate in ("G-SESSION-RESTORE-GTK", "G-SESSION-RESTORE-GTK-EXIT", "G-SESSION-RESTORE-GTK-PRISTINE",
                     "G-SESSION-RESTORE-GTK424"):
            fh.write(f"{gate} {'pass' if gate in results else 'fail'} {results.get(gate, 'not reached')}\n")
sys.exit(0 if success else 1)
