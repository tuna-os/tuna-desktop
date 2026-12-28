"""One isolated desktop session: its own X server, buses, home and settings.

`start` detaches a keeper (`serve`) under scripts/lib/tuna-proof-session,
which owns every process of the session and stops them all with it. The
keeper writes session.json; every later command attaches through that file.
Nothing here touches the caller's display, bus, dconf or home.
"""
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from .errors import AgentError

ROOT = Path(__file__).resolve().parents[3]
LIB = ROOT / "scripts" / "lib"
NAME = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,40}$")
# Never inherited: they would point the session at the caller's desktop.
OUTER = ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DBUS_SESSION_BUS_ADDRESS",
         "AT_SPI_BUS_ADDRESS", "XAUTHORITY", "DESKTOP_STARTUP_ID", "XDG_ACTIVATION_TOKEN",
         "XDG_SESSION_ID", "XDG_SEAT", "XDG_VTNR", "GSETTINGS_SCHEMA_DIR", "TUNA_CONTROL_SOCKET",
         "GTK_THEME", "GTK_IM_MODULE", "IBUS_ADDRESS", "PULSE_SERVER")
ACTIVATION = ("DISPLAY", "WAYLAND_DISPLAY", "HOME", "PATH", "XDG_RUNTIME_DIR", "XDG_CONFIG_HOME",
              "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "XDG_DATA_DIRS",
              "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE", "GDK_BACKEND", "GSETTINGS_BACKEND",
              "GSETTINGS_SCHEMA_DIR", "AT_SPI_BUS_ADDRESS", "PIPEWIRE_RUNTIME_DIR",
              "LIBGL_ALWAYS_SOFTWARE")
BINARIES = ("tuna-compositor", "tuna-shell-gtk")
SHELLS = ("gtk", "runa")
ATTACH_ENV = ("DISPLAY", "WAYLAND_DISPLAY", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS",
              "AT_SPI_BUS_ADDRESS", "HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME",
              "XDG_CACHE_HOME", "GSETTINGS_BACKEND", "GSETTINGS_SCHEMA_DIR", "GDK_BACKEND",
              "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE")


def base_dir():
    root = os.environ.get("TUNA_AGENT_HOME")
    if root:
        return Path(root)
    state = os.environ.get("XDG_STATE_HOME") or os.path.join(os.path.expanduser("~"), ".local/state")
    return Path(state) / "tuna-agent"


def find_binaries(bin_dir=None, shell="gtk"):
    """The directory holding the compositor (and the GTK shell): given, built, or installed."""
    required = BINARIES if shell == "gtk" else BINARIES[:1]
    if bin_dir:
        places = [Path(bin_dir)]
    else:
        target = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target")
        built = [p for p in (target / "debug", target / "release")
                 if all((p / b).exists() for b in required)]
        built.sort(key=lambda p: (p / BINARIES[0]).stat().st_mtime, reverse=True)
        installed = shutil.which(BINARIES[0])
        places = built + ([Path(installed).parent] if installed else [])
    for place in places:
        if all((place / b).exists() for b in required):
            return place.resolve()
    raise AgentError(
        "no Tuna binaries found. Build them (just build -p tuna-compositor -p tuna-shell-gtk "
        "-p tuna-shell-host -p tuna-wallpaper-svg -p tuna-x11-frames) or pass --bin-dir DIR")


def find_shell(shell, binaries):
    """The shell executable the compositor starts: tuna-shell-gtk, or runa-tuna for Runa."""
    if shell not in SHELLS:
        raise AgentError(f"unknown shell {shell!r}: use one of {', '.join(SHELLS)}")
    if shell == "gtk":
        return binaries / "tuna-shell-gtk"
    runa_target = Path(os.environ.get("RUNA_TARGET_DIR") or ROOT / "runa" / "target")
    candidates = [binaries / "runa-tuna", runa_target / "debug" / "runa-tuna",
                  runa_target / "release" / "runa-tuna"]
    found = [c for c in candidates if c.exists()]
    on_path = shutil.which("runa-tuna")
    if not found and on_path:
        found = [Path(on_path)]
    if not found:
        raise AgentError("runa-tuna was not found. Build it (cd runa && cargo build), or put it in "
                         "--bin-dir, or point RUNA_TARGET_DIR at its cargo target directory")
    return max(found, key=lambda c: c.stat().st_mtime).resolve()


def wait_for(check, seconds, step=0.05):
    end = time.monotonic() + seconds
    while True:
        value = check()
        if value:
            return value
        if time.monotonic() >= end:
            return None
        time.sleep(step)


def read_json(path):
    try:
        return json.loads(Path(path).read_text())
    except (OSError, ValueError):
        return None


