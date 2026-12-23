"""V-RETENTION and V-PRIVACY-PERSIST on the marlin-vm lifecycle boot (#356, P-ST-04).

V-RETENTION: GNOME Settings Daemon's housekeeping plugin purges trash older
than `old-files-age` days while `remove-old-trash-files` is set, and serves the
EmptyTrash call behind Settings' button. In gsd 51.1
(plugins/housekeeping/gsd-disk-space.c) the purge runs only from an hourly
timer, and the privacy keys are read only when the plugin starts. So the gate
restarts the plugin after each change, and a preload in the test layer
(packaging/marlin/vm-lane/tuna-vm-retention-tick.c) shortens that purge timer
to 4 s and logs each purge call; the plugin's other hourly timer, the donation
reminder's, is left alone. The gsd binary and its purge code are the image's
own. With one trashed file older than the age and one newer:

- remove-old-trash-files off: both survive two purge calls (the control);
- on: the old file and its .trashinfo go, the recent one survives a further
  purge call;
- the plugin restarted without the preload: EmptyTrash deletes the recent one.

`remove-old-temp-files` has no gate: gsd_ldsm_purge_temp_files returns at once
under systemd, whose tmpfiles.d owns that cleanup.

V-PRIVACY-PERSIST: privacy keys set in one session keep their values over the
real restart of V-RESTART, and Tuna's Lockdown backend publishes them again
in the next session.
"""
import json
import os
import time

GATE = "V-RETENTION"
PERSIST_GATE = "V-PRIVACY-PERSIST"
# Older than the age yet younger than the 30 day default, so a plugin that
# ignored old-files-age would keep the old file.
AGE, OLD_DAYS, RECENT_DAYS = 7, 20, 1
# Purge calls the control must survive.
CONTROL_TICKS = 2
# Plugin start to that many 4 s ticks, and a tick to the deleted file.
TICK_TIMEOUT = 40
EMPTY_TIMEOUT = 20
# Two fixture files, a daemon-reload and a plugin restart.
ACTION_TIMEOUT = 90
POLL = 0.5
STEPS = ("control", "purge", "stock", "emptied")
WHOLE = {"file": True, "info": True}
GONE = {"file": False, "info": False}

PERSIST_VALUES = {"disable-camera": "true", "disable-microphone": "true",
                  "old-files-age": "uint32 7", "remove-old-trash-files": "true"}
LOCKDOWN_ON = {"disable-camera": True, "disable-microphone": True}
LOCKDOWN_OFF = {"disable-camera": False, "disable-microphone": False}
BACKEND = "tuna-shell-gtk"
# The login to the shell's Lockdown publication, and a key to its next poll.
BACKEND_TIMEOUT = 30


def fixture(agent, action, *arguments, **options):
    """Run a guest action that reports its own failure."""
    result = agent.run(action, *arguments, **options)
    if "fixture_error" in result:
        raise RuntimeError(f"{action}: {result['fixture_error']}")
    return result


