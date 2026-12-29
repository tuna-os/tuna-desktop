"""Bad conditions on demand: many notifications, windows, accounts or apps; a slow CPU or network."""
import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

from .errors import AgentError
from .session import process_start, wait_for

KINDS = ("notifications", "windows", "accounts", "apps", "cpu", "network")
PROXY_VARIABLES = ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy")
MODES = {"slow": {"latency": 400, "rate": 32}, "drop": {"drop": True}, "offline": {"drop": True}}
NOTIFICATIONS = ["gdbus", "call", "--session", "-d", "org.freedesktop.Notifications",
                 "-o", "/org/freedesktop/Notifications", "-m", "org.freedesktop.Notifications.Notify"]
ACCOUNT = """[Account account_1700000000_{n}_0]
Provider=imap_smtp
Identity=person{n}@example.invalid
PresentationIdentity=person{n}@example.invalid
MailEnabled=true
ImapHost=127.0.0.1
ImapUserName=person{n}
SmtpHost=127.0.0.1
SmtpUserName=person{n}
"""
DESKTOP_ENTRY = """[Desktop Entry]
Type=Application
Name=Fixture App {n:04}
Exec=true
Icon=application-x-executable
Categories=Utility;
"""


def count_of(value):
    try:
        number = int(value)
    except (TypeError, ValueError):
        raise AgentError("this fixture needs a count, e.g. fixture notifications 30") from None
    if not 1 <= number <= 5000:
        raise AgentError("the count must be between 1 and 5000")
    return number


def notifications(session, value):
    for n in range(1, count_of(value) + 1):
        result = session.run([*NOTIFICATIONS, "fixture", "0", "", f"Fixture notification {n}",
                              "A notification seeded by tuna-agent fixture", "[]", "{}", "0"])
        if result.returncode:
            raise AgentError(f"notification {n} failed: {result.stderr.strip()}")
    return f"posted {count_of(value)} notifications"


def windows(session, value):
    session.launch([sys.executable, str(Path(__file__).with_name("windows.py")), str(count_of(value))])
    return f"opening {count_of(value)} windows"


def accounts(session, value):
    path = Path(session.env["XDG_CONFIG_HOME"]) / "goa-1.0" / "accounts.conf"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join(ACCOUNT.format(n=n) for n in range(1, count_of(value) + 1)))
    return (f"wrote {count_of(value)} accounts to {path}; they show once the online accounts "
            "service starts, so seed before opening the page")


def apps(session, value):
    folder = Path(session.env["XDG_DATA_HOME"]) / "applications"
    folder.mkdir(parents=True, exist_ok=True)
    for n in range(1, count_of(value) + 1):
        (folder / f"tuna-agent-fixture-{n:04}.desktop").write_text(DESKTOP_ENTRY.format(n=n))
    return f"installed {count_of(value)} launchers in {folder}"


def descendants(root):
    children = {}
    for entry in Path("/proc").iterdir():
        if entry.name.isdigit():
            try:
                parent = int((entry / "stat").read_text().rsplit(")", 1)[1].split()[1])
            except (OSError, IndexError, ValueError):
                continue
            children.setdefault(parent, []).append(int(entry.name))
    found, queue = [], [root]
    while queue:
        pid = queue.pop()
        found.append(pid)
        queue += children.get(pid, [])
    return found


def user_bus_env():
    runtime = os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"
    return {**os.environ, "DBUS_SESSION_BUS_ADDRESS":
            os.environ.get("DBUS_SESSION_BUS_ADDRESS") or f"unix:path={runtime}/bus"}


def cpu(session, value):
    """Moves the session's processes into a transient scope capped to `value` percent of a core."""
    if value in ("off", "none"):
        subprocess.run(["systemctl", "--user", "stop", scope_name(session)], capture_output=True)
        return "cpu cap removed"
    percent = count_of(value)
    pids = descendants(session.record["owner"]["pid"])
    listed = ", ".join(f"uint32 {pid}" for pid in pids)
    properties = f"[('PIDs', <[{listed}]>), ('CPUQuotaPerSecUSec', <uint64 {percent * 10000}>)]"
    result = subprocess.run(
        ["gdbus", "call", "--session", "-d", "org.freedesktop.systemd1", "-o", "/org/freedesktop/systemd1",
         "-m", "org.freedesktop.systemd1.Manager.StartTransientUnit", scope_name(session), "fail",
         properties, "[]"], env=user_bus_env(), capture_output=True, text=True)
    if result.returncode:
        raise AgentError("systemd could not cap the session (needs a systemd user manager): "
                         + result.stderr.strip()[-300:])
    return f"the session's {len(pids)} processes, and what they start, are capped to {percent}% of a core"


def scope_name(session):
    return f"tuna-agent-cpu-{session.record['name']}.scope"


def network(session, value, latency=None, rate=None):
    stop_proxy(session)
    if value in ("off", "reset", "none"):
        write_overlay(session, {})
        return "network back to normal for apps started from now on"
    if value not in MODES:
        raise AgentError(f"network mode {value!r}: use slow, drop, offline or reset")
    options = dict(MODES[value])
    if latency is not None:
        options["latency"] = latency
    if rate is not None:
        options["rate"] = rate
    port_file = session.dir / "proxy.port"
    port_file.unlink(missing_ok=True)
    argv = [sys.executable, str(Path(__file__).with_name("proxy.py")), str(port_file)]
    for key, option in options.items():
        argv += [f"--{key}"] if option is True else [f"--{key}", str(option)]
    process = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL, start_new_session=True)
    write_state(session, {"proxy_pid": process.pid, "proxy_start": process_start(process.pid)})
    if not wait_for(port_file.exists, 5):
        raise AgentError("the throttling proxy did not start")
    address = f"http://127.0.0.1:{port_file.read_text()}"
    write_overlay(session, {**{name: address for name in PROXY_VARIABLES},
                            "NO_PROXY": "localhost,127.0.0.1"})
    return (f"network {value}: apps started from now on use the proxy {address} "
            "(those that honour HTTP_PROXY); running apps are unchanged")


def write_overlay(session, values):
    (session.dir / "fixture-env.json").write_text(json.dumps(values))
    if values:
        subprocess.run(["dbus-update-activation-environment", *(f"{k}={v}" for k, v in values.items())],
                       env=session.env, capture_output=True)


def write_state(session, values):
    (session.dir / "fixtures.json").write_text(json.dumps(values))


def stop_proxy(session):
    try:
        state = json.loads((session.dir / "fixtures.json").read_text())
    except (OSError, ValueError):
        return
    if state.get("proxy_start") and process_start(state["proxy_pid"]) == state["proxy_start"]:
        os.kill(state["proxy_pid"], signal.SIGTERM)
        time.sleep(0.1)
    (session.dir / "fixtures.json").unlink(missing_ok=True)


def seed(session, kind, value=None, **options):
    if kind not in KINDS:
        raise AgentError(f"unknown fixture {kind!r}: use one of {', '.join(KINDS)}")
    return {"notifications": notifications, "windows": windows, "accounts": accounts,
            "apps": apps, "cpu": cpu, "network": network}[kind](session, value, **options)