def process_start(pid):
    """A process's start time, which tells a live PID from a reused one; None once it exited."""
    try:
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
        return None if fields[0] in "ZX" else fields[19]
    except (OSError, IndexError):
        return None


class Session:
    """A running session, as recorded in its session.json."""

    def __init__(self, directory, record):
        self.dir = Path(directory)
        self.record = record
        self.size = tuple(record["size"])

    # -- finding and starting -------------------------------------------------

    @classmethod
    def attach(cls, name="default"):
        directory = cls.directory(name)
        record = read_json(directory / "session.json")
        if not record or process_start(record["pid"]) != record["start"]:
            raise AgentError(f"no session named {name!r} is running; start one with: "
                             f"scripts/tuna-agent start --name {name}")
        return cls(directory, record)

    @staticmethod
    def directory(name):
        if not NAME.match(name):
            raise AgentError(f"bad session name {name!r}: use letters, digits, '.', '_' and '-'")
        return base_dir() / name

    @classmethod
    def names(cls):
        found = []
        for path in sorted(base_dir().glob("*/session.json")):
            try:
                found.append(cls.attach(path.parent.name))
            except AgentError:
                continue
        return found

    @classmethod
    def start(cls, name="default", size=(1280, 800), bin_dir=None, scale=1.0, timeout=60,
              welcome=False, shell="gtk"):
        directory = cls.directory(name)
        try:
            cls.attach(name)
        except AgentError:
            pass
        else:
            raise AgentError(f"session {name!r} is already running; stop it first, or use --name")
        for tool in ("Xvfb", "xdotool", "dbus-daemon", "glib-compile-schemas"):
            if not shutil.which(tool):
                raise AgentError(f"{tool} is not installed; `just dev-box` builds a container "
                                 "with everything this needs")
        binaries = find_binaries(bin_dir, shell)
        shell_bin = find_shell(shell, binaries)
        # The last run's files go: the state of a session is never mistaken for the next one's.
        if (directory / "session.json").exists() or (directory / "keeper.log").exists():
            shutil.rmtree(directory)
        directory.mkdir(parents=True, exist_ok=True)
        env = {k: v for k, v in os.environ.items() if k not in OUTER}
        command = ([sys.executable, str(LIB / "tuna-proof-session"), "--bus",
                   "--label", f"tuna-agent-{name}", "--", sys.executable,
                   str(ROOT / "scripts" / "tuna-agent"), "_serve", "--name", name,
                   "--size", f"{size[0]}x{size[1]}", "--scale", str(scale),
                   "--bin-dir", str(binaries), "--shell", shell, "--shell-bin", str(shell_bin)]
                   + (["--welcome"] if welcome else []))
        with open(directory / "keeper.log", "wb") as log:
            keeper = subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, stdout=log,
                                      stderr=log, start_new_session=True)

        def ready():
            if keeper.poll() is not None:
                return "exited"
            record = read_json(directory / "session.json")
            return record if record and record.get("ready") else None

        record = wait_for(ready, timeout)
        if not isinstance(record, dict):
            if keeper.poll() is None:
                keeper.terminate()
                keeper.wait(30)
            tail = "\n".join((tail_lines(directory / "keeper.log", 12)
                              + tail_lines(directory / "session.log", 12)))
            raise AgentError(f"the session did not start; logs in {directory}:\n{tail}")
        return cls(directory, record)

    def stop(self, timeout=25):
        from .fixture import stop_proxy
        stop_proxy(self)
        pid = self.record["pid"]
        try:
            os.kill(pid, signal.SIGTERM)
        except ProcessLookupError:
            return
        owner = self.record["owner"]
        if not wait_for(lambda: process_start(owner["pid"]) != owner["start"], timeout, 0.1):
            raise AgentError(f"the session's processes did not all stop within {timeout} s; "
                             f"see {self.dir / 'keeper.log'}")

    # -- using ----------------------------------------------------------------

    def state(self):
        """The compositor's own account of windows, layers and focus."""
        doc = read_json(self.dir / "state.json")
        if doc is None:
            raise AgentError("the compositor has not published its state yet")
        return doc

    @property
    def env(self):
        return {**self.record["env"], **(read_json(self.dir / "fixture-env.json") or {})}

    @property
    def shell(self):
        return self.record.get("shell", "gtk")

    def uptime(self):
        return max(0, time.time() - self.record.get("started", time.time()))

    def attach_env(self):
        """The variables another tool needs to talk to this session."""
        return {key: self.env[key] for key in ATTACH_ENV if key in self.env}

    def alive(self):
        return process_start(self.record["compositor"]["pid"]) == self.record["compositor"]["start"]

    def require_alive(self):
        if not self.alive():
            tail = "\n".join(tail_lines(self.dir / "session.log", 15))
            raise AgentError(f"the compositor is no longer running:\n{tail}")

    def run(self, argv, timeout=10, **options):
        """Run a helper inside the session and return its result."""
        try:
            options.setdefault("env", self.env)
            return subprocess.run(argv, capture_output=True, text=True, timeout=timeout, **options)
        except FileNotFoundError:
            raise AgentError(f"{argv[0]} is not installed") from None
        except subprocess.TimeoutExpired:
            raise AgentError(f"{argv[0]} did not finish within {timeout} s") from None

    def launch(self, argv):
        """Start an application on the session's Wayland display."""
        if not shutil.which(argv[0], path=self.env.get("PATH")):
            raise AgentError(f"{argv[0]} is not installed")
        with open(self.dir / "apps.log", "ab") as log:
            log.write(f"--- {' '.join(argv)}\n".encode())
            log.flush()
            return subprocess.Popen(argv, env=self.env, stdin=subprocess.DEVNULL, stdout=log,
                                    stderr=log, start_new_session=True).pid


