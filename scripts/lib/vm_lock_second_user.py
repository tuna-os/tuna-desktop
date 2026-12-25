"""V-LOCK-SECOND-USER on the marlin-vm lifecycle boot (#366, P-LK-02).

A second account logs in while the first user is switched away, then switches
back, with the installed GDM, its PAM stack and Tuna's login screen, nothing
emulated:

- Switch User… locks the first session; at GDM's login window the second
  account is chosen and its own password starts its own Tuna session, with its
  own logind session and compositor process;
- the first session stays locked (logind LockedHint and the compositor's lock)
  the whole time it is away;
- from the second session Switch User… returns to the login window, where the
  second user's password does not unlock the first session and the first
  user's does, bringing back the same logind session and compositor process;
- the second user's session is left locked.

The second account exists for this gate alone and is removed afterwards.
V-LOCK-USER-SWITCH (vm_lock_user_switch.py) judges the same user's return.
"""
import json
import os
import time

from vm_lock_user_switch import CAUGHT, ROW, USER, at_login_window, back, locked

GATE = "V-LOCK-SECOND-USER"
# tuna-vm-lifecycle's SECONDUSER and SECONDUSER_PASSWORD: a throwaway account
# that exists only in the test guest.
SECOND = "tuna-zz-second"
SECOND_PASSWORD = "tunasecond"
PASSWORD = "tuna"
SWITCH_TIMEOUT = 60
GREETER_TIMEOUT = 60
ASK_TIMEOUT = 30
# A first login: the user manager, the compositor and the shell all start.
LOGIN_TIMEOUT = 120
RETURN_TIMEOUT = 30
HOLD = 3
MIN_HOLD = 2
RECOVER_TIMEOUT = 40
POLL = 0.5
KEY_GAP = 0.5
STEPS = ("before", "switching", "switched", "second-login", "second", "returning", "away", "prompt", "refused",
         "returned", "left")
# Steps whose every sample holds the first session locked.
AWAY = ("switched", "second-login", "second", "away", "prompt", "refused")
# Steps after the second switch, where the second session stays locked.
LEFT = ("away", "prompt", "refused", "returned", "left")
HELD = ("switched", "second", "away", "refused", "left")
INPUTS = [ROW, "second user's password", ROW, "second user's password for the first session", "password"]
EXPOSED = "GDM's login window was active while a session it left was not locked"


def second_locked(value):
    """Both logind and its compositor hold the second user's session locked."""
    second = value["second"]
    return second["locked"] is True and [row["locked_hint"] for row in second["sessions"]] == ["yes"]


def exposed(value, identity, left_second):
    return at_login_window(value) and not (locked(value, identity) and (not left_second or second_locked(value)))


def own_session(value):
    """The second user's one session is the seat's active one, unlocked."""
    second = value["second"]
    return (len(second["sessions"]) == 1 and len(second["compositors"]) == 1 and second["locked"] is False
            and second["sessions"][0]["id"] == value["seat_active"]["id"])


def problems(report):
    """What the recorded run fails of the gate; [] when it holds. A missing or
    malformed observation is a failure, never an exception."""
    try:
        return judge(report)
    except (KeyError, TypeError, AttributeError, IndexError) as error:
        return [f"malformed second-user observations: {error!r}"]


