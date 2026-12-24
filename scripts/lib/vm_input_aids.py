"""GNOME's keyboard input aids on the installed session, and the same keys on
stock GNOME 51 (P-A11Y-04, #1202).

One sequence of QMP key events runs in two places:

- the marlin-vm lifecycle boot (`run`), where each aid is a required gate:

    V-A11Y-STICKY     a tapped Shift applies to one key, two taps lock it, a
                      third or switching the aid off releases it
    V-A11Y-SLOW       a tap shorter than slowkeys-delay types nothing, a key
                      held past it types once
    V-A11Y-BOUNCE     a repeat within bouncekeys-delay is dropped, a later
                      press is not
    V-A11Y-TOGGLE     Caps Lock on and off each ring the bell once with the
                      aid on and never with it off, and still switch case
    V-A11Y-MOUSEKEYS  keypad 6 moves the pointer right, accelerating, and
                      stops on release; 5 clicks, - and / choose the
                      secondary and primary button, + double-clicks

- both native reference legs on main (`collect_reference`), stock GNOME 51.1
  and Tuna Desktop on the same base image, which record what they saw as
  input-aids/member.json. `compare` (ci.yml's native-reference-context) then
  says whether the two are equal, apart from the one deviation it explains
  (`explained_deviation`); any other difference fails that job.

What is compared is what a GTK client is sent, recorded by
packaging/marlin/vm-lane/tuna-vm-input-aids in either session. On Tuna
Desktop's lifecycle boot the gates also read the compositor's own input_aids
counters. GNOME Shell publishes no such thing, so Toggle Keys' bell is a
compositor result on Tuna Desktop only; the pair compares that Caps Lock
still works under the aid. Pointer distances depend on frame timing: they are
recorded under `measured`, not compared.

The virtual keyboard says nothing about audible beeps, physical keyboards,
AltGr/Level3 on hardware or keyboard LEDs (#1049).
"""
import argparse
import json
import os
import secrets
import sys
import time

GATES = ("V-A11Y-STICKY", "V-A11Y-SLOW", "V-A11Y-BOUNCE", "V-A11Y-TOGGLE", "V-A11Y-MOUSEKEYS")
AIDS = ("stickykeys", "slowkeys", "bouncekeys", "togglekeys", "mousekeys")
# Each aid's switch in the compositor's input_aids summary.
SUMMARY = {"stickykeys": "sticky", "slowkeys": "slow", "bouncekeys": "bounce",
           "togglekeys": "toggle_beep", "mousekeys": "mouse"}
# Delays far from both the 80 ms taps and the 2.2 s hold, so a busy runner's
# late event cannot cross them; Mouse Keys as G-A11Y-MOUSEKEYS sets them.
CONDITIONS = {"slowkeys-delay": "1000", "bouncekeys-delay": "1000", "mousekeys-max-speed": "1000",
              "mousekeys-accel-time": "300", "mousekeys-init-delay": "100"}
SWITCHES = ("enable", *(f"{aid}-enable" for aid in AIDS))
SETTINGS = (*SWITCHES, *CONDITIONS)
EXPECTED = {
    "stickykeys": {"off": ["a"], "tap": ["A", "b"], "double_tap": ["A", "B"], "third_tap": ["a"],
                   "switched_off": ["a"]},
    "slowkeys": {"off": ["a"], "tap": [], "hold": ["a"]},
    "bouncekeys": {"off": ["a", "a"], "repeat": ["a"], "later": ["a"]},
    "togglekeys": {"off": ["A", "a"], "on": ["A", "a"]},
    "mousekeys": {"off": {"keys": ["KP_Right"], "moved": False},
                  "hold": {"keys": [], "right": True, "level": True, "accelerates": True, "stops": True},
                  "buttons": [1, 3, 1, 1]},
}
DETAILS = {
    "stickykeys": "a tapped Shift applied to one key, two taps locked it, a third and switching the aid off released it",
    "slowkeys": "an 80 ms tap under a 1 s slowkeys-delay typed nothing and a 2.2 s hold typed once",
    "bouncekeys": "a repeat within a 1 s bouncekeys-delay was dropped and a later press arrived",
    "togglekeys": "Caps Lock on and off each rang the compositor's bell once with the aid on, never with it off, "
                  "and switched case both ways",
    "mousekeys": "keypad 6 moved the pointer right, accelerating, and it stopped on release; 5, - 5 and / + clicked "
                 "primary, secondary and primary twice",
}
ERRORS = (RuntimeError, ValueError, KeyError, TypeError, OSError)
WIDTH, HEIGHT = 1280, 800
START = (200, 400)
EXPLAINED = "Mutter 51 resets Mouse Keys acceleration on key autorepeat"


