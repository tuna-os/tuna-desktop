"""V-NOTIFY-LOCK on the marlin-vm lifecycle boot (#348, P-NT-03).

Lock-screen notification privacy and wake on arrival in the installed GDM/DRM
session, where the nested G-NOTIFY-LOCK, G-NOTIFY-LOCK-PIXELS and
G-NOTIFY-WAKE have no gnome-settings-daemon and no real output.

Four fixture apps (the guest probe's gates-notify-lock) notify through the
real org.freedesktop.Notifications: `private` keeps GNOME's default policy,
`detailed` has details-in-lock-screen on, `hidden` has show-in-lock-screen
off and `off` has enable off. Super+L locks, gsd-power blanks the output, and
with no input:

- a notification from `private` powers the output on again (the shell's
  WakeUpScreen, answered by gsd-power) and the session stays locked;
- with a critical one from `private` and one from each other app, the lock
  screen lists `private` by name and count and `detailed` with its text.
  `private`'s text, and any name or text of `hidden` and `off`, are nowhere in
  the shell's accessible tree, showing or not, and no banner shows;
- replacing a `private` notification with a very different one leaves the
  source list's pixels alone. Turning `private`'s details on shows them and
  changes those pixels (the control); turning them off takes the text back
  and builds the box anew, with the critical fill it did not have (GNOME
  styles a box only as it builds it), and a second round restores that frame.
"""
import hashlib
import itertools
import json
import os
import re
import time

GATE = "V-NOTIFY-LOCK"
ROLES = ("private", "detailed", "hidden", "off")
LOCK_TIMEOUT = 15
# gsd-power blanks once the shield is active (vm_unlock_wake.py).
BLANK_TIMEOUT = 90
WAKE_TIMEOUT = 15
SHOW_TIMEOUT = 15
RECOVER_TIMEOUT = 20
POLL = 0.25
# Before each grab, and between two that must agree.
SETTLE = 0.6
FRAME_TRIES = 6
TREE_TRIES = 3
FIXTURE_TIMEOUT = 60
TREE_TIMEOUT = 75
# Marker samples: the first notification, and a Shift that relit the output.
ARRIVAL, SHIFT = "arrival", "shift"
# The samples between the first notification and the gate's next act.
WAKE = "wake"
FRAME = "Lock Screen"
# The source box round its labels: the icon to their left, padding elsewhere.
PAD = (64, 10, 24, 10)
CLOCK = re.compile(r"\d{1,2}\W\d{2}(\W.*)?")
FULL_TREES = ("redacted", "replaced", "redacted-again")
FRAMES = ("redacted", "replaced", "detailed", "redacted-again", "redacted-third")


def texts(tag):
    """Every (title, body) the gate sends; synthetic, and unique to this run."""
    return {"first": (f"Pnormal title {tag}", f"Pnormal body {tag}"),
            "critical": (f"Pcritical title {tag}", f"Pcritical body {tag}"),
            "replaced": (f"Preplaced title {tag} " + "W" * 30, f"Preplaced body {tag} " + "M" * 30),
            "detailed": (f"Detailed title {tag}", f"Detailed body {tag}"),
            "hidden": (f"Hidden title {tag}", f"Hidden body {tag}"),
            "off": (f"Off title {tag}", f"Off body {tag}")}


PRIVATE_TEXTS = ("first", "critical", "replaced")


def line(pair):
    """A detailed notification's label (lock_notifications.rs detail_markup)."""
    return f"{pair[0]} {pair[1]}"


def sample(state, step, elapsed):
    return {"step": step, "elapsed": round(elapsed, 2), "locked": state.get("locked"),
            "power_save_mode": state.get("power_save_mode"), "idle_blank_alpha": state.get("idle_blank_alpha")}


def blanked(value):
    return value["locked"] is True and value["power_save_mode"] == 3


def lit(value):
    """On, and not under the compositor's own idle fade."""
    return value["power_save_mode"] == 0 and not value["idle_blank_alpha"]


def woke(value):
    return value["locked"] is True and lit(value)


def arrival_wake(samples):
    """The sample in which the first notification had lit the output, or None.
    Only the WAKE samples straight after it count: later ones follow the
    gate's other notifications or its Shift, and each of those wakes too."""
    at = next((index for index, value in enumerate(samples) if value["step"] == ARRIVAL), len(samples))
    window = itertools.takewhile(lambda value: value["step"] == WAKE, samples[at + 1:])
    return next((value for value in window if woke(value)), None)


def listed(nodes):
    """The lock screen's showing names, in tree order."""
    return [node for node in nodes if node.get("toplevel") == FRAME and node.get("showing", True) and node["name"]]


