"""Host side of the GNOME Settings panel probe (`--settings-probe`, #1206).

Records what GNOME Settings shows for each service-backed panel of P-ST-10 on
the installed image: the AT-SPI tree, the session's GSettings, the bus names
and their owners, and a still. The V-SETTINGS gates are to be written against
these records. The probe itself states no assertion and changes no setting.
Its only input is one pointer click on Region's Formats row, to record the
chooser that opens; nothing in it is chosen before Settings is closed.

Each panel's record is also condensed into a digest: saved as PANEL.txt,
printed, and in GitHub Actions published as one notice, which is readable
without the artifact.
"""
import json
import os
import time
import unicodedata

from vm_desktop_gates import widget_point

# The guest's PANELS (packaging/marlin/vm-lane/tuna-vm-settings-probe) says how
# each one is opened.
PANELS = ("network", "bluetooth", "online-accounts", "sharing", "users", "region", "updates", "printers")
# Region's follow-on record, and the row whose click opens it.
FORMATS_RECORD = "region-formats"
FORMATS_ROW = ("button", "Formats")
# No panel is opened after this; one panel's own waits are bounded below.
SECONDS = 480
ERRORS = (OSError, RuntimeError, ValueError, KeyError)

# One notice's whole workflow command stays under this.
NOTICE_BYTES = 3500
TEXT_CHARS = 200
ERROR_CHARS = 600
STATES = ("showing", "sensitive", "focusable", "checked", "pressed", "selected", "expandable")
INTERACTIVE = frozenset((
    "button", "push button", "toggle button", "switch", "check box", "radio button", "combo box", "entry", "text",
    "password text", "spin button", "slider", "link", "list item", "tree item", "menu item", "check menu item",
    "radio menu item", "page tab"))
SERVICES = {
    "NetworkManager": "org.freedesktop.NetworkManager", "BlueZ": "org.bluez",
    "OnlineAccounts": "org.gnome.OnlineAccounts", "AccountsService": "org.freedesktop.Accounts",
    "locale1": "org.freedesktop.locale1", "PackageKit": "org.freedesktop.PackageKit", "CUPS": "org.cups.cupsd",
    "cups-pk-helper": "org.opensuse.CupsPkHelper.Mechanism", "gsd-sharing": "org.gnome.SettingsDaemon.Sharing",
    "gsd-rfkill": "org.gnome.SettingsDaemon.Rfkill"}
# Rows of the Settings sidebar; no panel's own page lists this many of them.
SIDEBAR = frozenset((
    "Network", "Bluetooth", "Displays", "Sound", "Power", "Multitasking", "Appearance", "Notifications", "Search",
    "Online Accounts", "Sharing", "Keyboard", "Printers", "Accessibility", "System"))
SIDEBAR_ROWS = 6


class ProbeError(RuntimeError):
    pass


def ask(agent, action, *arguments, timeout):
    result = agent.run(action, *arguments, timeout=timeout)
    if "probe_error" in result:
        raise ProbeError(result["probe_error"])
    return result


def clean(text, limit=TEXT_CHARS):
    """Guest text without control, format and surrogate characters (line
    breaks are kept, for the caller to quote or escape), bounded."""
    text = "".join(c for c in str(text) if c in "\r\n" or unicodedata.category(c) not in ("Cc", "Cf", "Cs", "Zl", "Zp"))
    return text if len(text) <= limit else text[:limit] + "…"


def quoted(text):
    return json.dumps(clean(text), ensure_ascii=False)


def word(text):
    return " ".join(clean(text).split())


def useful(node):
    return "showing" in node["states"] and bool(
        node["name"] or node["id"] or node["actions"] or node["role"] in INTERACTIVE)


def node_line(node):
    parts = [str(node["depth"]), word(node["role"]), quoted(node["name"])]
    if node["id"]:
        parts.append(f"id={quoted(node['id'])}")
    if node["actions"]:
        parts.append("actions=" + ",".join(word(action) for action in node["actions"]))
    return " ".join([*parts, f"[{' '.join(state for state in STATES if state in node['states'])}]"])


def sidebar_span(nodes):
    """The [start, end) of the sidebar's subtree: the innermost one that shows
    SIDEBAR_ROWS of its rows. (0, 0) when that is the window itself or none."""
    for start in range(len(nodes) - 1, -1, -1):  # an inner node comes after its ancestors
        end = start + 1
        while end < len(nodes) and nodes[end]["depth"] > nodes[start]["depth"]:
            end += 1
        rows = {node["name"] for node in nodes[start:end] if "showing" in node["states"]} & SIDEBAR
        if len(rows) >= SIDEBAR_ROWS:
            window = nodes[start]["role"] in ("application", "frame", "window", "dialog")
            return (0, 0) if window else (start, end)
    return 0, 0


def node_lines(nodes):
    lines = []
    for line in (node_line(node) for node in nodes if useful(node)):
        if lines[-1:] != [line]:
            lines.append(line)
    return lines


def service_state(name, buses):
    if any(name in bus["owners"] for bus in buses):
        return "owned"
    return "activatable" if any(name in bus["activatable"] for bus in buses) else "absent"


def digest(reading):
    """The lines a gate's author needs of one panel's reading (PANEL.json):
    how it was read, who serves it, and each showing node with something to
    address it by, the panel's own before the sidebar's."""
    nodes, buses = reading["nodes"], [reading["names"][bus] for bus in ("session", "system")]
    start, end = sidebar_span(nodes)
    lines, sidebar = node_lines(nodes[:start] + nodes[end:]), node_lines(nodes[start:end])
    return [f"settled={json.dumps(reading['settled'])} truncated={json.dumps(reading['truncated'])} "
            f"nodes={len(nodes)} listed={len(lines) + len(sidebar)}",
            "services: " + " ".join(f"{label}={service_state(name, buses)}" for label, name in SERVICES.items()),
            *lines, *(["Settings sidebar:", *sidebar] if sidebar else [])]