class AidError(RuntimeError):
    pass


def accelerates(xs):
    """Whether the later half of the pointer's steps covers more ground."""
    steps = [b - a for a, b in zip(xs, xs[1:], strict=False)]
    half = len(steps) // 2
    return half >= 2 and sum(steps[-half:]) > sum(steps[:half])


def counter_problems(aid, before, after):
    """What the compositor's own counters say against the sequence."""
    wanted = {"stickykeys": {"sticky_latches": 3}, "slowkeys": {"slow_accepted": 1, "slow_rejected": 1},
              "bouncekeys": {"bounce_rejected": 1}, "togglekeys": {"bells": 2},
              "mousekeys": {"mouse_clicks": 4}}[aid]
    problems = [f"{name} rose by {after[name] - before[name]}, not {count}"
                for name, count in wanted.items() if after[name] - before[name] != count]
    if aid == "mousekeys" and after["mouse_moves"] - before["mouse_moves"] < 4:
        problems.append("the compositor counted fewer than 4 Mouse Keys moves")
    if after["latched"] or after["locked"] or after["mouse_buttons_down"]:
        problems.append("a modifier or button is still held")
    return problems


class Sequence:
    def __init__(self, qmp, agent):
        self.qmp, self.agent = qmp, agent
        self.nonce = secrets.token_hex(16)
        self.original, self.held = None, []
        self.observed, self.measured, self.compositor, self.errors = {}, {}, {}, {}
        self.events = []

    # ---- guest --------------------------------------------------------------
    def guest(self, action, *args, timeout=40):
        value = self.agent.run(action, *args, timeout=timeout)
        if "gates_error" in value:
            raise AidError(f"{action}: {value['gates_error']}")
        return value

    def state(self):
        value = self.guest("aids-state", self.nonce)
        fixture = value["fixture"]
        if not fixture or not fixture["alive"] or not fixture["active"]:
            raise AidError("the recording client is gone or lost focus")
        self.events = fixture["events"]
        return value

    def settled(self):
        """The state once the client's record has stopped growing."""
        time.sleep(0.5)
        deadline = time.monotonic() + 10
        count = len(self.state()["fixture"]["events"])
        while time.monotonic() < deadline:
            time.sleep(0.3)
            value = self.state()
            if len(value["fixture"]["events"]) == count:
                return value
            count = len(value["fixture"]["events"])
        raise AidError("the client was still being sent events 10 s after the last key")

    def set(self, name, value):
        self.guest("aids-settings", "set", name, value)

    def switch(self, aid, on):
        """Set the aid as Settings does. The compositor's summary says when it
        applied; GNOME Shell has none, so both sessions also get a fixed wait."""
        self.set(f"{aid}-enable", "true" if on else "false")
        deadline = time.monotonic() + 10
        while True:
            summary = self.guest("aids-state", self.nonce)["compositor"]
            if summary is None or summary[SUMMARY[aid]] is on:
                break
            if time.monotonic() >= deadline:
                raise AidError(f"{aid}-enable {str(on).lower()} never reached the compositor")
            time.sleep(0.2)
        time.sleep(1.5)

    # ---- input --------------------------------------------------------------
    def key(self, name, down):
        if down:
            self.held.append(name)  # a failed press may still have been delivered
        self.qmp.cmd("input-send-event", events=[
            {"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": name}}}])
        if not down:
            self.held.remove(name)

    def tap(self, *names, hold=0.08):
        for name in names:
            self.key(name, True)
            time.sleep(hold)
            self.key(name, False)
            time.sleep(0.08)

    def move(self, x, y):
        self.qmp.cmd("input-send-event", events=[
            {"type": "abs", "data": {"axis": "x", "value": int(x * 32767 / WIDTH)}},
            {"type": "abs", "data": {"axis": "y", "value": int(y * 32767 / HEIGHT)}}])

    def after(self, *names, hold=0.08):
        """The events the client got for these taps."""
        mark = len(self.events)
        self.tap(*names, hold=hold)
        return self.settled()["fixture"]["events"][mark:]

    def typed(self, *names, hold=0.08):
        return [event["press"] for event in self.after(*names, hold=hold) if "press" in event]

    # ---- the aids; each starts and ends switched off --------------------------
    def stickykeys(self, seen):
        seen["off"] = self.typed("shift", "a")
        self.switch("stickykeys", True)
        seen["tap"] = self.typed("shift", "a", "b")
        seen["double_tap"] = self.typed("shift", "shift", "a", "b")
        seen["third_tap"] = self.typed("shift", "a")
        self.typed("shift", "shift")
        self.switch("stickykeys", False)
        seen["switched_off"] = self.typed("a")

    def slowkeys(self, seen):
        seen["off"] = self.typed("a")
        self.switch("slowkeys", True)
        seen["tap"] = self.typed("a")
        seen["hold"] = self.typed("a", hold=2.2)

    def bouncekeys(self, seen):
        seen["off"] = self.typed("a", "a")
        self.switch("bouncekeys", True)
        seen["repeat"] = self.typed("a", "a")
        time.sleep(1.5)
        seen["later"] = self.typed("a")

    def togglekeys(self, seen):
        try:
            seen["off"] = self.typed("caps_lock", "a", "caps_lock", "a")
            self.switch("togglekeys", True)
            seen["on"] = self.typed("caps_lock", "a", "caps_lock", "a")
        finally:
            # Never leave Caps Lock on for what follows, whatever stopped this.
            self.release()
            presses = [event for event in self.after("a") if "press" in event]
            if presses and presses[-1]["caps"]:
                self.tap("caps_lock")

    def mousekeys(self, seen):
        self.move(START[0] + 100, START[1] - 100)
        time.sleep(0.2)
        self.move(*START)
        points = [event["motion"] for event in self.settled()["fixture"]["events"] if "motion" in event]
        if not points or abs(points[-1][0] - START[0]) > 2 or abs(points[-1][1] - START[1]) > 2:
            raise AidError(f"the pointer did not reach the client at {START}: {points[-1:]}")
        origin = points[-1]
        # Mouse Keys leaves the keypad alone while Num Lock is on. The client's
        # keys say which it is, as GNOME Shell publishes no state.
        keys = self.typed("kp_6")
        was_on = keys == ["KP_6"]
        if not was_on and keys != ["KP_Right"]:
            raise AidError(f"Num Lock is unknown: keypad 6 gave the client {keys}, not KP_Right or KP_6")
        self.measured["mousekeys"] = {"num_lock_was_on": was_on}
        confirmed_off = False
        try:
            if was_on:
                self.after("num_lock")
                keys = self.typed("kp_6")
                if keys != ["KP_Right"]:
                    raise AidError(f"Num Lock did not turn off: keypad 6 gave the client {keys}, not KP_Right")
                confirmed_off = True
            events = self.after("kp_6", hold=1)
            seen["off"] = {"keys": [e["press"] for e in events if "press" in e],
                           "moved": any("motion" in e for e in events)}
            self.switch("mousekeys", True)
            events = self.after("kp_6", hold=1)
            path = [origin, *(e["motion"] for e in events if "motion" in e)]
            mark = len(self.events)
            time.sleep(0.7)
            later = self.settled()["fixture"]["events"][mark:]
            seen["hold"] = {"keys": [e["press"] for e in events if "press" in e],
                            "right": path[-1][0] - origin[0] >= 60,
                            "level": all(abs(y - origin[1]) <= 1 for _, y in path),
                            "accelerates": accelerates([x for x, _ in path]),
                            "stops": not any("motion" in e for e in later)}
            self.measured["mousekeys"].update(distance_px=round(path[-1][0] - origin[0], 2), path=path)
            seen["buttons"] = [e["button"] for e in self.after("kp_5", "kp_subtract", "kp_5", "kp_divide", "kp_add")
                               if "button" in e]
        finally:
            if was_on:
                self.num_lock_on(confirmed_off)

    def num_lock_on(self, confirmed_off):
        """Turn Num Lock on again, whatever stopped Mouse Keys. A failure here
        is the aid's error unless `collect` has an earlier one to record."""
        still_on = False
        try:
            self.release()
            # The aid is still off if Num Lock was never seen off, so keypad 6
            # tells whether the tap that should have turned it off arrived.
            still_on = not confirmed_off and self.typed("kp_6") == ["KP_6"]
        except ERRORS as error:
            self.errors["mousekeys"] = f"{type(error).__name__}: {error}"
        try:
            if not still_on:
                self.tap("num_lock")
        except ERRORS as error:
            self.errors["mousekeys"] = f"Num Lock not restored: {type(error).__name__}: {error}"

    # ---- the whole run --------------------------------------------------------
    def prepare(self):
        self.original = self.guest("aids-settings", "get")
        for name in SWITCHES:
            self.set(name, "false")
        for name, value in CONDITIONS.items():
            self.set(name, value)
        self.guest("aids-start", self.nonce)
        time.sleep(1.5)
        self.settled()

    def collect(self):
        """Every aid on its own: one that stops leaves the next a session with
        no key held and the aid off."""
        self.prepare()
        for aid in AIDS:
            seen = self.observed[aid] = {}
            try:
                before = self.state()["compositor"]
                getattr(self, aid)(seen)
                self.compositor[aid] = {"before": before, "after": self.settled()["compositor"]}
            except ERRORS as error:
                self.errors[aid] = f"{type(error).__name__}: {error}"
            finally:
                try:
                    self.release()
                    self.switch(aid, False)
                except ERRORS as error:
                    self.errors.setdefault(aid, f"{type(error).__name__}: {error}")

    def release(self):
        for name in list(self.held):
            self.key(name, False)

    def restore(self):
        """The user's own settings and no client; raises when unconfirmed."""
        errors = []
        steps = [self.release, *([lambda n=name, v=value: self.set(n, v)
                                  for name, value in (self.original or {}).items()])]
        for step in steps:
            try:
                step()
            except ERRORS as error:
                errors.append(f"{type(error).__name__}: {error}")
        try:
            if self.guest("aids-stop", self.nonce).get("confirmed") is not True:
                errors.append("aids-stop: the client's exit is unconfirmed")
        except ERRORS as error:
            errors.append(f"{type(error).__name__}: {error}")
        if errors:
            raise AidError("; ".join(errors))

    def evidence(self):
        return {"conditions": CONDITIONS, "original_settings": self.original, "observed": self.observed,
                "measured": self.measured, "compositor": self.compositor, "errors": self.errors,
                "events": self.events}