def judge(report):
    start = report["start"]
    if start is None:
        return ["the first session was never recorded"]
    if len(start["sessions"]) != 1 or len(start["compositors"]) != 1:
        return [f"not one session and one compositor before the switch: {start['sessions']}, {start['compositors']}"]
    identity = start["sessions"][0]["id"]
    found = []
    if not back(start, identity):
        found.append("the first session was not active and unlocked before the switch")
    if report["fixture"]["listed"] is not True:
        found.append("the login screen had no second account to list")
    samples = report["samples"]
    steps = {step: [value for value in samples if value["step"] == step] for step in STEPS}
    missing = [step for step in STEPS if not steps[step]]
    if missing:
        return [*found, f"never observed: {', '.join(missing)}"]
    if any([row["id"] for row in value["sessions"]] != [identity] for value in samples):
        found.append("the first user did not keep exactly one session")
    if any(value["compositors"] != start["compositors"] for value in samples):
        found.append("the same compositor process did not serve the first session throughout")

    settled = steps["second"][-1]
    second = settled["second"]
    if not own_session(settled) or second["sessions"][0]["id"] == identity:
        found.append(f"the second user never got its own session: {second}")
    elif second["compositors"][0]["pid"] == start["compositors"][0]["pid"]:
        found.append("the second user did not get its own compositor process")
    theirs = [row["id"] for row in second["sessions"]]
    order = samples.index(steps["second"][-1])
    if (any(len(value["second"]["sessions"]) > 1 for value in samples[:order])
            or any([row["id"] for row in value["second"]["sessions"]] != theirs
                   or value["second"]["compositors"] != second["compositors"] for value in samples[order:])):
        found.append("the second user did not keep exactly one session and compositor")

    if any(exposed(value, identity, False) for value in steps["switching"]) or any(
            exposed(value, identity, True) for value in steps["returning"]):
        found.append(EXPOSED)
    for step in AWAY:
        if not all(locked(value, identity) for value in steps[step]):
            found.append(f"{step}: the first session did not stay locked")
    for step in LEFT:
        if not all(second_locked(value) for value in steps[step]):
            found.append(f"{step}: the second user's session was not left locked")
    for step in STEPS[:STEPS.index("returned")]:
        if any(value["greeter"]["reauthenticated"] for value in steps[step]):
            found.append(f"{step}: GDM's login window verified {USER} before the right password")
    for step in HELD:
        if steps[step][-1]["elapsed"] - steps[step][0]["elapsed"] < MIN_HOLD:
            found.append(f"{step}: not watched for {MIN_HOLD} s")
    for step in ("switched", "away"):
        if not at_login_window(steps[step][-1]):
            found.append(f"{step}: GDM's login window was not the active session on seat0")
    prompt = steps["prompt"][-1]["greeter"]
    if (prompt["page_user"], prompt["channel"]) != (USER, "reauthentication"):
        found.append(f"GDM's login window did not ask {USER} over its re-authentication channel: {prompt}")
    if not steps["refused"][-1]["failures"] > start["failures"]:
        found.append("the second user's password was not refused for the first session")
    returned = steps["returned"][-1]
    if not all(back(value, identity) for value in [returned, *steps["left"]]):
        found.append("the right password did not bring back the first session unlocked")
    if not returned["greeter"]["reauthenticated"]:
        found.append("GDM's login window never verified the password")
    sent = [row["sent"] for row in report["inputs"]]
    if sent != INPUTS:
        found.append(f"Switch User… and each password were not entered exactly once: {sent}")
    stop = report["stop"]
    if stop is None or stop["restored"] is not True:
        found.append(f"the guest was not restored: {(stop or {}).get('errors')}")
    elif stop["forced"]:
        found.append(f"only the cleanup brought the first session back: {stop['forced']}")
    elif stop["failures"] > start["failures"]:
        found.append(f"failed passwords are still counted: {stop['failures']}, not {start['failures']}")
    return found


class SecondShell:
    """The guest agent as the lane's power-menu helpers see the second user's
    shell. An observation the new session cannot answer yet shows no controls,
    so their own bounds decide."""

    def __init__(self, agent):
        self.agent = agent

    def run(self, action, **kwargs):
        if action != "shell-controls":
            raise ValueError(f"only the shell's controls are observed for the second user: {action}")
        reply = self.agent.run("seconduser-shell-controls", **kwargs)
        return {"public_controls": []} if "fixture_error" in reply else reply