def unarmed(text):
    """The runner also reads its older ##[command] form, anywhere in a line."""
    return text.replace("##[", "## [")


def escape(text):
    return unarmed(text).replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")


def notice(panel, lines, rest):
    """One GitHub notice command under NOTICE_BYTES; `rest` names the file
    that holds the lines it had to leave out."""
    title = escape(f"settings-probe {panel}").replace(":", "%3A").replace(",", "%2C")
    # A line costs at least the three bytes of its %0A.
    for kept in range(min(len(lines), NOTICE_BYTES // 3), -1, -1):
        cut = [f"... {len(lines) - kept} more lines in {rest}"] if kept < len(lines) else []
        command = f"::notice title={title}::" + escape("\n".join(lines[:kept] + cut))
        if len(command.encode()) < NOTICE_BYTES:
            return command
    raise ValueError("the notice's title alone is over the limit")


def log_line(text):
    """`text` as one line of the step's log."""
    return unarmed(" ".join(text.split()))


def publish(panel, lines):
    for line in "\n".join(lines).splitlines():
        print(log_line(f"settings-probe {panel}: {line}"), flush=True)
    if os.environ.get("GITHUB_ACTIONS") == "true":
        print(notice(panel, lines, f"{panel}.txt"), flush=True)


def report_unrecorded(panel, error, what="not recorded"):
    publish(panel, [f"{what}: {clean(error, ERROR_CHARS)}"])


def report(out, panel, row):
    """Save and publish a panel's digest, or publish why there is none. A
    failure is noted in `row` and goes no further: PANEL.json is the record."""
    if not row["recorded"]:
        report_unrecorded(panel, row["error"])
        return
    try:
        with open(os.path.join(out, f"{panel}.json")) as stream:
            lines = digest(json.load(stream))
        with open(os.path.join(out, f"{panel}.txt"), "w", encoding="utf-8") as stream:
            stream.write("\n".join(lines) + "\n")
    except Exception as error:  # whatever the guest's tree held
        row["digest_error"] = f"{type(error).__name__}: {error}"
        report_unrecorded(panel, row["digest_error"], "recorded, but its digest failed")
        return
    publish(panel, lines)


def save(qmp, out, name, reading):
    with open(os.path.join(out, f"{name}.json"), "w") as stream:
        json.dump(reading, stream, indent=1)
    qmp.frame(os.path.join(out, f"{name}.png"))
    return {"recorded": True, "nodes": len(reading["nodes"]), "settled": reading["settled"]}


def record_panel(qmp, connect, out, panel):
    agent = connect()
    try:
        ask(agent, "settings-open", panel, timeout=40)
        return save(qmp, out, panel, ask(agent, "settings-read", panel, timeout=150))
    finally:
        agent.close()


def shown(nodes):
    return {(node["role"], node["name"], node["id"]) for node in nodes if "showing" in node["states"]}


def record_formats(qmp, connect, out):
    """With the Region page still open: click its Formats row once and record
    what that opens."""
    with open(os.path.join(out, "region.json")) as stream:
        before = json.load(stream)["nodes"]
    rows = [node for node in before if (node["role"], node["name"]) == FORMATS_ROW and node.get("extents")]
    if len(rows) != 1:
        raise ProbeError(f"{len(rows)} showing Formats rows on the Region page, not one")
    agent = connect()
    try:
        window = ask(agent, "settings-window", timeout=40)["rect"]
        qmp.click(*widget_point(window, rows[0]["extents"]))
        reading = ask(agent, "settings-read", "region", timeout=150)
        row = save(qmp, out, FORMATS_RECORD, reading)
        if shown(reading["nodes"]) <= shown(before):
            raise ProbeError("the click on the Formats row changed nothing")
        return row
    finally:
        agent.close()


def attempt(deadline, record, *arguments):
    """A record's summary row: what `record` returns, or why there is none."""
    if time.monotonic() >= deadline:
        return {"recorded": False, "error": "not reached in time"}
    try:
        return record(*arguments)
    except ERRORS as error:
        return {"recorded": False, "error": f"{type(error).__name__}: {error}"}


def close_panel(connect):
    # A new connection: a read that timed out leaves its own unusable.
    agent = connect()
    try:
        ask(agent, "settings-close", timeout=40)
    finally:
        agent.close()


def run(qmp, connect, out, seconds=SECONDS):
    """Record every panel into `out`; {record: whether it was made, or why not}."""
    os.makedirs(out, exist_ok=True)
    deadline, summary = time.monotonic() + seconds, {}
    for panel in PANELS:
        opened = time.monotonic() < deadline
        summary[panel] = attempt(deadline, record_panel, qmp, connect, out, panel)
        report(out, panel, summary[panel])
        if panel == "region":
            summary[FORMATS_RECORD] = (attempt(deadline, record_formats, qmp, connect, out)
                                       if summary[panel]["recorded"] or time.monotonic() >= deadline else
                                       {"recorded": False, "error": "Region was not recorded"})
            report(out, FORMATS_RECORD, summary[FORMATS_RECORD])
        if not opened:
            continue
        try:
            close_panel(connect)
        except ERRORS as error:
            summary[panel]["close_error"] = f"{type(error).__name__}: {error}"
    with open(os.path.join(out, "summary.json"), "w") as stream:
        json.dump(summary, stream, indent=2)
    return summary