def save(directory, name, value):
    os.makedirs(directory, exist_ok=True)
    with open(os.path.join(directory, name), "w") as stream:
        json.dump(value, stream, indent=2)


def differing(left, right):
    return [{"aid": aid, "step": step, "left": left.get(aid, {}).get(step), "right": right.get(aid, {}).get(step)}
            for aid in AIDS for step in EXPECTED[aid]
            if left.get(aid, {}).get(step) != right.get(aid, {}).get(step)]


def gate_problems(sequence, aid):
    if aid in sequence.errors:
        return [sequence.errors[aid]]
    problems = [f"{row['step']}: the client got {row['left']}, not {row['right']}"
                for row in differing(sequence.observed, EXPECTED) if row["aid"] == aid]
    counters = sequence.compositor[aid]
    if not counters["before"] or not counters["after"]:
        return [*problems, "the compositor published no input_aids summary"]
    return problems + counter_problems(aid, counters["before"], counters["after"])


def run(qmp, agent, out, record):
    """The five installed gates; each records its own result. Raises only when
    the session was not put back, which would change the lifecycle's own
    window and keyboard baseline."""
    sequence = Sequence(qmp, agent)
    setup_error = cleanup_error = None
    try:
        sequence.collect()
    except ERRORS as error:
        setup_error = f"{type(error).__name__}: {error}"
    finally:
        try:
            sequence.restore()
        except AidError as error:
            cleanup_error = str(error)
        save(os.path.join(out, "input-aids"), "input-aids.json",
             {**sequence.evidence(), "setup_error": setup_error, "cleanup_error": cleanup_error})
    for gate, aid in zip(GATES, AIDS, strict=True):
        problems = [f"not reached: {setup_error}"] if setup_error else gate_problems(sequence, aid)
        record(gate, not problems, "; ".join(problems)[:900] or
               f"{DETAILS[aid]}, by QMP keys to a GTK client and the compositor's own counters "
               "(input-aids/input-aids.json)")
    if cleanup_error:
        raise RuntimeError(f"keyboard input aids not retired: {cleanup_error}")


