"""V-DATETIME-PERSIST on the marlin-vm lifecycle boot (#359, P-ST-07).

A time zone set through timedate1 in the session V-RESTART ends is still the
system's zone after that real reboot, and the next session's panel clock shows
wall time in it. The guest observes through the read-only `observe` mode of
tuna-datetime-proof.py; the clock is judged here by that script's own parser.
"""
import json
import os
import time

from core_apps_autotz import clock_parser
from vm_retention import fixture

GATE = "V-DATETIME-PERSIST"
# The next login to a panel clock on the accessibility bus.
PANEL_TIMEOUT = 60
# One observation dumps the whole panel tree; the guest bounds it at 75 s.
OBSERVE_TIMEOUT = 90
POLL = 1


def in_zone(observed, zone):
    """timedate1 and /etc/localtime agree on `zone`. An absent localtime
    means UTC (localtime(5))."""
    link = observed.get("localtime_link")
    return bool(zone) and observed.get("timezone") == zone and link is not None and (
        link.partition("/zoneinfo/")[2] == zone or (link == "" and zone == "UTC"))


def panel_follows(observed, zone, stale_zone):
    """The panel clock shows `zone`'s wall time, not `stale_zone`'s, within
    the G-DATETIME-CLOCK tolerance."""
    clock = clock_parser()
    epoch, labels = observed.get("epoch"), observed.get("labels")
    if epoch is None or not labels:
        return False
    nodes = [{"role": "label", "showing": True, "name": label} for label in labels]
    label, delta = clock.best_clock_delta(nodes, epoch, zone)
    return clock.followed({"delta": delta, "stale_delta": clock.clock_delta_seconds(epoch, label, stale_zone)},
                          clock.CLOCK_TOLERANCE_SECONDS)


def zone_problems(observed, zone):
    if in_zone(observed, zone):
        return []
    return [f"timedate1 reports {observed.get('timezone')}, not {zone}, or /etc/localtime is "
            f"{observed.get('localtime_link')}"]


def problems(report):
    """What the recorded run fails of V-DATETIME-PERSIST; [] when it holds."""
    original, target = report["original"], report["target"]
    stored, restarted, restored = report["stored"], report["restarted"], report["restored"]
    found = []
    if original is None or stored is None:
        found.append("the time zone was never set before the restart")
    else:
        if not original.get("timezone") or original["timezone"] == target:
            found.append(f"the zone before the gate, {original.get('timezone')}, does not differ from {target}")
        found += [f"before the restart: {problem}" for problem in zone_problems(stored, target)]
    if restarted is None:
        found.append("the session after the restart was never observed")
    else:
        boots = [(value or {}).get("boot_id") for value in (stored, restarted)]
        if not all(boots) or boots[0] == boots[1]:
            found.append(f"the boot ID did not change: {boots}")
        found += [f"after the restart: {problem}" for problem in zone_problems(restarted, target)]
        if restarted.get("local_rtc") != "no":
            found.append(f"LocalRTC is {restarted.get('local_rtc')}")
        if not panel_follows(restarted, target, (original or {}).get("timezone")):
            found.append(f"the new session's panel clock does not show {target} wall time: labels "
                         f"{restarted.get('labels')} at epoch {restarted.get('epoch')} "
                         f"({restarted.get('panel_error')})")
    if original is None or restored is None or not in_zone(restored, original.get("timezone")):
        found.append("the original zone was not restored")
    return found


class DatetimePersist:
    """V-DATETIME-PERSIST around V-RESTART, with PrivacyPersist's contract:
    `before` in the session that is restarted, `after` in the next one,
    `finish` whatever happened; none of them raises."""

    def __init__(self, evidence, record):
        self.evidence, self.record, self.recorded = evidence, record, False
        self.report = {"original": None, "target": None, "stored": None, "restarted": None, "restored": None,
                       "errors": []}

    def _observe(self, agent):
        return fixture(agent, "datetime-persist-observe", timeout=OBSERVE_TIMEOUT)

    def _attempt(self, step, agent):
        try:
            step(agent)
            return True
        except (OSError, RuntimeError, ValueError, KeyError) as caught:
            self.report["errors"].append(f"{type(caught).__name__}: {caught}")
            return False

    def _store(self, agent):
        self.report["original"] = self._observe(agent)
        self.report["target"] = next(zone for zone in clock_parser().ROUND_TRIP_ZONES
                                     if zone != self.report["original"]["timezone"])
        fixture(agent, "datetime-persist-set", self.report["target"])
        self.report["stored"] = self._observe(agent)

    def _check(self, agent):
        """The new session once its panel clock follows, or at the deadline."""
        deadline = time.monotonic() + PANEL_TIMEOUT
        while True:
            self.report["restarted"] = self._observe(agent)
            if (panel_follows(self.report["restarted"], self.report["target"], self.report["original"]["timezone"])
                    or time.monotonic() >= deadline):
                return
            time.sleep(POLL)

    def _restore(self, agent):
        fixture(agent, "datetime-persist-set", self.report["original"]["timezone"])
        self.report["restored"] = self._observe(agent)

    def before(self, agent):
        if not self._attempt(self._store, agent) and self.report["original"] is not None:
            self._attempt(self._restore, agent)

    def after(self, agent):
        if self.report["stored"] is not None:
            self._attempt(self._check, agent)
        # Also when `before` lost its connection before it could restore.
        if self.report["original"] is not None and self.report["restored"] is None:
            self._attempt(self._restore, agent)
        self.finish()

    def finish(self):
        if self.recorded:
            return
        self.recorded = True
        with open(os.path.join(self.evidence, "datetime-persist.json"), "w") as stream:
            json.dump(self.report, stream, indent=2)
        found = self.report["errors"] + problems(self.report)
        if found:
            self.record(GATE, False, "; ".join(found)[:900])
        else:
            original, restarted = self.report["original"], self.report["restarted"]
            self.record(GATE, True,
                        f"{self.report['target']}, set through timedate1 in place of {original['timezone']}, is still "
                        f"timedate1's and /etc/localtime's zone after V-RESTART's reboot ({self.report['stored']['boot_id']} "
                        f"-> {restarted['boot_id']}), LocalRTC=no, and the next session's panel clock shows its wall "
                        f"time ({restarted['labels']}); the original zone is restored (lifecycle/datetime-persist.json)")
