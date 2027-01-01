#!/usr/bin/python3
"""Full session restore, inside the session-restore-full container.

Usage: run.py --out DIR --compositor PATH --prefix PREFIX --share DIR --portals-conf FILE
              (--extensions PATH --transfer PATH --assist PATH | --flatpak [--flatpak-app DIR])

Each login is a new private session bus and a new tuna-compositor, nested
on Xvfb in the scrolling layout, on the same home: state survives only on
disk. xdg-desktop-portal is the patched one (build.sh), activated on that
bus with the Tuna portal configuration; its Inhibit backend is GTK's and
its SaveRestore backend the compositor. The app is GTK's session-restore
demo, built against the patched GTK. Real xdotool input types into it and
arranges its four windows.

  G-RESTORE-PORTAL    the app registers through the SaveRestore portal, not
                      gnome-session's private API
  G-RESTORE-LOGOUT    after logout and login it is relaunched, and its
                      windows are back on their workspaces, in their strip
                      columns and order, at their sizes, with what was typed,
                      down to text typed just before the logout
  G-RESTORE-CRASH     killed, it is not relaunched at the next login, and
                      its next launch recovers the windows and their text
  G-RESTORE-SLOW-SAVE an app too busy to save when the logout asks it to is
                      waited for, and what was typed last is kept
  G-RESTORE-EXTENSIONS
                      tuna-extensions, run on the patched GTK, is relaunched
                      after logout and login at the same size on the same page;
                      its search service is neither relaunched nor changes
                      what was saved, and a window opened from a search after
                      a crash recovers that page
  G-RESTORE-TRANSFER  tuna-transfer-app, reviewing a list, is relaunched after
                      logout and login on the review of the same file, and has
                      applied nothing
  G-RESTORE-ASSIST    tuna-assist-app, holding an invitation and a consent
                      after a code was typed into it, is relaunched after
                      logout and login with its window only: no state file has
                      any of them, and it asks its service for nothing

With --flatpak the app is a Flatpak that bundles the patched GTK, on a
runtime with no patches, and the gates are G-RESTORE-FLATPAK-PORTAL,
-LOGOUT, -CRASH and -SLOW-SAVE, with the stored window session also bound to the app's
ID, and:

  G-RESTORE-FLATPAK-ISOLATION  a second Flatpak given the first one's window
                               session id and state file path gets a new,
                               empty session and cannot read the file

--flatpak-app DIR runs the app built in DIR by flatpak-builder on the
runtime it names, which has to be installed already (gnome-app.sh).
"""
import argparse
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

from gi.repository import GLib

WIDTH, HEIGHT = 1280, 800
SOCKET = "tuna-restore-full"
APP = "org.gtk.SessionRestoreExample"
EXTENSIONS_APP = "org.tuna.Extensions"
TRANSFER_APP = "org.tunaos.TransferApp"
ASSIST_APP = "org.tunaos.AssistApp"

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("--out", type=Path, required=True)
parser.add_argument("--compositor", type=Path, required=True)
parser.add_argument("--extensions", type=Path)
parser.add_argument("--transfer", type=Path)
parser.add_argument("--assist", type=Path)
parser.add_argument("--prefix", type=Path, required=True)
parser.add_argument("--share", type=Path, required=True)
parser.add_argument("--portals-conf", type=Path, required=True)
parser.add_argument("--flatpak", action="store_true")
parser.add_argument("--flatpak-app", type=Path)
parser.add_argument("--home", type=Path, help="the user's home (default: in --out; in /home with --flatpak)")
args = parser.parse_args()
if not args.flatpak and not (args.extensions and args.transfer and args.assist):
    parser.error("--extensions, --transfer and --assist are required without --flatpak")
out = args.out
# A Flatpak's home holds its repository: kept out of the artifacts, and out
# of /tmp and /var, which the sandbox replaces.
home = args.home or (Path("/home/tuna-restore") if args.flatpak else out / "home")
prefix_gates = "G-RESTORE-FLATPAK" if args.flatpak else "G-RESTORE"
GATES = ["PORTAL", "LOGOUT", "CRASH", "SLOW-SAVE",
         *(["ISOLATION"] if args.flatpak else ["EXTENSIONS", "TRANSFER", "ASSIST"])]
INTRUDER = "org.tuna.SessionRestoreIntruder"
RUNTIME = "org.tuna.SessionRestore.Platform"
shutil.rmtree(home, ignore_errors=True)
runtime = Path("/tmp/tuna-restore-full")
shutil.rmtree(runtime, ignore_errors=True)
runtime.mkdir(mode=0o700)
data, state_home, config = home / "data", home / "state", home / "config"
for d in (data / "applications", data / "dbus-1/services", state_home, config):
    d.mkdir(parents=True)