# ---- the paired GNOME 51 comparison ------------------------------------------

def collect_reference(qmp, agent, out, *, profile, provenance):
    """Record one member. It judges nothing and never raises for what it saw:
    `compare` reports an incomplete member, so the switcher reference sharing
    this boot keeps its own verdict."""
    sequence = Sequence(qmp, agent)
    errors = []
    for step in (sequence.collect, sequence.restore):
        try:
            step()
        except ERRORS as error:
            errors.append(f"{type(error).__name__}: {error}")
    errors += [f"{aid}: {error}" for aid, error in sequence.errors.items()]
    value = {"schema": 1, "kind": "input-aids-member", "profile": profile, "provenance": dict(provenance),
             "complete": not errors, "error": "; ".join(errors) or None, **sequence.evidence()}
    save(os.path.join(out, "input-aids"), "member.json", value)
    return value


def load_member(path, profile, kind="input-aids-member"):
    with open(path) as stream:
        value = json.load(stream)
    if value.get("kind") != kind or value.get("profile") != profile:
        raise AidError(f"{path} is not the {profile} member")
    if value.get("complete") is not True:
        raise AidError(f"the {profile} member is incomplete: {value.get('error')}")
    return value


def load_pair(gnome_path, tuna_path, kind="input-aids-member"):
    """Both complete members, of one commit and one base image."""
    gnome, tuna = load_member(gnome_path, "gnome", kind), load_member(tuna_path, "tuna", kind)
    for field in ("commit", "base_image"):
        if not gnome["provenance"].get(field) or gnome["provenance"][field] != tuna["provenance"].get(field):
            raise AidError(f"the members differ in {field}")
    return gnome, tuna


