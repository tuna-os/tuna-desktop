"""Host side of the GNOME Settings panel probe (`--settings-probe`, #1206).

Records what GNOME Settings shows for each service-backed panel of P-ST-10 on
the installed image: the AT-SPI tree, the session's GSettings, the bus names
and their owners, and a still. The V-SETTINGS gates are to be written against
these records. The probe itself states no assertion, changes no setting and
sends the guest no input.
"""
import json
import os
import time

# The guest's PANELS (packaging/marlin/vm-lane/tuna-vm-settings-probe) says how
# each one is opened.
PANELS = ("network", "bluetooth", "online-accounts", "sharing", "users", "region", "updates")
# No panel is opened after this; one panel's own waits are bounded below.
SECONDS = 420


class ProbeError(RuntimeError):
    pass


def ask(agent, action, *arguments, timeout):
    result = agent.run(action, *arguments, timeout=timeout)
    if "probe_error" in result:
        raise ProbeError(result["probe_error"])
    return result


def record_panel(qmp, connect, out, panel):
    agent = connect()
    try:
        ask(agent, "settings-open", panel, timeout=40)
        reading = ask(agent, "settings-read", panel, timeout=150)
        with open(os.path.join(out, f"{panel}.json"), "w") as stream:
            json.dump(reading, stream, indent=1)
        qmp.frame(os.path.join(out, f"{panel}.png"))
        return {"recorded": True, "nodes": len(reading["nodes"]), "settled": reading["settled"]}
    finally:
        agent.close()


def close_panel(connect):
    # A new connection: a read that timed out leaves its own unusable.
    agent = connect()
    try:
        ask(agent, "settings-close", timeout=40)
    finally:
        agent.close()


def run(qmp, connect, out, seconds=SECONDS):
    """Record every panel into `out`; {panel: whether it was, or why not}."""
    os.makedirs(out, exist_ok=True)
    deadline, summary = time.monotonic() + seconds, {}
    for panel in PANELS:
        if time.monotonic() >= deadline:
            summary[panel] = {"recorded": False, "error": "not reached in time"}
            continue
        errors = (OSError, RuntimeError, ValueError, KeyError)
        try:
            summary[panel] = record_panel(qmp, connect, out, panel)
        except errors as error:
            summary[panel] = {"recorded": False, "error": f"{type(error).__name__}: {error}"}
        try:
            close_panel(connect)
        except errors as error:
            summary[panel]["close_error"] = f"{type(error).__name__}: {error}"
    with open(os.path.join(out, "summary.json"), "w") as stream:
        json.dump(summary, stream, indent=2)
    return summary