def run(qmp, agent, evidence, record, switch_user, second_switch_user, password_unlock):
    """Drive and record the gate, then leave the first session active and
    unlocked and the second account removed. Raises only when that cleanup
    fails.

    `switch_user()` and `second_switch_user()` choose Switch User… in the
    power menu of the first and second user's session by physical keys;
    `password_unlock()` types the password at the first session's lock screen.
    """
    report = {"fixture": None, "start": None, "samples": [], "inputs": [], "stop": None, "error": None,
              "recovery": []}
    begun, forced, after_removal = time.monotonic(), [], []

    def save():
        with open(os.path.join(evidence, "lock-second-user.json"), "w") as stream:
            json.dump(report, stream, indent=2)

    def guest(action, *arguments):
        result = agent.run(action, *arguments, timeout=90)
        if "fixture_error" in result:
            raise RuntimeError(f"{action}: {result['fixture_error']}")
        return result

    def observe(step):
        # The first user's observation reads the seat before the locks.
        value = {"step": step, "elapsed": round(time.monotonic() - begun, 2), **guest("userswitch-observe")}
        value["second"] = guest("seconduser-observe")
        report["samples"].append(value)
        return value

    def until(step, predicate, timeout, failure):
        deadline = time.monotonic() + timeout
        while True:
            value = observe(step)
            if predicate(value):
                return value
            if time.monotonic() >= deadline:
                raise RuntimeError(f"{failure}: {value['seat_active']}, locked {value['locked']}, "
                                   f"second {value['second']}, login window {value['greeter']}")
            time.sleep(POLL)

    def hold(step, predicate, failure):
        first = observe(step)
        while observe(step)["elapsed"] - first["elapsed"] < HOLD:
            time.sleep(POLL)
        if not all(predicate(value) for value in report["samples"] if value["step"] == step):
            raise RuntimeError(f"{step}: {failure}")

    def press(key):
        qmp.keys(key)
        time.sleep(KEY_GAP)

    def password(label, text):
        report["inputs"].append({"sent": label})
        qmp.type_text(text)
        qmp.keys("ret")

    def asked(user):
        def predicate(value):
            greeter = value["greeter"]
            return greeter["page_user"] == user and greeter["questions"] > greeter["answers"]
        return predicate

    def choose(step, user):
        """Pick `user` in the login window's list by keyboard."""
        users = until(step, lambda value: value["greeter"]["page"] == "users" and user in value["greeter"]["users"],
                      GREETER_TIMEOUT, f"GDM's login window never listed {user}")["greeter"]["users"]
        # The list opens with its first row focused.
        for _ in range(users.index(user)):
            press("down")
        press("ret")
        return until(step, asked(user), ASK_TIMEOUT, f"GDM's login window never asked for {user}'s password")

    def switch(step, chooser, identity, left_second):
        report["inputs"].append({"sent": ROW})
        chooser()

        def switched(value):
            if exposed(value, identity, left_second):
                raise RuntimeError(EXPOSED)
            return at_login_window(value)
        until(step, switched, SWITCH_TIMEOUT, "Switch User… did not reach GDM's login window")

    def drive():
        start = report["start"]
        identity = start["sessions"][0]["id"]

        def first_locked(value):
            return locked(value, identity)

        def both_locked(value):
            return first_locked(value) and second_locked(value)
        observe("before")
        switch("switching", switch_user, identity, False)
        hold("switched", first_locked, "the first session did not stay locked")

        choose("second-login", SECOND)
        password("second user's password", SECOND_PASSWORD)
        until("second-login", lambda value: own_session(value) and value["second"]["shell"], LOGIN_TIMEOUT,
              "the second user never got its own session")
        hold("second", first_locked, "the first session did not stay locked")
        # A new session starts in the overview; Escape leaves it.
        if observe("second")["second"]["overview_open"]:
            press("esc")
            until("second", lambda value: value["second"]["overview_open"] is False, ASK_TIMEOUT,
                  "the second session never left its startup overview")

        switch("returning", second_switch_user, identity, True)
        hold("away", both_locked, "the second user's session was not left locked, or the first one opened")
        value = choose("prompt", USER)
        if value["greeter"]["channel"] != "reauthentication":
            raise RuntimeError(f"GDM's login window did not use its re-authentication channel: {value['greeter']}")

        password("second user's password for the first session", SECOND_PASSWORD)
        until("refused", lambda value: value["failures"] > start["failures"] and asked(USER)(value), ASK_TIMEOUT,
              "the second user's password was not refused for the first session")
        hold("refused", first_locked, "the first session did not stay locked")

        password("password", PASSWORD)
        until("returned", lambda value: back(value, identity) and value["greeter"]["reauthenticated"],
              RETURN_TIMEOUT, "the right password did not bring back the first session unlocked")
        hold("left", lambda value: back(value, identity) and second_locked(value),
             "the second user's session was not left locked behind the first one")

    def recover(removed):
        """The first session active, unlocked and lit, whatever happened:
        logind activates it, the lock screen takes the password, and only then
        logind unlocks it. Escape closes a menu a failed run left open.

        Every activation and logind unlock is `forced`, which fails the gate,
        except an activation once the second account is `removed`: ending its
        session may bring the login window forward, so that is only recorded."""
        identity = report["start"]["sessions"][0]["id"]
        ways = ["password", "unlock"]
        deadline, tried = time.monotonic() + RECOVER_TIMEOUT, None
        while True:
            now, value = time.monotonic(), guest("userswitch-observe")
            seat, dark = value["seat_active"]["id"], value["power_save_mode"] not in (0, None)
            report["recovery"].append({"phase": "after-removal" if removed else "before-removal",
                                       "seat": seat, "locked": value["locked"], "dark": dark})
            if seat == identity and value["locked"] is False and not dark:
                if report["error"]:
                    press("esc")
                return
            if now >= deadline:
                raise RuntimeError(f"the first session did not come back after {GATE}: {report['recovery'][-1]}")
            if seat != identity:
                activations = after_removal if removed else forced
                if "activate" not in activations:
                    activations.append("activate")
                guest("userswitch-activate")
                time.sleep(POLL)
            elif value["locked"] and ways and (tried is None or now - tried >= RECOVER_TIMEOUT / 4):
                tried = now
                if ways.pop(0) == "password":
                    try:
                        password_unlock()
                    except CAUGHT:
                        pass  # logind's unlock is next
                else:
                    forced.append("unlock")
                    guest("unlock-session")
            elif dark:
                qmp.keys("ctrl")
            time.sleep(POLL)

    def cleanup():
        errors = []
        stop = {"restored": True, "errors": [], "failures": None}

        def attempt(step):
            try:
                step()
            except CAUGHT as caught:
                errors.append(f"{type(caught).__name__}: {caught}")

        def remove():
            if guest("seconduser-stop")["removed"] is not True:
                raise RuntimeError("the second account was not removed")
        if report["start"] is not None:
            attempt(lambda: recover(False))
        attempt(remove)
        if report["start"] is not None:
            # Ending the second session must not leave the first one locked.
            attempt(lambda: recover(True))
            try:
                stop = guest("userswitch-stop")
            except CAUGHT as caught:
                stop = {"restored": False, "errors": [f"{type(caught).__name__}: {caught}"], "failures": None}
        errors += stop["errors"]
        report["stop"] = stop | {"restored": stop["restored"] is True and not errors, "errors": errors,
                                 "forced": forced, "after_removal": after_removal}

    try:
        report["fixture"] = guest("seconduser-start")
        report["start"] = guest("userswitch-start")
        drive()
    except CAUGHT as caught:
        report["error"] = f"{type(caught).__name__}: {caught}"
    cleanup()
    save()

    found = [report["error"]] if report["error"] else []
    if report["stop"]["restored"] is not True:
        found.append(f"the guest was not restored: {report['stop']['errors']}")
    found += problems(report)
    if found:
        record(GATE, False, "; ".join(found)[:900])
    else:
        record(GATE, True,
               "with the first session locked behind GDM's login window the whole time, a second account logged in "
               "there with its own password into its own logind session and compositor process; Switch User… from "
               "it locked it, its password was refused for the first user, and the first user's password brought "
               "back the same logind session and compositor process unlocked, leaving the second session locked "
               "(lifecycle/lock-second-user.json)")
    if report["stop"]["restored"] is not True:
        raise RuntimeError(f"the seat was not restored after {GATE}: {report['stop']['errors']}")