def restarts_on_autorepeat(path):
    """Whether a held key's pointer path speeds up over its first few steps,
    until the seat's repeat delay (500 ms), and then crawls: every autorepeat
    press restarts the acceleration, so each moves the pointer 1 px."""
    steps = [round(b[0] - a[0], 2) for a, b in zip(path, path[1:], strict=False)]
    ramp = 1
    while ramp < len(steps) and steps[ramp] >= steps[ramp - 1]:
        ramp += 1
    tail = steps[ramp:ramp + 5]
    return 3 <= ramp <= 6 and steps[ramp - 1] > 1 and len(tail) == 5 and all(0 <= step <= 1 for step in tail)


def explained_deviation(gnome, tuna):
    """The note for the one accepted difference, or None for any other.

    Mutter 51's handle_mousekeys_press (meta-keyboard-a11y.c) calls
    stop_mousekeys_move on every press that is not synthetic, the seat's own
    autorepeat included. Tuna Desktop keeps accelerating while the key is
    held (docs/testing/keyboard-input-aids.md)."""
    hold = {**EXPECTED["mousekeys"]["hold"], "accelerates": False}
    mutter = {**EXPECTED, "mousekeys": {**EXPECTED["mousekeys"], "hold": hold}}
    if differing(tuna["observed"], EXPECTED) or differing(gnome["observed"], mutter):
        return None
    paths = [member["measured"]["mousekeys"]["path"] for member in (gnome, tuna)]
    if not restarts_on_autorepeat(paths[0]):
        return None
    quoted = [json.dumps(path, separators=(",", ":")) for path in paths]
    return f"{EXPLAINED}; Tuna Desktop keeps accelerating. Path: GNOME {quoted[0]}, Tuna {quoted[1]}"