portals = home / "portals"
portals.mkdir()
state = out / "compositor-state.json"
stub_shell = out / "stub-shell"
stub_shell.write_text("#!/bin/sh\nexec sleep 2147483647\n")
stub_shell.chmod(0o755)
schemas = out / "schemas"
schemas.mkdir(exist_ok=True)
for xml in list((args.share / "glib-2.0/schemas").iterdir()):
    shutil.copy(xml, schemas)
for xml in Path("/usr/share/glib-2.0/schemas").glob("*.xml"):
    if not (schemas / xml.name).exists():
        shutil.copy(xml, schemas)
subprocess.run(["glib-compile-schemas", "--targetdir", str(schemas), str(schemas)], check=True)

shutil.copy(args.share / "xdg-desktop-portal/portals/tuna-session.portal", portals)
shutil.copy("/usr/share/xdg-desktop-portal/portals/gtk.portal", portals)
shutil.copy(args.portals_conf, portals / "tuna-portals.conf")

env = {k: v for k, v in os.environ.items()
       if k not in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DBUS_SESSION_BUS_ADDRESS")}
env.update(HOME=str(home), XDG_RUNTIME_DIR=str(runtime), XDG_CONFIG_HOME=str(config), XDG_DATA_HOME=str(data),
           XDG_STATE_HOME=str(state_home), GSETTINGS_BACKEND="keyfile", GSETTINGS_SCHEMA_DIR=str(schemas),
           XDG_CURRENT_DESKTOP="Tuna", LIBGL_ALWAYS_SOFTWARE="1", TUNA_XWAYLAND="0",
           TUNA_COMPOSITOR_STATE=str(state), DISPLAY=":99", TUNA_SESSION_KIND="hardware",
           GDK_BACKEND="wayland", GTK_DEBUG="session-mgmt", GSK_RENDERER="cairo", GTK_A11Y="none")
if args.flatpak:
    env.update(XDG_DATA_DIRS=f"{data}/flatpak/exports/share:/usr/local/share:/usr/share",
               GDK_DISABLE="gl,vulkan")

# What the session bus activates, with the compositor's display.
backend_env = f"env WAYLAND_DISPLAY={SOCKET} GDK_BACKEND=wayland"
services = {
    "org.freedesktop.portal.Desktop":
        f"/usr/bin/env XDG_DESKTOP_PORTAL_DIR={portals} {args.prefix}/libexec/xdg-desktop-portal --verbose",
    "org.freedesktop.impl.portal.desktop.gtk": f"/usr/bin/{backend_env} /usr/libexec/xdg-desktop-portal-gtk",
}
for name, command in services.items():
    (data / "dbus-1/services" / f"{name}.service").write_text(f"[D-BUS Service]\nName={name}\nExec={command}\n")

demo = args.prefix / "bin/session-restore-demo"
if args.flatpak:
    desktop_file = data / "flatpak/exports/share/applications" / f"{APP}.desktop"
else:
    desktop_file = data / "applications" / f"{APP}.desktop"
    desktop_file.write_text(
        f"[Desktop Entry]\nType=Application\nName=Session Restore Demo\nExec={demo}\nTerminal=false\n")

# The same binaries that run on stock GTK, loading the patched one. Not part of
# the Flatpak run.
patched = f"/usr/bin/env LD_LIBRARY_PATH={args.prefix}/lib64"
extensions = f"{patched} {args.extensions}"
if not args.flatpak:
    for app, name, command in ((EXTENSIONS_APP, "Extensions", extensions),
                               (TRANSFER_APP, "Transfer", f"{patched} {args.transfer} %f"),
                               (ASSIST_APP, "Remote Help", f"{patched} {args.assist}")):
        (data / "applications" / f"{app}.desktop").write_text(
            f"[Desktop Entry]\nType=Application\nName={name}\nExec={command}\nTerminal=false\n")


def flatpak_runtime(work, repo):
    """A runtime with this container's unpatched libraries and data."""
    platform = f"{RUNTIME}/{os.uname().machine}/1"
    tree = work / "runtime"
    for name in ("lib", "bin", "etc", "share"):
        (tree / "files" / name).mkdir(parents=True)
    (tree / "files/lib64").symlink_to("lib")
    library_path = {"LD_LIBRARY_PATH": str(args.prefix / "lib64")}
    for binary in (demo, args.prefix / "bin/session-probe"):
        ldd = subprocess.check_output(["ldd", str(binary)], env=os.environ | library_path, text=True)
        for library in re.findall(r"\s(/\S+)", ldd):
            if not library.startswith(f"{args.prefix}/"):
                shutil.copy(library, tree / "files/lib")
    shutil.copy(shutil.which("ldconfig", path="/usr/sbin:/usr/bin"), tree / "files/bin/ldconfig")
    (tree / "files/etc/ld.so.conf").touch()
    shutil.copytree("/etc/fonts", tree / "files/etc/fonts")
    for name in ("X11", "fontconfig", "fonts", "glib-2.0", "icons", "mime", "xkeyboard-config-2"):
        if Path("/usr/share", name).is_dir():
            shutil.copytree(Path("/usr/share", name), tree / "files/share" / name, symlinks=True)
    (tree / "metadata").write_text(f"[Runtime]\nname={RUNTIME}\nruntime={platform}\nsdk={platform}\n")
    run_long(["flatpak", "build-export", "--disable-fsync", "--runtime", "--files=files", str(repo), str(tree), "1"])
    return platform


def flatpak_install():
    """The demo with the patched GTK bundled, and a second app, both holding
    the probe, on a runtime without the patches."""
    work = Path("/tmp/tuna-restore-flatpak-build")
    shutil.rmtree(work, ignore_errors=True)
    repo = work / "repo"
    if args.flatpak_app:
        metadata = (args.flatpak_app / "metadata").read_text()
        platform = re.search(r"^runtime=(.+)$", metadata, re.M).group(1)
    else:
        platform = flatpak_runtime(work, repo)
    for app in (APP, INTRUDER):
        tree = work / app
        if args.flatpak_app:
            shutil.copytree(args.flatpak_app / "files", tree / "files", symlinks=True)
        else:
            (tree / "files/bin").mkdir(parents=True)
            (tree / "files/lib").mkdir()
            shutil.copy(args.prefix / "bin/session-probe", tree / "files/bin")
        if app == APP and not args.flatpak_app:
            shutil.copy(demo, tree / "files/bin")
            gtk = args.prefix / "lib64/libgtk-4.so.1"
            shutil.copy(gtk, tree / "files/lib/libgtk-4.so.1")
        command = "session-probe"
        if app == APP:
            command = demo.name
            export = tree / "export/share/applications"
            export.mkdir(parents=True)
            (export / f"{app}.desktop").write_text(
                f"[Desktop Entry]\nType=Application\nName=Session Restore Demo\nExec={command}\nTerminal=false\n")
        else:
            (tree / "export").mkdir()
        (tree / "metadata").write_text(
            f"[Application]\nname={app}\nruntime={platform}\ncommand={command}\n"
            "\n[Context]\nshared=ipc;\nsockets=wayland;\n")
        run_long(["flatpak", "build-export", "--disable-fsync", str(repo), str(tree), "1"])
    run_long(["flatpak", "remote-add", "--user", "--no-gpg-verify", "proof", f"file://{repo}"])
    for app in (APP, INTRUDER):
        run_long(["flatpak", "install", "--user", "-y", "--noninteractive", "proof", app])


def check_bundled_gtk():
    """The app runs in a sandbox and with its own GTK, not a runtime's."""
    pid = client_pids()[0]
    info = Path(f"/proc/{pid}/root/.flatpak-info").read_text()
    check(f"name={APP}\n" in info, f"not in the sandbox of {APP}: {info}")
    gtk = {line.split()[-1] for line in Path(f"/proc/{pid}/maps").read_text().splitlines() if "/libgtk-4.so" in line}
    check(gtk and all(path.startswith("/app/") for path in gtk), f"GTK is loaded from {gtk}")
    receipt["runtime"] = re.search(r"^runtime=(.+)$", info, re.M).group(1)


def run_long(argv):
    subprocess.run(argv, env=env, check=True, timeout=180, stdout=sys.stderr)


def probe(app, *arguments):
    """What session-probe prints from inside the sandbox of `app`."""
    done = subprocess.run(["flatpak", "run", "--user", "--command=session-probe", app, *arguments],
                          env=env | {"WAYLAND_DISPLAY": SOCKET}, capture_output=True, text=True, timeout=30)
    check(done.returncode == 0, f"the probe in {app} failed: {done.stdout}{done.stderr}")
    return done.stdout.strip()


def window_sessions():
    """The ids of the stored window sessions that hold windows, with the
    sandbox each is bound to."""
    stored = read(data / "tuna/window-sessions.json")["sessions"]
    return {key: value.get("sandbox") for key, value in stored.items() if value.get("toplevels")}


def state_files():
    directory = home / ".var/app" / APP / ".local/state" if args.flatpak else state_home
    return list(directory.glob(f"{APP}@*.state"))


HELPERS = "xdg-desktop-portal|xdg-permission-store|xdg-document-portal|xdg-dbus-proxy"
children, logs = [], []
receipt = {"steps": []}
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
        except (OSError, ValueError, KeyError, IndexError, subprocess.SubprocessError, GLib.Error):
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


def windows(app=APP):
    return [w for w in read(state)["windows"] if w.get("app_id") == app]


def extensions_size():
    """Width, height and workspace of the one Extensions window, once still."""
    previous = []

    def same():
        time.sleep(0.8)
        found = [[*w["rect"][2:], w.get("workspace")] for w in windows(EXTENSIONS_APP)]
        previous.append(found)
        return len(previous) > 1 and len(found) == 1 and previous[-2] == found and found[0]

    return wait(same, "a settled Extensions window")


def extensions_states():
    return {f.name: f.read_bytes() for f in state_home.glob(f"{EXTENSIONS_APP}@*.state")}


def saved_state_of(app):
    """The app's own state and its one window's, as its state file has them."""
    files = list(state_home.glob(f"{app}@*.state"))
    check(len(files) == 1, f"one state file of {app}: {files}")
    raw = GLib.Bytes.new(files[0].read_bytes())
    doc = GLib.Variant.new_from_bytes(GLib.VariantType("(a{sv}a{sv}a(a{sv}a{sv}))"), raw, False).unpack()
    check(len(doc[2]) == 1, f"one saved window of {app}: {doc}")
    return doc[1], doc[2][0][1]


def saved_page():
    return saved_state_of(EXTENSIONS_APP)[1].get("page")


def forget():
    """Nothing of the earlier gates comes back at the next login."""
    for directory in (state_home, data / "tuna"):
        shutil.rmtree(directory, ignore_errors=True)
    state_home.mkdir()


def app_window(app, number, label):
    """Waits for the relaunch of `app` at login `number`, and its one window."""
    wait(lambda: f"relaunching {app}" in log_of(f"compositor-{number}"), f"{label} is relaunched", 15)
    wait(lambda: len(windows(app)) == 1, f"one {label} window", 30)
    time.sleep(3)
    check(len(windows(app)) == 1, f"one {label} window: {windows(app)}")


def focus_of(app):
    wait(lambda: read(state).get("focused") in [w["id"] for w in windows(app)], f"{app} has the focus")


def assist_stub(number):
    """The stand-in service of this login, and what it was asked."""
    name = f"assist-stub-{number}"
    spawn(["/usr/bin/python3", "-I", str(Path(__file__).parent / "assist-stub.py")], name)
    wait(lambda: "ready" in log_of(name), "the stand-in service")
    return lambda: log_of(name).splitlines()[1:]


def search_call(method, *values):
    """A call to Extensions' search provider, once it serves it."""
    wait(lambda: run(["gdbus", "call", "--session", "--dest", EXTENSIONS_APP, "--object-path",
                      "/org/tuna/Extensions/SearchProvider", "--method",
                      f"org.gnome.Shell.SearchProvider2.{method}", *values]), f"the search provider's {method}")


def search_service(name):
    """Extensions as D-Bus starts it for the overview's search."""
    spawn([*extensions.split(), "--gapplication-service"], name, {"WAYLAND_DISPLAY": SOCKET})
    search_call("GetInitialResultSet", "['dock']")


def layout():
    """Title to (x relative to the leftmost, y, width, height, workspace):
    where the strip is scrolled to is not part of the layout."""
    found = windows()
    left = {}
    for w in found:
        ws = w.get("workspace")
        left[ws] = min(left.get(ws, w["rect"][0]), w["rect"][0])
    return {w.get("title"): [w["rect"][0] - left[w.get("workspace")], *w["rect"][1:], w.get("workspace")]
            for w in found}


def settled_layout(label):
    previous = []

    def same():
        time.sleep(0.8)
        now = layout()
        previous.append(now)
        return now if len(previous) > 1 and previous[-2] == now else False

    return wait(same, label)


def client_pids():
    pids = []
    for proc in Path("/proc").iterdir():
        if proc.name.isdigit():
            try:
                cmdline = (proc / "cmdline").read_bytes().split(b"\0")
            except OSError:
                continue
            # In the sandbox it is named without its directory.
            if cmdline and cmdline[0] in (str(demo).encode(), demo.name.encode()):
                pids.append(int(proc.name))
    return pids


def login(number):
    """A new session: its own bus, then the compositor."""
    bus = runtime / f"bus-{number}"
    env.pop("DBUS_SESSION_BUS_ADDRESS", None)
    daemon = spawn(["dbus-daemon", "--session", "--nofork", f"--address=unix:path={bus}"], f"bus-{number}")
    wait(bus.exists, "session bus")
    env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={bus}"
    state.unlink(missing_ok=True)
    name = f"compositor-{number}"
    core = spawn([str(args.compositor), "--backend", "winit", "--width", str(WIDTH), "--height", str(HEIGHT),
                  "--socket", SOCKET, "--shell-bin", str(stub_shell)], name)
    wait(lambda: read(state)["rendered_frames"] >= 1, f"{name} ready")
    wait(lambda: "serving org.gnome.SessionManager" in log_of(name), f"{name} serves the session manager")
    xwin = wait(lambda: run(["xdotool", "search", "--pid", str(core.pid), "--name", "Smithay"]), f"{name} window")
    run(["xdotool", "windowfocus", "--sync", xwin.splitlines()[0]])
    return core, daemon


def pids_of(*binaries):
    names = [str(binary).encode() for binary in binaries if binary]
    pids = []
    for proc in Path("/proc").iterdir():
        if proc.name.isdigit():
            try:
                cmdline = (proc / "cmdline").read_bytes().split(b"\0")
            except OSError:
                continue
            if cmdline and cmdline[0] in names:
                pids.append(int(proc.name))
    return pids


def extensions_pids():
    return pids_of(args.extensions)


def app_pids():
    return client_pids() + pids_of(args.extensions, args.transfer, args.assist)


def end_processes(daemon):
    """Logind ends what is left of a session: its bus and all on it."""
    for pid in app_pids():
        os.kill(pid, signal.SIGKILL)
    daemon.terminate()
    daemon.wait(timeout=10)
    subprocess.run(["pkill", "-f", HELPERS])
    time.sleep(1)


def logout(core, daemon):
    run(["gdbus", "call", "--session", "--dest", "org.gnome.SessionManager", "--object-path",
         "/org/gnome/SessionManager", "--method", "org.gnome.SessionManager.Logout", "2"])
    check(core.wait(timeout=30) == 0, "the compositor did not end the session cleanly")
    end_processes(daemon)


def slow_logout(core, daemon):
    """Log out without a dialog while the app hangs for longer than the
    session waits for anything but a save. Returns the texts it saved."""
    pids = client_pids()
    for pid in pids:
        os.kill(pid, signal.SIGSTOP)
    before = saved_texts()
    spawn(["gdbus", "call", "--session", "--dest", "org.gnome.SessionManager", "--object-path",
           "/org/gnome/SessionManager", "--method", "org.gnome.SessionManager.Logout", "1"], "slow-logout")
    time.sleep(2.5)
    check(core.poll() is None, "the session ended without waiting for the app to save")
    for pid in pids:
        os.kill(pid, signal.SIGCONT)
    check(core.wait(timeout=30) == 0, "the compositor did not end the session cleanly")
    end_processes(daemon)
    return before, saved_texts()


def key(*keys):
    for k in keys:
        run(["xdotool", "key", "--clearmodifiers", k])
        time.sleep(0.4)


def type_text(text):
    run(["xdotool", "type", "--delay", "40", text])
    time.sleep(0.4)


def focused():
    doc = read(state)
    return next((w.get("title") for w in windows() if w["id"] == doc.get("focused")), None)


def focus_window(title):
    for direction in ["super+Left"] * 3 + ["super+Right"] * 3:
        if focused() == title:
            return
        key(direction)
    check(focused() == title, f"could not focus {title}: {windows()}")


def fill(title):
    """A new window has the title entry focused."""
    type_text(title)
    wait(lambda: title in layout(), f"window titled {title}")
    key("Tab", "space", "Tab")
    type_text(f"notes of {title}")


def saved_texts():
    files = state_files()
    check(len(files) == 1, f"one state file: {files}")
    raw = GLib.Bytes.new(files[0].read_bytes())
    doc = GLib.Variant.new_from_bytes(GLib.VariantType("(a{sv}a{sv}a(a{sv}a{sv}))"), raw, False).unpack()
    return {w[1]["title"]: (w[1].get("text"), w[1].get("wrap")) for w in doc[2] if "title" in w[1]}


success = False
try:
    spawn(["Xvfb", ":99", "-screen", "0", f"{WIDTH}x{HEIGHT}x24", "-nolisten", "tcp", "-noreset"], "xvfb")
    wait(lambda: subprocess.run(["xdotool", "getdisplaygeometry"], env=env, capture_output=True).returncode == 0, "Xvfb")
    if args.flatpak:
        flatpak_install()
    run(["gsettings", "set", "org.tuna.shell.wm", "layout-mode", "scrolling"])

    # --- First login: a column of two and one of one, another on workspace 2.
    core, daemon = login(1)
    spawn(["gio", "launch", str(desktop_file)], "app-1", {"WAYLAND_DISPLAY": SOCKET})
    wait(lambda: len(windows()) == 1, "the first window")
    wait(lambda: "Registered with the portal" in log_of("app-1"), "GTK registers through the portal")
    if args.flatpak:
        check_bundled_gtk()
    check("Registered restore, " not in log_of("app-1"), "GTK also used gnome-session's API")
    wait(lambda: "registered with the portal as" in log_of("compositor-1"), "the compositor is the backend")
    results["PORTAL"] = ("the Flatpak, with the patched GTK bundled, registered through" if args.flatpak
                         else "the app registered through") + " org.freedesktop.portal.SaveRestore"
    time.sleep(1)
    fill("alpha")
    key("ctrl+n")
    wait(lambda: len(windows()) == 2, "the second window")
    time.sleep(1)
    fill("bravo")
    key("ctrl+n")
    wait(lambda: len(windows()) == 3, "the third window")
    time.sleep(1)
    fill("charlie")
    before_column = settled_layout("three columns")
    # charlie joins bravo's column, which is then cycled to another width
    key("super+shift+bracketleft", "super+r")
    column = settled_layout("a column of two")
    check(column["bravo"][0] == column["charlie"][0] and column != before_column, f"no shared column: {column}")
    # A column of its own to the right of that one: column order matters.
    key("ctrl+n")
    wait(lambda: len(windows()) == 4, "the fourth window")
    time.sleep(1)
    fill("delta")
    focus_window("alpha")
    key("super+ctrl+Page_Down")
    wait(lambda: layout()["alpha"][4] != layout()["bravo"][4], "alpha on another workspace")
    key("super+Page_Up")
    last = wait(lambda: focused() in ("bravo", "charlie", "delta") and focused(), "workspace 1 is focused again")
    saved = settled_layout("arranged")
    check(saved["delta"][0] > saved["bravo"][0] == saved["charlie"][0], f"not two columns: {saved}")
    # Typed last and not waited for: only a save at logout can have it.
    type_text(" and more")
    typed = {title: f"notes of {title}" for title in ("alpha", "bravo", "charlie", "delta")}
    typed[last] += " and more"
    logout(core, daemon)
    texts = saved_texts()
    check({k: v[0] for k, v in texts.items()} == typed, f"the logout saved {texts}")
    check(all(v[1] for v in texts.values()), f"the check button was saved off: {texts}")
    receipt["steps"].append({"logout": saved, "texts": texts})

    # --- Second login: it all comes back.
    core, daemon = login(2)
    wait(lambda: f"relaunching {APP}" in log_of("compositor-2"), "the app is relaunched", 15)
    wait(lambda: len(windows()) == 4, "four windows again", 30)
    time.sleep(2)
    back = settled_layout("restored")
    receipt["steps"].append({"restored": back})
    check(back == saved, f"layout differs:\n  saved    {saved}\n  restored {back}")
    # Saving again writes what the windows now hold, not what was read.
    logout(core, daemon)
    texts = saved_texts()
    check({k: v[0] for k, v in texts.items()} == typed, f"restored windows hold {texts}")
    if args.flatpak:
        bound = window_sessions()
        check(bound and all(v == {"engine": "org.flatpak", "app-id": APP} for v in bound.values()),
              f"the window session is not bound to the app: {bound}")
    results["LOGOUT"] = ("relaunched at login with its four windows on their workspaces, in their "
                         "columns at their sizes, with their text, the last typed included"
                         + (", its window session bound to its app ID" if args.flatpak else ""))

    # --- A crash: not relaunched, recovered on the next launch.
    core, daemon = login(3)
    wait(lambda: len(windows()) == 4, "relaunched a second time", 30)
    time.sleep(3)
    for pid in client_pids():
        os.kill(pid, signal.SIGKILL)
    wait(lambda: not windows(), "the app is gone")
    time.sleep(2)
    logout(core, daemon)
    core, daemon = login(4)
    wait(lambda: "saved instance(s) to relaunch" in log_of("compositor-4"), "the login is read")
    time.sleep(5)
    check(not windows() and not client_pids(), "a crashed app was relaunched")
    if args.flatpak:
        sessions = window_sessions()
        check(len(sessions) == 1, f"one window session: {sessions}")
        session_id, secret = next(iter(sessions)), str(state_files()[0])
        # The other app first: a session it opened would be taken for good.
        tried = {"session": probe(INTRUDER, "open", session_id), "state": probe(INTRUDER, "read", secret)}
        own = {"session": probe(APP, "open", session_id), "state": probe(APP, "read", secret)}
        receipt["steps"].append({"other app": tried, "own sandbox": own})
        check(own == {"session": "restored", "state": "read"}, f"the probe proves nothing: {own}")
        check(tried == {"session": "created", "state": "refused"}, f"another Flatpak got in: {tried}")
        results["ISOLATION"] = ("a second Flatpak given the app's window session id and state file path got a "
                                "new session and could not read the file; the app's own sandbox could do both")
    spawn(["gio", "launch", str(desktop_file)], "app-4", {"WAYLAND_DISPLAY": SOCKET})
    wait(lambda: len(windows()) == 4, "four windows recovered", 30)
    check("reason 2" in log_of("app-4"), "the launch after a crash is not a recovery")
    time.sleep(2)
    recovered = settled_layout("recovered")
    receipt["steps"].append({"recovered": recovered})
    check(set(recovered) == set(typed), f"titles lost: {recovered}")
    logout(core, daemon)
    texts = saved_texts()
    check({k: v[0] for k, v in texts.items()} == typed, f"recovered windows hold {texts}")
    results["CRASH"] = "killed, it was not relaunched and its next launch recovered its windows and text"

    # --- A slow save: the new window is only in the save the logout asks for.
    core, daemon = login(5)
    wait(lambda: len(windows()) == 4, "relaunched after the recovery", 30)
    time.sleep(3)
    key("ctrl+n")
    wait(lambda: len(windows()) == 5, "a fifth window")
    time.sleep(1)
    fill("echo")
    type_text(" and the end")
    typed["echo"] = "notes of echo and the end"
    before, texts = slow_logout(core, daemon)
    receipt["steps"].append({"slow_save": {"before": before, "after": texts}})
    check(before.get("echo", ("",))[0] != typed["echo"], "an autosave came first, so this shows nothing")
    check({k: v[0] for k, v in texts.items()} == typed, f"the slow save holds {texts}")
    results["SLOW-SAVE"] = "hung for 2.5 s as the logout asked it to save, it was waited for and lost nothing"

    # --- Tuna's Extensions window: its size and open page.
    if not args.flatpak:
        core, daemon = login(6)
        wait(lambda: len(windows()) == 5, "the demo is back before Extensions starts", 30)
        time.sleep(2)
        desktop = str(data / "applications" / f"{EXTENSIONS_APP}.desktop")
        spawn(["gio", "launch", desktop], "extensions-1", {"WAYLAND_DISPLAY": SOCKET})
        first = extensions_size()
        # The new window has the focus: cycle its column to another width.
        key("super+r")
        sized = extensions_size()
        check(sized != first, f"the Extensions window kept its size: {sized}")
        # A second launch hands its page to the running window.
        spawn([*extensions.split(), "--extension", "builtin:dock"], "extensions-2", {"WAYLAND_DISPLAY": SOCKET})
        time.sleep(3)
        logout(core, daemon)
        check(saved_page() == "builtin:dock", f"the logout saved the page {saved_page()!r}")

        core, daemon = login(7)
        wait(lambda: f"relaunching {EXTENSIONS_APP}" in log_of("compositor-7"), "Extensions is relaunched", 15)
        back = extensions_size()
        receipt["steps"].append({"extensions": {"saved": sized, "restored": back}})
        check(back == sized, f"Extensions came back as {back}, not {sized}")
        time.sleep(2)
        # Saving again writes the page now open.
        logout(core, daemon)
        check(saved_page() == "builtin:dock", f"the restored window is on {saved_page()!r}")

        # Killed: its page waits for the next window.
        core, daemon = login(8)
        wait(lambda: f"relaunching {EXTENSIONS_APP}" in log_of("compositor-8"), "Extensions is relaunched", 15)
        extensions_size()
        time.sleep(2)
        for pid in extensions_pids():
            os.kill(pid, signal.SIGKILL)
        wait(lambda: not windows(EXTENSIONS_APP), "Extensions is gone")
        time.sleep(2)
        logout(core, daemon)

        # A search alone does not register for restore.
        core, daemon = login(9)
        time.sleep(5)
        before = extensions_states()
        search_service("extensions-search-9")
        time.sleep(2)
        logout(core, daemon)
        check(extensions_states() == before, "a search changed the saved state")

        core, daemon = login(10)
        time.sleep(5)
        check(not windows(EXTENSIONS_APP) and not extensions_pids(), "a search run was relaunched")
        search_service("extensions-search-10")
        search_call("LaunchSearch", "['dock']", "0")
        recovered = extensions_size()
        check(recovered == sized, f"Extensions was recovered as {recovered}, not {sized}")
        time.sleep(2)
        logout(core, daemon)
        check(saved_page() == "builtin:dock", f"the recovered window is on {saved_page()!r}")
        results["EXTENSIONS"] = ("relaunched at login with its window at the same size, on the Dock's page; "
                                 "a search alone left that state as it was, and the window a search "
                                 "opened after a crash recovered it")

        # --- The transfer app: the review of an opened list.
        forget()
        transfer_list = home / "transfer-list.json"
        transfer_list.write_text(json.dumps({
            "format": "org.tunaos.TransferList", "version": 1,
            "settings": [{"schema": "org.gnome.desktop.interface", "key": "color-scheme",
                          "value": "prefer-dark"}]}))
        review = {"page": "review", "file": str(transfer_list)}
        scheme = ["gsettings", "get", "org.gnome.desktop.interface", "color-scheme"]
        unapplied = run(scheme)
        core, daemon = login(11)
        time.sleep(3)
        spawn(["gio", "launch", str(data / "applications" / f"{TRANSFER_APP}.desktop"), str(transfer_list)],
              "transfer-1", {"WAYLAND_DISPLAY": SOCKET})
        wait(lambda: len(windows(TRANSFER_APP)) == 1, "the Transfer window")
        time.sleep(3)
        logout(core, daemon)
        saved = saved_state_of(TRANSFER_APP)[1]
        check(saved == review, f"the logout saved {saved}")

        core, daemon = login(12)
        app_window(TRANSFER_APP, 12, "Transfer")
        # Saving again writes the page now shown.
        logout(core, daemon)
        saved = saved_state_of(TRANSFER_APP)[1]
        check(saved == review, f"the restored window shows {saved}")
        check(run(scheme) == unapplied, f"a restore applied the list: {run(scheme)}")
        results["TRANSFER"] = ("relaunched at login on the review of the same list file, with nothing of "
                               "the list applied")

        # --- Remote help: an invitation, a typed code and a consent, none kept.
        forget()
        typed_code = "TYPEDCODE7391"
        core, daemon = login(13)
        time.sleep(3)
        calls = assist_stub(13)
        spawn(["gio", "launch", str(data / "applications" / f"{ASSIST_APP}.desktop")], "assist-1",
              {"WAYLAND_DISPLAY": SOCKET})
        wait(lambda: len(windows(ASSIST_APP)) == 1, "the Remote help window")
        time.sleep(2)
        focus_of(ASSIST_APP)
        # Start has the focus on "Invite a helper": "Help someone" is next.
        key("Tab", "space")
        wait(lambda: "ListHosts" in calls(), "the hosts are listed")
        time.sleep(1)
        # Browsing has the focus on Cancel: back past the entry to the host.
        key("shift+Tab", "shift+Tab", "space", "Tab")
        type_text(typed_code)
        key("Return")
        wait(lambda: any(c.startswith("Pair ") and c.endswith(typed_code) for c in calls()),
             "the typed code reaches the app")
        time.sleep(1)
        # Back to Browsing, refused: Cancel, then invite.
        key("space")
        wait(lambda: "StopBrowsing" in calls(), "the search is stopped")
        time.sleep(1)
        key("space")
        wait(lambda: "StartInvitation" in calls(), "an invitation")
        # The prompt follows, with the focus on Refuse, and holds "View only"
        # back for a second.
        time.sleep(3)
        key("shift+Tab", "space")
        wait(lambda: "Allow" in calls(), "the person's consent")
        time.sleep(2)
        logout(core, daemon)

        def nothing_kept():
            global_state, window_state = saved_state_of(ASSIST_APP)
            check(global_state == {} and window_state == {},
                  f"Remote help saved {global_state} {window_state}")
            secrets = (typed_code, "RESTORE-CODE-7391", "restore-label-otter", "restore-host-id",
                       "restore-host-heron", "5eed" * 4, "@restore-helper")
            # The consent is to this helper: their name and key stand for it.
            files = [f for f in home.rglob("*") if f.is_file()]
            for file in files:
                content = file.read_bytes()
                found = [s for s in secrets if s.encode() in content]
                check(not found, f"{file} holds {found}")
            return [str(f.relative_to(home)) for f in files]

        receipt["steps"].append({"assist": {"state files": nothing_kept()}})

        core, daemon = login(14)
        calls = assist_stub(14)
        app_window(ASSIST_APP, 14, "Remote help")
        check(not calls(), f"the restored window asked for {calls()}")
        logout(core, daemon)
        nothing_kept()
        results["ASSIST"] = ("relaunched at login with its window only: after a typed code, an invitation and "
                             "a consent no state file held any of them, and the restored window asked its "
                             "service (a stand-in) for nothing")
    success = True
except (AssertionError, subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
    receipt["failure"] = str(error)
    print(f"session-restore-full: FAIL {error}", file=sys.stderr)
    if isinstance(error, subprocess.CalledProcessError):
        print(error.output, file=sys.stderr)
    try:
        print(json.dumps(windows(), indent=1), file=sys.stderr)
    except (OSError, ValueError, KeyError):
        pass
finally:
    for pid in app_pids():
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    subprocess.run(["pkill", "-f", HELPERS])
    for proc in reversed(children):
        if proc.poll() is None:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
    for log in logs:
        log.close()
    receipt["passed"] = success
    (out / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
    with (out / "assertions.txt").open("w") as fh:
        for gate in GATES:
            fh.write(f"{prefix_gates}-{gate} {'pass' if gate in results else 'fail'} "
                     f"{results.get(gate, 'not reached')}\n")
sys.exit(0 if success else 1)
