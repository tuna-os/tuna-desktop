"""V-NOTIFY-PERSIST on the marlin-vm lifecycle boot (#348, P-NT-03).

The per-app notification policy, set in the session V-RESTART ends, is still
stored after that real reboot, and the next session's shell applies it.

The guest probe's gates-notify-persist makes V-NOTIFY-APP's four fixture apps,
with its record of the user's values outside /run. After the next login
nothing is written: the stored keys are read back and V-NOTIFY-APP's banners,
date menu and accessible tree are recorded again from real Notify calls.
"""
import json
import os

import vm_notify_app

GATE = "V-NOTIFY-PERSIST"
ACTION = "gates-notify-persist"
# What `observe` must report: each app's stored keys, one off the default for
# every app but the control.
DEFAULTS = {"enable": "true", "show-banners": "true", "force-expanded": "false"}
CHANGED = {"plain": {}, "quiet": {"show-banners": "false"}, "off": {"enable": "false"},
           "forced": {"force-expanded": "true"}}
WANTED = {role: {**DEFAULTS, **CHANGED[role]} for role in vm_notify_app.ROLES}
FAILURES = (OSError, RuntimeError, ValueError, KeyError, TypeError)


def problems(report):
    """What the recorded run fails of V-NOTIFY-PERSIST; [] when it holds."""
    stored, restarted = report["stored"], report["restarted"]
    found = []
    if stored is None:
        found.append("the per-app keys were never set before the restart")
    elif stored["settings"] != WANTED:
        found.append(f"the keys were not stored before the restart: {stored['settings']}")
    if restarted is None:
        found.append("the session after the restart was never observed")
    else:
        boots = [(value or {}).get("boot_id") for value in (stored, restarted)]
        if not all(boots) or boots[0] == boots[1]:
            found.append(f"the boot ID did not change: {boots}")
        if restarted["settings"] != WANTED:
            found.append(f"the keys differ after the restart: {restarted['settings']}")
        found += vm_notify_app.policy_problems(report)
    if report["stop"] is None or not report["stop"]["restored"]:
        found.append(f"the fixtures were not restored: {(report['stop'] or {}).get('errors')}")
    return found


class NotifyPersist:
    """V-NOTIFY-PERSIST around V-RESTART, with PrivacyPersist's contract:
    `before` in the session that is restarted, `after` in the next one,
    `finish` whatever happened; none of them raises. `recover` removes the
    fixtures on a new connection after a step lost its own, or when no next
    session comes, so only `finish` records the verdict."""

    def __init__(self, evidence, record, qmp):
        self.evidence, self.record, self.qmp, self.recorded = evidence, record, qmp, False
        self.key = os.urandom(8).hex()
        self.started = False  # the fixtures may exist in the guest
        self.ready = False  # `before` saw every key stored
        self.report = {"names": {}, "texts": vm_notify_app.texts(self.key[:8]), "trees": {}, "watched": {},
                       "stored": None, "restarted": None, "stop": None, "errors": []}

    def _attempt(self, step, agent):
        try:
            step(agent)
        except FAILURES as caught:
            self.report["errors"].append(f"{type(caught).__name__}: {caught}")

    def _banners(self, agent):
        return vm_notify_app.Banners(self.qmp, agent, self.report, ACTION, self.key)

    def _store(self, agent):
        banners = self._banners(agent)
        self.started = True
        self.report["names"] = banners.fixture("start")["names"]
        self.report["stored"] = banners.fixture("observe")
        self.ready = self.report["stored"]["settings"] == WANTED

    def _check(self, agent):
        banners = self._banners(agent)
        self.report["restarted"] = banners.fixture("observe")
        try:
            banners.prove_policy()
        finally:
            if banners.opened:
                self.qmp.keys("esc")

    def _remove(self, agent):
        self.report["stop"] = self._banners(agent).fixture("stop")
        self.started = not self.report["stop"]["restored"]

    def recover(self, agent):
        """Remove the fixtures, if any are left."""
        if self.started and not getattr(agent, "poisoned", False):
            self._attempt(self._remove, agent)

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
        with open(os.path.join(self.evidence, "notify-persist.json"), "w") as stream:
            json.dump(self.report, stream, indent=1)
        found = self.report["errors"] + problems(self.report)
        if found:
            self.record(GATE, False, "; ".join(found)[:900])
        else:
            self.record(GATE, True,
                        "per-app enable=false, show-banners=false and force-expanded=true are still stored after "
                        f"V-RESTART's reboot ({self.report['stored']['boot_id']} -> "
                        f"{self.report['restarted']['boot_id']}) and, with nothing rewritten, real Notify calls in the "
                        "next session show the default app's banner collapsed and force-expanded's expanded; "
                        "show-banners=false shows no banner but is listed in the date menu; enable=false shows none "
                        "even when critical and leaves nothing in the shell's accessible tree; the fixtures are "
                        "removed (lifecycle/notify-persist.json)")