def compare(gnome_path, tuna_path, out):
    """Equal client input on both members, with the aids shown to have run on
    GNOME: two sessions that ignored a setting would agree too. A match with
    `explained` set has the one accepted difference."""
    result = {"schema": 1, "kind": "input-aids-pair", "match": False, "explained": None, "differences": [],
              "error": None}
    try:
        gnome, tuna = load_pair(gnome_path, tuna_path)
        result.update(provenance=gnome["provenance"], conditions=gnome["conditions"],
                      observed={"gnome": gnome["observed"], "tuna": tuna["observed"]},
                      measured={"gnome": gnome["measured"], "tuna": tuna["measured"]})
        result["differences"] = [{"aid": row["aid"], "step": row["step"], "gnome": row["left"], "tuna": row["right"]}
                                 for row in differing(gnome["observed"], tuna["observed"])]
        result["explained"] = explained_deviation(gnome, tuna)
        unexpected = [f"{row['aid']} {row['step']}: {row['left']}, expected {row['right']}"
                      for row in differing(gnome["observed"], EXPECTED)]
        if unexpected and not result["explained"]:
            raise AidError(f"GNOME 51 did not do what the installed gates require: {'; '.join(unexpected)}")
        result["match"] = bool(result["explained"]) or not result["differences"]
    except ERRORS as error:
        result["error"] = f"{type(error).__name__}: {error}"
    save(out, "input-aids-pair.json", result)
    return result


def mouse_paths(result):
    """What each member measured of Mouse Keys, when its hold step differs
    between them or GNOME's is not the expected one; None otherwise, or when a
    member could not be compared at all."""
    observed = result.get("observed")
    if not observed:
        return None
    gnome, tuna = (observed[name].get("mousekeys", {}).get("hold") for name in ("gnome", "tuna"))
    if gnome == tuna == EXPECTED["mousekeys"]["hold"]:
        return None
    measured = {name: result["measured"][name].get("mousekeys", {}) for name in ("gnome", "tuna")}
    return {name: {key: value.get(key) for key in ("distance_px", "path")} for name, value in measured.items()}


def annotate(level, title, parts):
    """One bounded, escaped GitHub annotation line."""
    message = " ".join("; ".join(parts).split())[:2000]
    message = message.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    return f"::{level} title={title}::{message}"


def annotation(result, report_only):
    """The verdict as one GitHub annotation, readable without the job log."""
    if result["match"] and result["explained"]:  # the paths are in the job log and input-aids-pair.json
        return f"::notice title=P-A11Y-04 input aids pair::PASS (explained: {EXPLAINED})"
    level = "notice" if result["match"] else "warning" if report_only else "error"
    parts = ["PASS" if result["match"] else "FAIL"]
    if result["error"]:
        parts.append(result["error"])
    parts += [f"{row['aid']} {row['step']}: GNOME {json.dumps(row['gnome'])}, Tuna {json.dumps(row['tuna'])}"
              for row in result["differences"]]
    paths = mouse_paths(result)
    if paths:  # last, so the cap cuts these and not the differences
        parts.append("Mouse Keys path: " + ", ".join(
            f"{label} not measured" if paths[name]["path"] is None else
            f"{label} {paths[name]['distance_px']} px {json.dumps(paths[name]['path'], separators=(',', ':'))}"
            for label, name in (("GNOME", "gnome"), ("Tuna", "tuna"))))
    return annotate(level, "P-A11Y-04 input aids pair", parts)


def main(argv=None):
    parser = argparse.ArgumentParser(description="Compare the keyboard input aids of the paired reference members.")
    paired = parser.add_subparsers(dest="operation", required=True).add_parser("compare")
    for name in ("--gnome", "--tuna", "--out"):
        paired.add_argument(name, required=True)
    paired.add_argument("--report-only", action="store_true",
                        help="exit 0 whatever the verdict, which is in the output and input-aids-pair.json")
    args = parser.parse_args(argv)
    result = compare(args.gnome, args.tuna, args.out)
    summary = {key: result[key] for key in ("match", "explained", "differences", "error")}
    paths = mouse_paths(result)
    if paths:
        summary["mousekeys"] = paths
    print(json.dumps(summary, sort_keys=True))
    if os.environ.get("GITHUB_ACTIONS") == "true":
        print(annotation(result, args.report_only), flush=True)
    return 0 if result["match"] or args.report_only else 1


if __name__ == "__main__":
    sys.exit(main())