def private_count(nodes, name):
    """What follows the redacted source's name: its count label."""
    names = [node["name"] for node in listed(nodes)]
    at = [index for index, value in enumerate(names) if value == name]
    if len(at) != 1:
        return None
    return names[at[0] + 1] if at[0] + 1 < len(names) else None


def redacted_shown(nodes, names, sent):
    shown = {node["name"] for node in listed(nodes)}
    return private_count(nodes, names["private"]) == "2" and {names["detailed"], line(sent["detailed"])} <= shown


def detailed_shown(nodes, sent):
    return {line(sent["first"]), line(sent["replaced"])} <= {node["name"] for node in listed(nodes)}


def source_region(nodes, names, sent, size):
    """[left, top, right, bottom] of the source list on screen. The lock
    surface covers the output, so its window extents are the screen's."""
    wanted = {names["private"], names["detailed"], line(sent["detailed"])}
    rects = [node["extents"] for node in listed(nodes) if node["name"] in wanted]
    if len(rects) < len(wanted) or any(rect[2] <= 0 or rect[3] <= 0 for rect in rects):
        raise RuntimeError(f"the lock screen's sources have no usable extents: {rects}")
    return [max(0, min(rect[0] for rect in rects) - PAD[0]), max(0, min(rect[1] for rect in rects) - PAD[1]),
            min(size[0], max(rect[0] + rect[2] for rect in rects) + PAD[2]),
            min(size[1], max(rect[1] + rect[3] for rect in rects) + PAD[3])]


def crop(image, region):
    width, _, pixels = image
    left, top, right, bottom = region
    return [pixels[(y * width + left) * 3:(y * width + right) * 3] for y in range(top, bottom)]


def tree_problems(stage, tree, names, sent):
    """What one whole tree of the redacted lock screen fails."""
    found, nodes = [], tree["nodes"]
    if tree["lost"]:
        found.append(f"{len(tree['lost'])} nodes could not be read, so nothing is proved absent: {tree['lost'][:2]}")
    shown = [node["name"] for node in listed(nodes)]
    if shown.count(names["private"]) != 1:
        found.append(f"the lock screen lists the private app {shown.count(names['private'])} times, not once")
    elif private_count(nodes, names["private"]) != "2":
        found.append(f"the private app has count {private_count(nodes, names['private'])!r}, not '2'")
    for text in (names["detailed"], line(sent["detailed"])):
        if text not in shown:
            found.append(f"the lock screen does not show {text!r} of the app allowed details")
    secrets = [text for key in (*PRIVATE_TEXTS, "hidden", "off") for text in sent[key]]
    for secret in (*secrets, names["hidden"], names["off"]):
        holders = [node for node in nodes
                   if any(secret in (node.get(field) or "") for field in ("name", "description", "text"))]
        if holders:
            where = holders[0]
            found.append(f"{secret!r} is in the accessible tree ({where['role']} in {where['toplevel']!r}, "
                         f"{'showing' if where['showing'] else 'not showing'})")
    if any(node["showing"] and node["toplevel"] == "Notifications" for node in nodes) \
            or "tuna-shell-banners" in [layer.get("namespace") for layer in tree["scene"].get("layers") or []]:
        found.append("a banner shows over the locked session")
    if tree["scene"]["locked"] is not True:
        found.append("the session was not locked")
    return [f"{stage}: {text}" for text in found]


def pixel_problems(frames):
    found = []
    for label in FRAMES:
        frame = frames.get(label)
        if frame is None:
            found.append(f"the {label} frame was never grabbed")
        elif not frame["lit"]:
            found.append(f"the {label} frame was not grabbed from a lit, locked output")
        elif not frame["settled"]:
            found.append(f"the {label} source list never settled")
        elif frame["colours"] < 2:
            found.append(f"the {label} source list is one colour")
    if found:
        return found
    if len({tuple(frame["region"]) for frame in frames.values()}) != 1:
        found.append("the frames were compared over different regions")
    digest = {label: frames[label]["digest"] for label in FRAMES}
    if digest["replaced"] != digest["redacted"]:
        found.append("the redacted source's pixels changed with its text")
    if digest["detailed"] == digest["replaced"]:
        found.append("allowing the private app's details changed no pixel, so the comparison proves nothing")
    if digest["redacted-again"] == digest["replaced"]:
        found.append("the redacted box built again after the details did not take the critical fill")
    if digest["redacted-third"] != digest["redacted-again"]:
        found.append("taking the details back did not restore the redacted pixels")
    return found