def tail_lines(path, count):
    try:
        return Path(path).read_text(errors="replace").splitlines()[-count:]
    except OSError:
        return []


# -- the keeper ----------------------------------------------------------------

def compile_schemas(directory):
    """Tuna's own schemas, over the installed ones, for a source build."""
    schemas = directory / "schemas"
    schemas.mkdir()
    for source in (ROOT / "share/glib-2.0/schemas").glob("*.gschema.xml"):
        shutil.copy(source, schemas)
    subprocess.run(["glib-compile-schemas", str(schemas)], check=True)
    return schemas


def accessibility_bus(env, log):
    for launcher in ("/usr/libexec/at-spi-bus-launcher", "/usr/lib/at-spi-bus-launcher",
                     "/usr/lib/at-spi2-core/at-spi-bus-launcher"):
        if os.path.exists(launcher):
            subprocess.Popen([launcher, "--launch-immediately"], env=env, stdout=log, stderr=log)
            break
    else:
        raise AgentError("at-spi2-core is not installed; the UI tree needs it")

    def address():
        reply = subprocess.run(
            ["gdbus", "call", "--session", "-d", "org.a11y.Bus", "-o", "/org/a11y/bus",
             "-m", "org.a11y.Bus.GetAddress"], env=env, capture_output=True, text=True)
        found = re.search(r"'([^']+)'", reply.stdout)
        return found and found.group(1)

    found = wait_for(address, 10, 0.1)
    if not found:
        raise AgentError("the accessibility bus did not start")
    return found