def problems(report):
    """What the recorded run fails of V-RETENTION; [] when it holds."""
    if report["start"] is None:
        return ["the retention fixtures were never planted"]
    found = []
    steps = {step: [value for value in report["samples"] if value["step"] == step] for step in STEPS}
    for step, values in steps.items():
        if not values:
            found.append(f"{step} was never observed")
            continue
        purge = "true" if step == "purge" else "false"
        if any(value["settings"] != {"old-files-age": f"uint32 {AGE}", "remove-old-trash-files": purge}
               for value in values):
            found.append(f"{step} ran under other settings: {values[-1]['settings']}")
        if len({value["pid"] for value in values}) != 1 or not values[-1]["genuine"]:
            found.append(f"{step} did not observe one packaged gsd-housekeeping under its own unit")
        shortened = step in ("control", "purge")
        if any(value["shim"] is not shortened for value in values):
            found.append(f"{step} ran {'without' if shortened else 'with'} the timer shim")
        holders = values[-1]["intercepted"]
        if shortened and (len(holders) != 1 or os.path.basename(holders[0]) != "gsd-housekeeping"):
            found.append(f"{step}: the shim did not intercept exactly gsd-housekeeping's purge timer: {holders}")

    control, purge, stock, emptied = (steps[step] for step in STEPS)
    if control:
        if control[-1]["ticks"] < CONTROL_TICKS:
            found.append(f"the control observed {control[-1]['ticks']} purge calls, not {CONTROL_TICKS}")
        if any(value["items"] != {"old": WHOLE, "recent": WHOLE} for value in control):
            found.append("with remove-old-trash-files off, a trashed file was deleted")
    if purge:
        gone = [value for value in purge if value["items"]["old"] == GONE]
        if purge[-1]["ticks"] < 1:
            found.append("no purge call was observed with remove-old-trash-files on")
        if purge[-1]["items"]["old"] != GONE:
            found.append(f"the {OLD_DAYS} day old file survived the purge: {purge[-1]['items']['old']}")
        elif purge[-1]["ticks"] <= gone[0]["ticks"]:
            found.append("no further purge call was observed after the old file went")
        if any(value["items"]["recent"] != WHOLE for value in purge):
            found.append(f"the purge deleted the {RECENT_DAYS} day old file")
    if stock and any(value["items"]["recent"] != WHOLE for value in stock):
        found.append("the recent file was gone before EmptyTrash")
    if emptied and emptied[-1]["items"]["recent"] != GONE:
        found.append(f"EmptyTrash left the recent file: {emptied[-1]['items']['recent']}")
    if report["stop"] is None or not report["stop"]["restored"]:
        found.append(f"the guest was not restored: {(report['stop'] or {}).get('errors')}")
    return found


def run(agent, evidence, record):
    """Drive and record V-RETENTION. Raises only when its cleanup fails."""
    report = {"start": None, "samples": [], "stop": None, "error": None}
    begun = time.monotonic()

    def until(step, predicate, timeout):
        deadline = time.monotonic() + timeout
        while True:
            value = {"step": step, "elapsed": round(time.monotonic() - begun, 2),
                     **fixture(agent, "retention-observe")}
            report["samples"].append(value)
            if predicate(value) or time.monotonic() >= deadline:
                return value
            time.sleep(POLL)

    def plugin(timer, purge):
        fixture(agent, "retention-plugin", timer, purge, timeout=ACTION_TIMEOUT)

    try:
        report["start"] = fixture(agent, "retention-start", AGE, OLD_DAYS, RECENT_DAYS, timeout=ACTION_TIMEOUT)
        plugin("shortened", "false")
        until("control", lambda value: value["ticks"] >= CONTROL_TICKS, TICK_TIMEOUT)
        plugin("shortened", "true")
        gone = until("purge", lambda value: value["items"]["old"] == GONE, TICK_TIMEOUT)
        if gone["items"]["old"] == GONE:
            until("purge", lambda value: value["ticks"] > gone["ticks"], TICK_TIMEOUT)
        plugin("stock", "false")
        until("stock", lambda value: value["genuine"], EMPTY_TIMEOUT)
        fixture(agent, "retention-empty")
        until("emptied", lambda value: value["items"]["recent"] == GONE, EMPTY_TIMEOUT)
    except (OSError, RuntimeError, ValueError, KeyError) as caught:
        report["error"] = f"{type(caught).__name__}: {caught}"
    finally:
        try:
            report["stop"] = fixture(agent, "retention-stop", timeout=ACTION_TIMEOUT)
        except (OSError, RuntimeError, ValueError) as caught:
            report["stop"] = {"restored": False, "errors": [f"{type(caught).__name__}: {caught}"]}
        with open(os.path.join(evidence, "retention.json"), "w") as stream:
            json.dump(report, stream, indent=2)
    found = ([report["error"]] if report["error"] else []) + problems(report)
    if found:
        record(GATE, False, "; ".join(found)[:900])
    else:
        record(GATE, True,
               f"{report['start']['version']}, its hourly purge timer shortened to 4 s by a test-layer preload: at "
               f"old-files-age {AGE}, a {OLD_DAYS} and a {RECENT_DAYS} day old trashed file survive {CONTROL_TICKS} "
               "purge calls with remove-old-trash-files off; with it on the older one and its .trashinfo are "
               "deleted and the newer one stays; the unmodified plugin's EmptyTrash D-Bus call then deletes that "
               "one (Settings' button itself not clicked; lifecycle/retention.json)")
    if not report["stop"]["restored"]:
        raise RuntimeError(f"{GATE}'s changes to the guest were not undone: {report['stop']['errors']}")