def problems(report):
    """What the recorded run fails of V-NOTIFY-LOCK; [] when it holds."""
    found, samples = [], report["samples"]
    marks = [index for index, value in enumerate(samples) if value["step"] == ARRIVAL]
    cut = marks[0] if marks else len(samples)
    states = [value for value in samples if "locked" in value]
    before = [value for value in samples[:cut] if "locked" in value]
    landed = next((index for index, value in enumerate(states) if value["locked"] is True), None)
    if landed is None:
        found.append("Super+L never locked the session")
    elif not any(blanked(value) for value in before):
        found.append("gsd-power never blanked the locked session (PowerSaveMode seen: "
                     + ", ".join(sorted({str(value["power_save_mode"]) for value in before})) + ")")
    elif not blanked(before[-1]):
        found.append(f"the session was no longer blanked when the notification was sent: {before[-1]}")
    if landed is not None and any(value["locked"] is not True for value in states[landed:]):
        found.append("the session was not locked in every sample before the gate unlocked it")
    if not marks:
        found.append("no notification was sent to the blanked session")
    else:
        if arrival_wake(samples) is None:
            found.append("with no input, a notification for a source on the lock screen left the locked output blanked")
        names, sent = report["names"], report["texts"]
        for stage in FULL_TREES:
            tree = report["trees"].get(stage)
            found += [f"{stage}: the shell's accessible tree was never read"] if tree is None \
                else tree_problems(stage, tree, names, sent)
        for stage in ("detailed", "detailed-again"):
            control = report["trees"].get(stage)
            if control is None or not detailed_shown(control["nodes"], sent):
                found.append(f"{stage}: details-in-lock-screen on did not show the private app's titles and bodies")
        found += pixel_problems(report["frames"])
        region = next((frame["region"] for frame in report["frames"].values()), None)
        for node in listed((report["trees"].get("redacted") or {"nodes": []})["nodes"]):
            x, y, width, height = node["extents"]
            if region and CLOCK.fullmatch(node["name"]) and x < region[2] and x + width > region[0] \
                    and y < region[3] and y + height > region[1]:
                found.append(f"the clock {node['name']!r} is inside the compared region {region}")
    if report["stop"] is None or not report["stop"]["restored"]:
        found.append(f"the fixtures were not restored: {(report['stop'] or {}).get('errors')}")
    return found