def serve(name, size, scale, bin_dir, welcome, shell="gtk", shell_bin=None):
    """Run the session until stopped (inside tuna-proof-session)."""
    os.umask(0o022)
    directory = Session.directory(name)
    binaries = Path(bin_dir)
    # Short: Unix socket paths cap at 108 bytes.
    runtime = Path(tempfile.mkdtemp(prefix="tuna-agent.", dir="/tmp"))
    home = directory / "home"
    env = dict(os.environ)
    dirs = {"XDG_CONFIG_HOME": home / ".config", "XDG_DATA_HOME": home / ".local/share",
            "XDG_STATE_HOME": home / ".local/state", "XDG_CACHE_HOME": home / ".cache",
            "XDG_PICTURES_DIR": home / "Pictures", "XDG_VIDEOS_DIR": home / "Videos"}
    for path in (home, *dirs.values()):
        path.mkdir(parents=True, exist_ok=True)
    env.update({key: str(path) for key, path in dirs.items()})
    env.update({
        "HOME": str(home), "XDG_RUNTIME_DIR": str(runtime), "PIPEWIRE_RUNTIME_DIR": str(runtime),
        "PATH": f"{binaries}:{env.get('PATH', '/usr/bin')}",
        # Tuna's portal routing, launchers and extensions, as packages install them.
        "XDG_DATA_DIRS": f"{ROOT / 'share'}:{env.get('XDG_DATA_DIRS') or '/usr/local/share:/usr/share'}",
        "GSETTINGS_BACKEND": "keyfile",
        "GSETTINGS_SCHEMA_DIR": str(compile_schemas(directory)),
        "TUNA_COMPOSITOR_STATE": str(directory / "state.json"),
        "XDG_SESSION_TYPE": "wayland", "XDG_CURRENT_DESKTOP": "Tuna:GNOME",
        "GDK_BACKEND": "wayland", "GTK_A11Y": "atspi", "NO_AT_BRIDGE": "0",
        "LIBGL_ALWAYS_SOFTWARE": "1",
    })
    stopping = []
    signal.signal(signal.SIGTERM, lambda *_: stopping.append(True))
    signal.signal(signal.SIGINT, lambda *_: stopping.append(True))
    log = open(directory / "session.log", "ab")
    try:
        env["AT_SPI_BUS_ADDRESS"] = accessibility_bus(env, log)
        # GTK 4 and Qt publish their trees only while assistive technology is on.
        subprocess.run(["gdbus", "call", "--session", "-d", "org.a11y.Bus", "-o", "/org/a11y/bus",
                        "-m", "org.freedesktop.DBus.Properties.Set", "org.a11y.Status",
                        "IsEnabled", "<true>"], env=env, stdout=log, stderr=log)
        read, write = os.pipe()
        xvfb = subprocess.Popen(
            [str(LIB / "tuna-xvfb"), "-displayfd", str(write), "-screen", "0",
             f"{size[0]}x{size[1]}x24", "-nolisten", "tcp"],
            env=env, pass_fds=[write], stdout=log, stderr=log)
        os.close(write)
        display = os.read(read, 16).decode().strip()
        os.close(read)
        if not display:
            raise AgentError("Xvfb did not start")
        env["DISPLAY"] = f":{display}"
        if shutil.which("pipewire") and shutil.which("wireplumber"):
            for daemon in ("pipewire", "wireplumber"):
                subprocess.Popen([daemon], env=env, stdout=subprocess.DEVNULL,
                                 stderr=subprocess.DEVNULL)
        if not welcome:
            subprocess.run(["gsettings", "set", "org.gnome.shell",
                            "welcome-dialog-last-shown-version", "999"],
                           env=env, stdout=log, stderr=log)
        socket = f"tuna-agent-{name}"
        # Services the bus starts (portals, search providers) need the session's
        # display; systemd does this in a login session.
        activation = dict(env, WAYLAND_DISPLAY=socket)
        subprocess.run(["dbus-update-activation-environment",
                        *(f"{key}={activation[key]}" for key in ACTIVATION if key in activation)],
                       env=env, stdout=log, stderr=log)
        compositor = subprocess.Popen(
            [str(binaries / "tuna-compositor"), "--backend", "winit", "--socket", socket,
             "--width", str(size[0]), "--height", str(size[1]), "--scale", str(scale),
             "--shell-bin", str(shell_bin or binaries / "tuna-shell-gtk")], env=env, stdout=log, stderr=log)

        def window():
            if compositor.poll() is not None:
                raise AgentError(f"the compositor exited with status {compositor.returncode}")
            found = subprocess.run(["xdotool", "search", "--pid", str(compositor.pid),
                                    "--name", "Smithay"], env=env, capture_output=True, text=True)
            return found.stdout.split()[:1]

        host = wait_for(window, 30, 0.1)
        if not host:
            raise AgentError("the compositor opened no window")
        for argv in (["xdotool", "windowmove", host[0], "0", "0"],
                     ["xdotool", "windowsize", host[0], str(size[0]), str(size[1])],
                     ["xdotool", "windowfocus", "--sync", host[0]]):
            subprocess.run(argv, env=env, stdout=log, stderr=log, timeout=10)

        def panel():
            if compositor.poll() is not None:
                raise AgentError(f"the compositor exited with status {compositor.returncode}")
            state = read_json(directory / "state.json") or {}
            return any(l["namespace"] == "tuna-panel" for l in state.get("layers", []))

        if not wait_for(panel, 45, 0.1):
            raise AgentError("the shell's top bar never appeared")
        apps = dict(env, WAYLAND_DISPLAY=socket)
        record = {
            "name": name, "ready": True, "pid": os.getpid(), "start": process_start(os.getpid()),
            # tuna-proof-session, which ends last, after everything it owns.
            "owner": {"pid": os.getppid(), "start": process_start(os.getppid())},
            "compositor": {"pid": compositor.pid, "start": process_start(compositor.pid)},
            "xvfb": xvfb.pid, "size": list(size), "scale": scale, "window": host[0], "shell": shell,
            "started": time.time(),
            "host_display": env["DISPLAY"], "bin_dir": str(binaries), "env": apps,
        }
        partial = directory / "session.json.tmp"
        partial.write_text(json.dumps(record, indent=1))
        partial.rename(directory / "session.json")
        print(f"tuna-agent: session {name} ready on {socket}", flush=True)
        while not stopping and compositor.poll() is None:
            time.sleep(0.2)
        if compositor.poll() is None:
            compositor.terminate()
            try:
                compositor.wait(8)
            except subprocess.TimeoutExpired:
                compositor.kill()
        elif not stopping:
            print(f"tuna-agent: the compositor exited with status {compositor.returncode}",
                  file=sys.stderr)
            return 1
        return 0
    except AgentError as error:
        print(f"tuna-agent: {error}", file=sys.stderr)
        return 1
    finally:
        log.close()
        shutil.rmtree(runtime, ignore_errors=True)