def persist_problems(report):
    """What the recorded run fails of V-PRIVACY-PERSIST; [] when it holds."""
    original, stored, restarted = report["original"], report["stored"], report["restarted"]
    found = []
    if original is None or stored is None:
        found.append("the privacy keys were never set before the restart")
    else:
        same = [key for key, value in PERSIST_VALUES.items() if original["settings"].get(key) == value]
        if same:
            found.append(f"already set before the gate set them: {same}")
        if original["lockdown"] != LOCKDOWN_OFF:
            found.append(f"the Lockdown backend did not start from false: {original['lockdown']}")
        if stored["settings"] != PERSIST_VALUES or stored["lockdown"] != LOCKDOWN_ON:
            found.append(f"the new values did not take before the restart: {stored}")
    if restarted is None:
        found.append("the session after the restart was never observed")
    else:
        if stored is not None and restarted["boot_id"] == stored["boot_id"]:
            found.append("the boot ID did not change")
        lost = {key: restarted["settings"].get(key) for key, value in PERSIST_VALUES.items()
                if restarted["settings"].get(key) != value}
        if lost:
            found.append(f"keys lost over the restart: {lost}")
        if restarted["backend"] != BACKEND or restarted["lockdown"] != LOCKDOWN_ON:
            found.append(f"after the restart the Lockdown backend ({restarted['backend']}) reports "
                         f"{restarted['lockdown']}")
    if report["restored"] is not True:
        found.append("the original values were not restored")
    return found


class PrivacyPersist:
    """V-PRIVACY-PERSIST around V-RESTART: `before` in the session that is
    restarted, `after` in the next one, `finish` whatever happened. None of
    them raises: the gate must not cost the two power gates their verdicts."""

    def __init__(self, evidence, record):
        self.evidence, self.record, self.recorded = evidence, record, False
        self.report = {"original": None, "stored": None, "restarted": None, "restored": False, "errors": []}

    def _observe(self, agent, lockdown):
        """The session once its backend reports `lockdown`, or at the deadline."""
        deadline = time.monotonic() + BACKEND_TIMEOUT
        while True:
            value = fixture(agent, "privacy-persist-observe")
            if value["lockdown"] == lockdown or time.monotonic() >= deadline:
                return value
            time.sleep(POLL)

    def _attempt(self, step, agent):
        try:
            step(agent)
            return True
        except (OSError, RuntimeError, ValueError, KeyError) as caught:
            self.report["errors"].append(f"{type(caught).__name__}: {caught}")
            return False

    def _store(self, agent):
        self.report["original"] = self._observe(agent, LOCKDOWN_OFF)
        fixture(agent, "privacy-persist-set", *(f"{key}={value}" for key, value in PERSIST_VALUES.items()))
        self.report["stored"] = self._observe(agent, LOCKDOWN_ON)

    def _check(self, agent):
        self.report["restarted"] = self._observe(agent, LOCKDOWN_ON)

    def _restore(self, agent):
        original = self.report["original"]["settings"]
        fixture(agent, "privacy-persist-set", *(f"{key}={value}" for key, value in original.items()))
        self.report["restored"] = fixture(agent, "privacy-persist-observe")["settings"] == original

    def before(self, agent):
        if not self._attempt(self._store, agent) and self.report["original"] is not None:
            self._attempt(self._restore, agent)

    def after(self, agent):
        if self.report["stored"] is not None:
            self._attempt(self._check, agent)
            self._attempt(self._restore, agent)
        self.finish()

    def finish(self):
        if self.recorded:
            return
        self.recorded = True
        with open(os.path.join(self.evidence, "privacy-persist.json"), "w") as stream:
            json.dump(self.report, stream, indent=2)
        found = self.report["errors"] + persist_problems(self.report)
        if found:
            self.record(PERSIST_GATE, False, "; ".join(found)[:900])
        else:
            self.record(PERSIST_GATE, True,
                        "disable-camera, disable-microphone, old-files-age and remove-old-trash-files set to "
                        f"non-default values keep them over V-RESTART's reboot ({self.report['stored']['boot_id']} "
                        f"-> {self.report['restarted']['boot_id']}), and Tuna's Lockdown backend reports "
                        "disable-camera and disable-microphone true in the next session "
                        "(lifecycle/privacy-persist.json)")