def run(qmp, agent, evidence, record, password_unlock, frame):
    """Drive and record V-NOTIFY-LOCK, then leave the session unlocked and lit.

    `frame` grabs the framebuffer as (width, height, RGB), keeping it as
    evidence under its label. `password_unlock` is used only to recover, once
    the gate is decided. Raises only when that recovery or the fixtures'
    cleanup fails.
    """
    key = os.urandom(8).hex()
    report = {"names": {}, "texts": texts(key[:8]), "samples": [], "trees": {}, "frames": {}, "stop": None,
              "error": None}
    sent, samples, begun = report["texts"], report["samples"], time.monotonic()

    def guest(action, *arguments, timeout=FIXTURE_TIMEOUT):
        result = agent.run(action, *arguments, timeout=timeout)
        if "gates_error" in result:
            raise RuntimeError(f"{action}: {result['gates_error']}")
        return result

    def fixture(operation, *arguments):
        return guest("gates-notify-lock", operation, key, *arguments)

    def observe(step):
        samples.append(sample(agent.run("inventory")["state"], step, time.monotonic() - begun))
        return samples[-1]

    def mark(step):
        samples.append({"step": step, "elapsed": round(time.monotonic() - begun, 2)})

    def until(step, predicate, timeout):
        deadline = time.monotonic() + timeout
        while True:
            value = observe(step)
            if predicate(value) or time.monotonic() >= deadline:
                return predicate(value)
            time.sleep(POLL)

    def relight():
        """gsd-power blanks a locked session again after a while, and a
        blanked shell draws nothing. On the clock any key but Shift would lift
        the curtain."""
        value = observe("lit")
        if value["locked"] is not True:
            raise RuntimeError("the session was not locked when the gate went on")
        if not lit(value):
            mark(SHIFT)
            qmp.keys("shift")
            if not until("lit", lit, WAKE_TIMEOUT):
                raise RuntimeError(f"Shift did not light the locked output: {samples[-1]}")

    def shows(predicate):
        """The lock screen once `predicate` accepts it, or as it last was."""
        deadline = time.monotonic() + SHOW_TIMEOUT
        while True:
            relight()
            tree = guest("gates-a11y", FRAME, timeout=TREE_TIMEOUT)
            if predicate(tree["nodes"]) or time.monotonic() >= deadline:
                return tree
            time.sleep(POLL)

    def whole(stage):
        """The whole tree; read again when nodes went away under the walk."""
        for _ in range(TREE_TRIES):
            relight()
            report["trees"][stage] = guest("gates-a11y-whole", timeout=TREE_TIMEOUT)
            if not report["trees"][stage]["lost"]:
                break

    def grab(label, region=None):
        """The source list's pixels, from two lit grabs in a row that agree."""
        previous = None
        for _ in range(FRAME_TRIES):
            relight()
            time.sleep(SETTLE)
            if not lit(observe("grab")):
                continue
            image = frame(f"notify-lock-{label}")
            after = observe("grab")
            if region is None:
                region = source_region(report["trees"]["redacted"]["nodes"], report["names"], sent, image[:2])
            rows = crop(image, region)
            digest = hashlib.sha256(b"".join(rows)).hexdigest()
            good = after["locked"] is True and lit(after)
            report["frames"][label] = {
                "region": region, "digest": digest, "lit": good, "settled": good and digest == previous,
                "colours": len({row[at:at + 3] for row in rows for at in range(0, len(row), 3)})}
            if report["frames"][label]["settled"]:
                break
            previous = digest if good else None
        return region

    def redacted(nodes):
        return redacted_shown(nodes, report["names"], sent)

    try:
        report["names"] = fixture("start")["names"]
        # The last input before the arrival is judged.
        qmp.keys("meta_l", "l")
        if until("lock", lambda value: value["locked"] is True, LOCK_TIMEOUT) and until("blank", blanked, BLANK_TIMEOUT):
            mark(ARRIVAL)
            fixture("send", "private", *sent["first"], "normal")
            until(WAKE, woke, WAKE_TIMEOUT)
            critical = fixture("send", "private", *sent["critical"], "critical")["id"]
            for role, urgency in (("detailed", "normal"), ("hidden", "normal"), ("off", "critical")):
                fixture("send", role, *sent[role], urgency)
            shows(redacted)
            whole("redacted")
            region = grab("redacted")
            if fixture("send", "private", *sent["replaced"], "critical", critical)["id"] != critical:
                raise RuntimeError("the replacement got an id of its own")
            whole("replaced")
            grab("replaced", region)
            fixture("details", "true")
            report["trees"]["detailed"] = shows(lambda nodes: detailed_shown(nodes, sent))
            grab("detailed", region)
            fixture("details", "false")
            shows(redacted)
            whole("redacted-again")
            grab("redacted-again", region)
            fixture("details", "true")
            report["trees"]["detailed-again"] = shows(lambda nodes: detailed_shown(nodes, sent))
            fixture("details", "false")
            shows(redacted)
            grab("redacted-third", region)
    except (OSError, RuntimeError, ValueError, KeyError) as caught:
        report["error"] = f"{type(caught).__name__}: {caught}"
    finally:
        # Closed while still locked, or they would banner after the unlock.
        try:
            report["stop"] = fixture("stop")
        except (OSError, RuntimeError, ValueError, KeyError) as caught:
            report["stop"] = {"restored": False, "errors": [f"{type(caught).__name__}: {caught}"]}
        with open(os.path.join(evidence, "notify-lock.json"), "w") as stream:
            json.dump(report, stream, indent=1)
    found = ([report["error"]] if report["error"] else []) + problems(report)
    if found:
        record(GATE, False, "; ".join(found)[:900])
    else:
        arrived = next(value for value in samples if value["step"] == ARRIVAL)
        delay = round(arrival_wake(samples)["elapsed"] - arrived["elapsed"], 1)
        record(GATE, True,
               f"gsd-power blanked the locked output and a notification with no input lit it "
               f"{delay} s later, still locked; the lock screen names a "
               "default app with its count of 2 (one critical) and shows text only for the app with "
               "details-in-lock-screen; its text, and the apps with show-in-lock-screen or enable off, are nowhere in "
               f"the shell's accessible tree ({len(report['trees']['redacted']['nodes'])} nodes, showing or not) and no "
               "banner shows; replacing the redacted text changes no pixel of the source list, allowing details does, "
               "taking them back rebuilds the box with its critical fill and a second round restores that frame "
               "(lifecycle/notify-lock.json, lifecycle/notify-lock-*.png)")

    # Whatever the verdict, the tour goes on from an unlocked, lit session.
    state = observe("recover")
    if state["locked"] is True:
        password_unlock()
    elif state["power_save_mode"] != 0:
        qmp.keys("ctrl")
    if not until("recovered", lambda value: value["locked"] is False and value["power_save_mode"] == 0,
                 RECOVER_TIMEOUT):
        raise RuntimeError(f"the session did not come back unlocked and lit after {GATE}: {samples[-1]}")
    if not report["stop"]["restored"]:
        raise RuntimeError(f"{GATE}'s fixtures were not undone: {report['stop']['errors']}")
