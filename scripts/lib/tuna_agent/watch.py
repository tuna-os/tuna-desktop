"""Reading a session over time: GSettings changes, session bus traffic and log lines."""
import json
import re
import subprocess
import threading
import time
from pathlib import Path

from .errors import AgentError

LOG_FILES = {"session": "session.log", "apps": "apps.log", "keeper": "keeper.log"}
DURATION = re.compile(r"(\d+(?:\.\d+)?)\s*([smh]?)")
UNITS = {"": 1, "s": 1, "m": 60, "h": 3600}


def seconds_from(text):
    found = DURATION.fullmatch(str(text).strip())
    if not found:
        raise AgentError(f"{text!r} is not a duration: use 30, 30s, 5m or 1h")
    return float(found[1]) * UNITS[found[2]]


def settings_lines(session, env, schema=None):
    """Every `schema key value`; one call per schema, since a call for all of them omits some."""
    names = [schema] if schema else sorted(session.run(["gsettings", "list-schemas"], env=env)
                                           .stdout.split())
    lines = []
    for name in names:
        result = session.run(["gsettings", "list-recursively", name], timeout=30, env=env)
        if result.returncode:
            raise AgentError(f"gsettings: {result.stderr.strip()}")
        lines += result.stdout.splitlines()
    return lines


def changed_settings(session, schema=None, everything=False):
    """`schema key value` lines of the session that differ from the schemas' defaults."""
    current = settings_lines(session, session.env, schema)
    if everything:
        return current
    defaults = set(settings_lines(session, {**session.env, "GSETTINGS_BACKEND": "memory"}, schema))
    return [line for line in current if line not in defaults]


def message_blocks(lines):
    block = []
    for line in lines:
        if re.match(r"(signal|method call|method return|error) ", line) and block:
            yield "\n".join(block)
            block = []
        block.append(line.rstrip("\n"))
    if block:
        yield "\n".join(block)


def bus_messages(session, seconds, needle=None):
    """Session bus messages for `seconds`, as they arrive; `needle` is a match rule or a substring."""
    rule = [needle] if needle and "=" in needle else []
    text = None if rule else needle
    process = subprocess.Popen(["dbus-monitor", "--session", *rule], env=session.env,
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    deadline = time.monotonic() + seconds
    killer = None
    try:
        killer = threading.Timer(seconds, process.terminate)
        killer.start()
        for block in message_blocks(process.stdout):
            if time.monotonic() > deadline:
                break
            if block.startswith(("signal", "method", "error")) and (not text or text in block):
                yield block
    except FileNotFoundError:
        raise AgentError("dbus-monitor is not installed") from None
    finally:
        if killer:
            killer.cancel()
        process.terminate()
        process.wait()


def log_offset(session_dir, source, since):
    """Where `since` seconds ago was, as the byte offset the last earlier action recorded."""
    cutoff = time.time() - seconds_from(since)
    offset = 0
    for line in Path(session_dir, "actions.jsonl").read_text().splitlines() \
            if Path(session_dir, "actions.jsonl").exists() else []:
        entry = json.loads(line)
        if entry["time"] > cutoff:
            break
        offset = entry.get("log_offsets", {}).get(source, offset)
    return offset


def log_stream(session_dir, source="session", lines=60, since=None, follow_seconds=0):
    """The last lines of a log, or what came since; then new lines for `follow_seconds`."""
    path = Path(session_dir) / LOG_FILES[source]
    data = path.read_bytes() if path.exists() else b""
    if since is not None:
        data = data[log_offset(session_dir, source, since):]
    shown = data.decode(errors="replace").splitlines()
    yield from shown if since is not None else shown[-lines:]
    position = path.stat().st_size if path.exists() else 0
    end = time.monotonic() + follow_seconds
    while time.monotonic() < end:
        size = path.stat().st_size if path.exists() else 0
        if size > position:
            with open(path, "rb") as log:
                log.seek(position)
                chunk = log.read(size - position)
            position = size
            yield from chunk.decode(errors="replace").splitlines()
        time.sleep(0.2)
