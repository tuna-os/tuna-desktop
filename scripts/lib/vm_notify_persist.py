"""V-NOTIFY-PERSIST on the marlin-vm lifecycle boot (#348, P-NT-03).

The per-app notification policy, set in the session V-RESTART ends, is still
stored after that real reboot, and the next session's shell applies it.

The guest probe's gates-notify-persist makes V-NOTIFY-APP's four fixture apps,
with its record of the user's values outside /run, and gives them lock-screen
and sound keys too. After the next login no key is written: the stored keys are
read back and V-NOTIFY-APP's banners, date menu and accessible tree are
recorded again from real Notify calls. Then the date menu's notifications are
closed, Super+L locks, and each app files anew:
V-NOTIFY-LOCK's judgement of the locked shell's accessible tree applies, with
`plain` the default app, `quiet` allowed details and `forced` kept off the lock
screen. `enable-sound-alerts` is only read back.
"""
import json
import os
import time

import vm_notify_app
import vm_notify_lock

GATE = "V-NOTIFY-PERSIST"
ACTION = "gates-notify-persist"
# What `observe` must report: each app's stored keys, some off the default for
# every app but the control.
DEFAULTS = {"enable": "true", "show-banners": "true", "force-expanded": "false", "enable-sound-alerts": "true",
            "show-in-lock-screen": "true", "details-in-lock-screen": "false"}
CHANGED = {"plain": {},
           "quiet": {"show-banners": "false", "details-in-lock-screen": "true", "enable-sound-alerts": "false"},
           "off": {"enable": "false"}, "forced": {"force-expanded": "true", "show-in-lock-screen": "false"}}
WANTED = {role: {**DEFAULTS, **CHANGED[role]} for role in vm_notify_app.ROLES}
FAILURES = (OSError, RuntimeError, ValueError, KeyError, TypeError)
# The fixture app behind each of V-NOTIFY-LOCK's roles.
LOCK_APPS = {"private": "plain", "detailed": "quiet", "hidden": "forced", "off": "off"}
# (V-NOTIFY-LOCK role, its text, urgency), sent to the locked session.
LOCKED_SENDS = (("private", "first", "normal"), ("private", "critical", "critical"),
                ("detailed", "detailed", "normal"), ("hidden", "hidden", "normal"), ("off", "off", "critical"))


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
        tree = report["trees"].get("locked")
        if tree is None:
            found.append("the locked session's accessible tree was never read")
        else:
            names = {role: report["names"].get(app) for role, app in LOCK_APPS.items()}
            found += vm_notify_lock.tree_problems("locked", tree, names, report["lock_texts"])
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
        self.locked = False  # Super+L was pressed and no unlock has been seen
        self.report = {"names": {}, "texts": vm_notify_app.texts(self.key[:8]),
                       "lock_texts": vm_notify_lock.texts(self.key[:8]), "trees": {}, "watched": {},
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
        self._check_locked(banners)

    def _until(self, agent, predicate, timeout, message):
        deadline = time.monotonic() + timeout
        while True:
            state = agent.run("inventory")["state"]
            if predicate(state):
                return
            if time.monotonic() >= deadline:
                raise RuntimeError(f"{message}: {state}")
            time.sleep(vm_notify_lock.POLL)

    def _relight(self, agent):
        """A blanked shell draws nothing; only Shift keeps the curtain down."""
        state = agent.run("inventory")["state"]
        if state["locked"] is not True:
            raise RuntimeError("the session was not locked when the gate went on")
        if not vm_notify_lock.lit(state):
            self.qmp.keys("shift")
            self._until(agent, vm_notify_lock.lit, vm_notify_lock.WAKE_TIMEOUT, "Shift did not light the output")

    def _check_locked(self, banners):
        """The locked shell's accessible tree, for notifications filed to it."""
        agent, sent, trees = banners.agent, self.report["lock_texts"], self.report["trees"]
        names = {role: self.report["names"][app] for role, app in LOCK_APPS.items()}
        banners.fixture("clear")
        self.locked = True
        self.qmp.keys("meta_l", "l")
        self._until(agent, lambda state: state["locked"] is True, vm_notify_lock.LOCK_TIMEOUT,
                    "Super+L did not lock the session")
        for role, text, urgency in LOCKED_SENDS:
            banners.fixture("send", LOCK_APPS[role], *sent[text], urgency)
        deadline = time.monotonic() + vm_notify_lock.SHOW_TIMEOUT
        while True:
            self._relight(agent)
            nodes = banners.guest("gates-a11y", vm_notify_lock.FRAME, timeout=vm_notify_lock.TREE_TIMEOUT)["nodes"]
            if vm_notify_lock.redacted_shown(nodes, names, sent) or time.monotonic() >= deadline:
                break
            time.sleep(vm_notify_lock.POLL)
        for _ in range(vm_notify_lock.TREE_TRIES):
            self._relight(agent)
            trees["locked"] = banners.guest("gates-a11y-whole", timeout=vm_notify_lock.TREE_TIMEOUT)
            if not trees["locked"]["lost"]:
                break

    def _unlock(self, agent):
        vm_notify_app.recover(self.qmp, agent, lambda: agent.run("unlock-session"), GATE)
        self.locked = False

    def _remove(self, agent):
        self.report["stop"] = self._banners(agent).fixture("stop")
        self.started = not self.report["stop"]["restored"]

    def recover(self, agent):
        """Remove the fixtures, if any are left, then unlock: closed while
        still locked, their notifications show no banner afterwards."""
        if self.started and not getattr(agent, "poisoned", False):
            self._attempt(self._remove, agent)
        if self.locked and not getattr(agent, "poisoned", False):
            self._attempt(self._unlock, agent)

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
                        "per-app enable=false, show-banners=false, force-expanded=true, show-in-lock-screen=false, "
                        "details-in-lock-screen=true and enable-sound-alerts=false (stored value only) are still "
                        f"stored after V-RESTART's reboot ({self.report['stored']['boot_id']} -> "
                        f"{self.report['restarted']['boot_id']}) and, with nothing rewritten, real Notify calls in the "
                        "next session show the default app's banner collapsed and force-expanded's expanded; "
                        "show-banners=false shows no banner but is listed in the date menu; enable=false shows none "
                        "even when critical and leaves nothing in the shell's accessible tree; locked, the default app "
                        "shows only its name and count, the details app its title and body, and the "
                        "show-in-lock-screen=false app's name and text are nowhere in the tree; the fixtures are "
                        "removed and the session unlocked (lifecycle/notify-persist.json)")
