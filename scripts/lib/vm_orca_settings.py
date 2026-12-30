"""V-ORCA-SETTINGS on the marlin-vm lifecycle boot (#352, P-A11Y-06).

The image's own GNOME Settings Screen Reader switch (Accessibility, Seeing)
starts and stops the image's own Orca. V-ORCA-ACTIVATION writes the key itself.

Every change is a real key event to a Settings control found by its accessible
name, as tuna-stock-screen-reader-proof.py does in a nested session.
`screen-reader-enabled` is only read here; the cleanup alone resets it.
"""
import json
import os
import time

from vm_desktop_gates import GateError
from vm_notify_settings import Panel

GATE = "V-ORCA-SETTINGS"
# The accessible roles of GNOME 51's panel controls.
SEEING, SWITCH = ("Seeing", "button"), ("Screen Reader", "switch")
TAB_LIMIT = 60
TIMEOUT = 30
POLL = 0.25
SETTLE = 0.6


def control(nodes, name, role):
    """The one control of this name and role as (node, focused), or None. A
    switch row and the switch inside it are one control."""
    found, depth = [], None
    for node in nodes:
        if depth is not None and node["depth"] > depth:
            found[-1][1] |= bool(node.get("focused"))
            continue
        depth = None
        if node["role"] == role and node["name"] == name:
            found.append([node, bool(node.get("focused"))])
            depth = node["depth"]
    if len(found) > 1:
        raise GateError(f"{len(found)} controls are called {name!r}")
    return found[0] if found else None


class Seeing(Panel):
    """Stock Settings on the Accessibility panel's Seeing page."""

    def wait(self, wanted, what):
        """The control `wanted` of the focused Settings window, once shown."""
        deadline = time.monotonic() + TIMEOUT
        while True:
            tree = self.tree()
            found = control(tree["nodes"], *wanted) if self.settings_window(tree) else None
            if found:
                return found
            if time.monotonic() > deadline:
                raise GateError(f"Settings never showed {what}")
            time.sleep(POLL)

    def press(self, wanted):
        """Reach the control with Tabs only, then press Return."""
        for _ in range(TAB_LIMIT):
            if self.wait(wanted, f"the {wanted[0]!r} control")[1]:
                self.qmp.keys("ret")
                return
            self.qmp.keys("tab")
            time.sleep(SETTLE)
        raise GateError(f"Tab never focused {wanted[0]!r}")

    def open_seeing(self):
        self.fixture("settings")
        self.press(SEEING)
        self.wait(SWITCH, "the Seeing page's Screen Reader switch")

    def shows(self, on):
        """The page's own switch agrees."""
        deadline = time.monotonic() + TIMEOUT
        while self.wait(SWITCH, "the Screen Reader switch")[0]["checked"] is not on:
            if time.monotonic() > deadline:
                raise GateError(f"the Screen Reader switch does not show {'on' if on else 'off'}")
            time.sleep(POLL)


def identity(reader):
    return {key: reader[key] for key in ("pid", "start_ticks", "owner")}


def run(qmp, agent, evidence, record, await_orca, await_reaped):
    """Drive and record V-ORCA-SETTINGS. A failure is recorded, never raised:
    the later lifecycle gates still run."""
    report = {"steps": [], "reader": None, "error": None, "failed_tree": None, "cleanup_errors": []}
    settings = Seeing(qmp, agent, report, "gates-orca-settings", os.urandom(8).hex())
    failures = (OSError, RuntimeError, ValueError, KeyError, GateError)
    step = "off"

    def no_orca():
        """An immediate reading, with no wait that could hide a reader."""
        actual, running = agent.run("orca-read"), settings.fixture("observe")["orcas"]
        if actual["enabled"] is not False or actual["pid"] or actual["owner"] is not None or running:
            raise GateError(f"the screen reader is not off: enabled={actual['enabled']}, pid={actual['pid']}, "
                            f"owner={actual['owner']}, Orca processes {running}")

    def done(following):
        nonlocal step
        report["steps"].append(step)
        step = following

    try:
        await_orca(False)
        no_orca()
        done("opened")
        settings.open_seeing()
        settings.shows(False)
        time.sleep(SETTLE)
        no_orca()
        done("on")
        settings.press(SWITCH)
        first = identity(await_orca(True))
        report["reader"] = first
        settings.shows(True)
        done("reopened")
        settings.fixture("close")
        settings.open_seeing()
        settings.shows(True)
        if identity(await_orca(True)) != first:
            raise GateError("closing and reopening Settings replaced Orca")
        done("off-again")
        settings.press(SWITCH)
        await_orca(False)
        await_reaped((first["pid"], first["start_ticks"]))
        no_orca()
        settings.shows(False)
        done(None)
    except failures as caught:
        report["error"] = f"{step}: {type(caught).__name__}: {caught}"
        report["failed_tree"] = settings.settings_nodes
    finally:

        def reset():
            agent.run("orca-reset")
            await_orca(False)
            if report["reader"]:
                await_reaped((report["reader"]["pid"], report["reader"]["start_ticks"]))

        for what, act in (("close Settings", lambda: settings.fixture("close")), ("turn Orca off", reset)):
            try:
                act()
            except failures as caught:
                report["cleanup_errors"].append(f"{what}: {type(caught).__name__}: {caught}")
        with open(os.path.join(evidence, "orca-settings.json"), "w") as stream:
            json.dump(report, stream, indent=1)
    found = ([report["error"]] if report["error"] else []) + [f"cleanup: {error}" for error in report["cleanup_errors"]]
    if found:
        record(GATE, False, "; ".join(found)[:900])
    else:
        record(GATE, True,
               "real keys on GNOME Settings' Screen Reader switch (Accessibility, Seeing): opening the page starts no "
               "Orca; on stores screen-reader-enabled and starts the compositor's verified Orca; reopened Settings "
               "shows it on with the same reader; off stores false and that process is gone "
               "(lifecycle/orca-settings.json)")
