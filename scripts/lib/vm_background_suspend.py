"""V-BACKGROUND-SUSPEND on the marlin-vm lifecycle boot (#360, P-ST-08).

An XML slideshow of two stills, its one boundary a short time ahead, is on
the desktop when the guest suspends for real; the guest is kept asleep past
that boundary, so after the wake and unlock the desktop must show the night
picture. The lane owns the suspend (its `suspend_and_check`) and the unlock;
this module records the one verdict and puts the user's keys back.
"""
import json
import os
import time

from vm_desktop_gates import (COLOR_TOLERANCE, MAGENTA, PICTURE_POINTS, GateError, Gates, background_problems,
                              clear_point, empty_workspace, slideshow_colors)

GATE = "V-BACKGROUND-SUSPEND"
# The guest's suspend.xml (tuna-vm-desktop-gates has the same): day ends
# LEAD_SECONDS after it is written, and night holds far past every deadline.
LEAD_SECONDS, HOLD_SECONDS = 120, 1800
# The least the boundary may be ahead when the suspend is asked for, so that
# the guest is asleep, not still going down, when day ends.
ENTRY_SECONDS = 45
PAST_SECONDS = 10  # asleep this long after the boundary
DEADLINE_SECONDS = 20  # after the unlock, by the guest's clock
KEYS = ("picture-uri", "picture-uri-dark", "picture-options", "primary-color", "color-shading-type")


def problems(report):
    """What the recorded run fails of V-BACKGROUND-SUSPEND; [] when it holds."""
    found = [f"suspend check {check}" for check in report["checks"]]
    boundary, requested, woke, seen = (report[key] for key in ("boundary", "requested", "woke", "seen"))
    if report["suspended"] is not True:
        found.append("the guest was not seen in QEMU SUSPENDED until its wake")
    if None in (boundary, requested, woke) or not requested < boundary < woke:
        found.append(f"the guest clock did not cross the slide boundary asleep: suspend asked at {requested}, "
                     f"boundary {boundary}, awake at {woke}")
    if seen is None:
        found.append("the desktop was never captured after the wake")
    elif wrong := background_problems(seen, slideshow_colors(1), COLOR_TOLERANCE):
        if not background_problems(seen, slideshow_colors(0), COLOR_TOLERANCE):
            found.append("after the wake the desktop still shows the day picture")
        elif not background_problems(seen, dict.fromkeys(PICTURE_POINTS, MAGENTA), COLOR_TOLERANCE):
            found.append("after the wake the desktop shows primary-color, not the night picture")
        else:
            found.append("after the wake the desktop is not the night picture: " + "; ".join(wrong))
    elif report["seconds"] > DEADLINE_SECONDS:
        found.append(f"the night picture came {report['seconds']:.0f} s after the unlock, past the "
                     f"{DEADLINE_SECONDS} s deadline")
    if report["restored"] is not True:
        found.append("the original values were not restored")
    return found


def run(qmp, agent, out, record, read_ppm, suspend, unlock):
    """Record V-BACKGROUND-SUSPEND; never raises. `suspend(request, asleep,
    record_to)` is the lane's real S3 cycle and `unlock()` its password
    unlock, which does nothing to an unlocked session."""
    gates = Gates(qmp, agent, out, record, read_ppm, name="background-suspend")
    report = {"originals": None, "boundary": None, "requested": None, "suspended": False, "woke": None,
              "seen": None, "seconds": None, "checks": [], "restored": False, "errors": []}
    state = {"home": None, "files": False, "wake_at": None}

    def clock():
        return gates.guest("gates-wallpaper", "clock", gates.key)["now"]

    def request():
        report["requested"] = clock()
        ahead = report["boundary"] - report["requested"]
        if ahead < ENTRY_SECONDS:
            raise GateError(f"{ahead:.0f} s before the slide boundary is too near to suspend")
        state["wake_at"] = time.monotonic() + ahead + PAST_SECONDS
        return agent.run("suspend")

    def asleep():
        while (left := state["wake_at"] - time.monotonic()) > 0:
            time.sleep(min(5, left))
        report["suspended"] = qmp.cmd("query-status")["status"] == "suspended"

    def check(name, ok, detail):
        if not ok:
            report["checks"].append(f"{name}: {detail}")

    def show():
        report["originals"] = gates.guest("gates-appearance", "get")
        scene = gates.state()["scene"]
        state["home"] = scene["active_workspace"]
        shown = gates.to_workspace(empty_workspace(scene))["scene"]
        for x, y in PICTURE_POINTS.values():
            clear_point(shown, [x], [y])
        time.sleep(1)  # the switch's slide and the popup's fade
        state["files"] = True
        gates.guest("gates-wallpaper", "start", gates.key)
        slides = gates.guest("gates-wallpaper", "suspend-slideshow", gates.key)
        report["boundary"] = slides["boundary"]
        gates.set_appearance(picture_options="zoom", primary_color="#ff00ff", color_shading_type="solid",
                             picture_uri=slides["uri"], picture_uri_dark=slides["uri"])
        gates.painted(report, "day", PICTURE_POINTS, slideshow_colors(0),
                      "the slideshow did not start with its day picture")

    def look():
        report["woke"] = clock()
        stop = time.monotonic() + 3 * DEADLINE_SECONDS  # should the guest's clock stand still
        while True:
            report["seen"] = gates.pixels("background-suspend-woke", PICTURE_POINTS)
            report["seconds"] = clock() - report["woke"]
            if (not background_problems(report["seen"], slideshow_colors(1), COLOR_TOLERANCE)
                    or report["seconds"] >= DEADLINE_SECONDS or time.monotonic() >= stop):
                return
            time.sleep(0.5)

    def wake():
        """The guest answering again, whatever stopped the cycle."""
        if qmp.cmd("query-status")["status"] == "suspended":
            qmp.cmd("system_wakeup")
            agent.reopen_after_wake(timeout=20, attempt=2)
        elif getattr(agent, "poisoned", False):
            agent.reopen_after_wake(timeout=20, attempt=2)

    def restore():
        original = report["originals"]
        for key in KEYS:
            gates.guest("gates-appearance", "set", key, original[key])
        now = gates.guest("gates-appearance", "get")
        report["restored"] = all(now[key] == original[key] for key in KEYS)

    def attempt(step):
        try:
            step()
        except Exception as error:  # noqa: BLE001 - recorded, and the cleanup still runs
            report["errors"].append(f"{step.__name__}: {type(error).__name__}: {error}")
            return False
        return True

    def cycle():
        show()
        suspend(request=request, asleep=asleep, record_to=check)
        unlock()
        look()

    try:
        attempt(cycle)
    finally:
        attempt(wake)
        attempt(unlock)
        if report["originals"] is not None:
            attempt(restore)
        if state["home"] is not None:
            def home():
                gates.to_workspace(state["home"])
            attempt(home)
        if state["files"]:
            def stop_files():
                gates.guest("gates-wallpaper", "stop", gates.key)
            attempt(stop_files)
        with open(os.path.join(out, "background-suspend.json"), "w") as stream:
            json.dump(report, stream, indent=2)
        found = report["errors"] + problems(report)
        if found:
            record(GATE, False, "; ".join(found)[:900])
        else:
            record(GATE, True,
                   "an XML slideshow, zoom on both picture keys, showing its day picture when the guest reached QEMU "
                   f"SUSPENDED and kept asleep past its one slide boundary, shows its night picture "
                   f"{report['seconds']:.1f} s after wake and unlock by the guest's clock; the original values are "
                   "restored (lifecycle/background-suspend.json)")
