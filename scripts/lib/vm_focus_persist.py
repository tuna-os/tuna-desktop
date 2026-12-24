"""V-FOCUS-PERSIST on the marlin-vm lifecycle boot (#347, P-WM-09).

GNOME's focus-policy keys, set in the session V-RESTART ends, keep their
values over that real reboot, and the next session's compositor starts with
them. The guest side is tuna-vm-wm-gates: wm-focus-observe reads, and
wm-focus-policy sets one allowlisted key.
"""
import json
import os
import time

from vm_wm_gates import FOCUS_FIELDS

GATE = "V-FOCUS-PERSIST"
# None of them GNOME 51's default.
VALUES = {"focus-mode": "sloppy", "auto-raise": "true", "auto-raise-delay": "700", "raise-on-click": "false",
          "mouse-button-modifier": "<Alt>", "resize-with-right-button": "true"}
# What the compositor's snapshot reports for them.
POLICY = {FOCUS_FIELDS[key][0]: FOCUS_FIELDS[key][1](value) for key, value in VALUES.items()}
# A key, or the login, to the compositor's snapshot of the policy.
POLICY_TIMEOUT = 30
# One observation runs six gsettings commands.
ACTION_TIMEOUT = 40
POLL = 0.5
FAILURES = (OSError, RuntimeError, ValueError, KeyError, TypeError)


class ProbeError(RuntimeError):
    """The guest probe ran and reported its own failure."""


def probe(agent, action, *arguments):
    result = agent.run(action, *arguments, timeout=ACTION_TIMEOUT)
    if "gates_error" in result:
        raise ProbeError(f"{action}: {result['gates_error']}")
    return result


def applied(observed):
    return POLICY.items() <= (observed.get("focus_policy") or {}).items()


def differing(settings, wanted):
    return {key: settings.get(key) for key, value in wanted.items() if settings.get(key) != value}


def problems(report):
    """What the recorded run fails of V-FOCUS-PERSIST; [] when it holds."""
    original, stored, restarted = report["original"], report["stored"], report["restarted"]
    found = []
    if original is None or stored is None:
        found.append("the focus policy was never set before the restart")
    else:
        same = [key for key, value in VALUES.items() if original["settings"].get(key) == value]
        if same:
            found.append(f"already set before the gate set them: {same}")
        if differing(stored["settings"], VALUES) or not applied(stored):
            found.append(f"the new values never reached the compositor before the restart: {stored}")
    if restarted is None:
        found.append("the session after the restart was never observed")
    else:
        boots = [(value or {}).get("boot_id") for value in (stored, restarted)]
        if not all(boots) or boots[0] == boots[1]:
            found.append(f"the boot ID did not change: {boots}")
        lost = differing(restarted["settings"], VALUES)
        if lost:
            found.append(f"lost over the restart: {lost}")
        if not applied(restarted):
            found.append(f"the new compositor does not report the stored values: {restarted['focus_policy']}")
    if report["restored"] is not True:
        found.append("the original values were not restored")
    return found


class FocusPersist:
    """V-FOCUS-PERSIST around V-RESTART, with PrivacyPersist's contract:
    `before` in the session that is restarted, `after` in the next one,
    `finish` whatever happened; none of them raises. `recover` restores the
    user's values on a new connection after a step lost its own, so only
    `finish` records the verdict."""

    def __init__(self, evidence, record):
        self.evidence, self.record, self.recorded = evidence, record, False
        self.ready = False  # `before` set every value and saw it applied
        self.report = {"original": None, "stored": None, "restarted": None, "restored": False, "errors": []}

    def _attempt(self, step, agent):
        try:
            step(agent)
            return True
        except FAILURES as caught:
            self.report["errors"].append(f"{type(caught).__name__}: {caught}")
            return False

    def _observe(self, agent, step):
        """Record the session under `step` once its compositor reports the
        values, or at the deadline. A session that just started may not have
        published its state yet."""
        deadline = time.monotonic() + POLICY_TIMEOUT
        while True:
            try:
                self.report[step] = probe(agent, "wm-focus-observe")
                if applied(self.report[step]):
                    return True
            except ProbeError:
                if time.monotonic() >= deadline:
                    raise
            if time.monotonic() >= deadline:
                return False
            time.sleep(POLL)

    def _store(self, agent):
        self.report["original"] = probe(agent, "wm-focus-observe")
        for key, value in VALUES.items():
            probe(agent, "wm-focus-policy", "set", key, value)
        self.ready = self._observe(agent, "stored")

    def _check(self, agent):
        self._observe(agent, "restarted")

    def _restore(self, agent):
        """Every value the user had, each tried whatever the others did."""
        original = self.report["original"]["settings"]
        for key, value in original.items():
            if not self._attempt(lambda agent, key=key, value=value: probe(
                    agent, "wm-focus-policy", "set", key, value), agent) and getattr(agent, "poisoned", False):
                return
        self.report["restored"] = probe(agent, "wm-focus-observe")["settings"] == original

    def recover(self, agent):
        """Restore what `before` or `after` changed and could not put back."""
        if self.report["original"] is not None and self.report["restored"] is not True \
                and not getattr(agent, "poisoned", False):
            self._attempt(self._restore, agent)

    def before(self, agent):
        self._attempt(self._store, agent)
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
        with open(os.path.join(self.evidence, "focus-persist.json"), "w") as stream:
            json.dump(self.report, stream, indent=2)
        found = self.report["errors"] + problems(self.report)
        if found:
            self.record(GATE, False, "; ".join(found)[:900])
        else:
            self.record(GATE, True,
                        f"{', '.join(f'{key} {value}' for key, value in VALUES.items())}, none of them the user's own "
                        f"value, are still stored after V-RESTART's reboot ({self.report['stored']['boot_id']} -> "
                        f"{self.report['restarted']['boot_id']}) and the next session's compositor reports them; the "
                        "original values are restored (lifecycle/focus-persist.json)")
