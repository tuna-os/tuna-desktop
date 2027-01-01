"""V-ORCA-PERSIST on the marlin-vm lifecycle boot (#352, P-A11Y-06).

The screen reader, switched on with real keys in the session V-RESTART ends,
is still on after that real reboot, and the next session's compositor starts
the image's own Orca by itself. V-ORCA-SETTINGS does not show this.

The next session only reads until Orca is verified: nothing writes the key and
no key is pressed. The cleanup alone resets it.
"""
import json
import os
import time

from vm_desktop_gates import GateError
from vm_orca_settings import SETTLE, SWITCH, Seeing, identity

GATE = "V-ORCA-PERSIST"
FAILURES = (OSError, RuntimeError, ValueError, KeyError, TypeError, GateError)


def problems(report):
    """What the recorded run fails of V-ORCA-PERSIST; [] when it holds."""
    stored, restarted = report["stored"], report["restarted"]
    found = []
    if stored is None:
        found.append("the screen reader was never switched on before the restart")
    if restarted is None:
        found.append("the session after the restart was never observed")
    else:
        boots = [(value or {}).get("boot_id") for value in (stored, restarted)]
        if not all(boots) or boots[0] == boots[1]:
            found.append(f"the boot ID did not change: {boots}")
        if restarted["enabled"] is not True:
            found.append(f"the key is not on after the restart: {restarted['enabled']}")
        if restarted["reader"] is None:
            found.append("the next session started no verified Orca")
    if report["restored"] is not True:
        found.append("the screen reader was not turned off again")
    return found


class OrcaPersist:
    """V-ORCA-PERSIST around V-RESTART, with FocusPersist's contract: `before`
    in the session that is restarted, `after` in the next one, `finish`
    whatever happened; none of them raises. `recover` turns the screen reader
    off and closes Settings after a step could not. It must be the last
    `before` and the first `after`: a running Orca is in no other gate's way.

    `await_orca(agent, enabled, observations)` and `await_reaped(agent,
    identity)` are the lane's own reader checks."""

    def __init__(self, evidence, record, qmp, await_orca, await_reaped):
        self.evidence, self.record, self.qmp = evidence, record, qmp
        self.await_orca, self.await_reaped = await_orca, await_reaped
        self.recorded = False
        self.ready = False  # `before` switched it on and verified Orca
        self.reader = None  # the Orca that may still be running
        self.report = {"stored": None, "restarted": None, "restored": None, "errors": []}

    def _attempt(self, step, agent):
        try:
            step(agent)
            return True
        except FAILURES as caught:
            self.report["errors"].append(f"{type(caught).__name__}: {caught}")
            return False

    def _settings(self, agent):
        return Seeing(self.qmp, agent, self.report, "gates-orca-settings", os.urandom(8).hex())

    def _boot(self, agent):
        return agent.run("greeter")["boot_id"]

    def _switch_on(self, agent):
        self.report["restored"] = False  # from here on there is something to undo
        settings = self._settings(agent)
        # Earlier lifecycle gates leave a reader running (the Log Out check
        # switches it on), seen still running with the key reading false
        # (run 52817352257). Reset the key so the gate starts from off.
        agent.run("orca-reset")
        self.await_orca(agent, False, [])
        actual, running = agent.run("orca-read"), settings.fixture("observe")["orcas"]
        if actual["enabled"] is not False or actual["pid"] or actual["owner"] is not None or running:
            raise GateError(f"the screen reader is not off: enabled={actual['enabled']}, pid={actual['pid']}, "
                            f"owner={actual['owner']}, Orca processes {running}")
        settings.open_seeing()
        settings.shows(False)
        time.sleep(SETTLE)
        settings.press(SWITCH)
        self.reader = identity(self.await_orca(agent, True, []))
        settings.shows(True)
        settings.fixture("close")
        self.report["stored"] = {"boot_id": self._boot(agent), "reader": self.reader}
        self.ready = True

    def _check(self, agent):
        # The reboot ended the first reader.
        self.reader = None
        seen, observed = [], {"boot_id": self._boot(agent), "enabled": None, "reader": None}
        self.report["restarted"] = observed
        try:
            self.reader = observed["reader"] = identity(self.await_orca(agent, True, seen))
        finally:
            if seen:
                observed["enabled"] = seen[-1]["enabled"]

    def _close(self, agent):
        self._settings(agent).fixture("close")

    def _turn_off(self, agent):
        agent.run("orca-reset")
        self.await_orca(agent, False, [])
        if self.reader:
            self.await_reaped(agent, (self.reader["pid"], self.reader["start_ticks"]))
        self.reader, self.report["restored"] = None, True

    def recover(self, agent):
        """Close Settings and turn the screen reader off, each tried whatever
        the other did."""
        if self.report["restored"] is not False:
            return
        for step in (self._close, self._turn_off):
            if getattr(agent, "poisoned", False):
                return
            self._attempt(step, agent)

    def before(self, agent):
        self._attempt(self._switch_on, agent)
        if not self.ready:
            self.recover(agent)

    def after(self, agent):
        if self.ready:
            self._attempt(self._check, agent)
        self.recover(agent)

    def finish(self):
        if self.recorded:
            return
        self.recorded = True
        with open(os.path.join(self.evidence, "orca-persist.json"), "w") as stream:
            json.dump(self.report, stream, indent=2)
        found = self.report["errors"] + problems(self.report)
        if found:
            self.record(GATE, False, "; ".join(found)[:900])
        else:
            self.record(GATE, True,
                        "screen-reader-enabled, switched on with real keys on GNOME Settings' Screen Reader switch, is "
                        f"still on after V-RESTART's reboot ({self.report['stored']['boot_id']} -> "
                        f"{self.report['restarted']['boot_id']}) and the next session's compositor started its verified "
                        "Orca with no write or key; it is off again and that process is gone "
                        "(lifecycle/orca-persist.json)")
