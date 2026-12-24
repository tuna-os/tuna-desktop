"""V-LOCK-USER-SWITCH on the lifecycle boot of both VM images (#366, P-LK-02).

Switch User… and back, with the installed GDM, its PAM stack and Tuna's login
screen, nothing emulated:

- choosing Switch User… in the power menu by real input locks the session,
  which stays locked (logind LockedHint and the compositor's lock) while GDM's
  login window is the active session on seat0;
- choosing the same user there asks for the password over GDM's
  re-authentication channel; one wrong password leaves the session locked;
- the right one brings back the same logind session and compositor process,
  unlocked, and the user never has a second session.

A second account exists only for the gate, so that the row shows.
"""
import json
import os
import time

GATE = "V-LOCK-USER-SWITCH"
USER = "tuna-test"
ROW = "Switch User…"
SWITCH_TIMEOUT = 60
GREETER_TIMEOUT = 60
ASK_TIMEOUT = 30
RETURN_TIMEOUT = 30
# How long the session must stay locked behind the login window, before a
# password and after the wrong one.
HOLD = 3
MIN_HOLD = 2
RECOVER_TIMEOUT = 40
POLL = 0.5
# Between keys on the login screen.
KEY_GAP = 0.5
STEPS = ("before", "switched", "prompt", "refused", "returned")
AWAY = ("switched", "prompt", "refused")
# The polls between choosing the row and the first sample that is both locked
# and at the login window carry the step "switching": the lock may not show yet,
# but the login window must never be active without it.
EXPOSED = "GDM's login window was active while the first session was not locked"
CAUGHT = (OSError, RuntimeError, ValueError, KeyError, TypeError, IndexError)


def locked(value, identity):
    """Both logind and the compositor hold the first session locked."""
    hints = [row["locked_hint"] for row in value["sessions"] if row["id"] == identity]
    return value["locked"] is True and hints == ["yes"]


def at_login_window(value):
    seat = value["seat_active"]
    return (seat["class"], seat["service"]) == ("greeter", "gdm-launch-environment")


def exposed(value, identity):
    return at_login_window(value) and not locked(value, identity)


def back(value, identity):
    """The first session is the seat's active one and unlocked."""
    rows = [row for row in value["sessions"] if row["id"] == identity]
    return (value["seat_active"]["id"] == identity and value["locked"] is False
            and [(row["active"], row["locked_hint"]) for row in rows] == [(True, "no")])


def problems(report):
    """What the recorded run fails of the gate; [] when it holds. A missing or
    malformed observation is a failure, never an exception."""
    try:
        return judge(report)
    except (KeyError, TypeError, AttributeError, IndexError) as error:
        return [f"malformed user-switch observations: {error!r}"]


def judge(report):
    start = report["start"]
    if start is None:
        return ["the session was never recorded"]
    if len(start["sessions"]) != 1 or len(start["compositors"]) != 1:
        return [f"not one session and one compositor before the switch: {start['sessions']}, {start['compositors']}"]
    identity = start["sessions"][0]["id"]
    found = []
    if not back(start, identity):
        found.append("the session was not active and unlocked before the switch")
    if report["fixture"]["has_multiple_users"] is not True:
        found.append("there was no second account to switch to")
    steps = {step: [value for value in report["samples"] if value["step"] == step] for step in STEPS}
    missing = [step for step in STEPS if not steps[step]]
    if missing:
        return [*found, f"never observed: {', '.join(missing)}"]
    if any([row["id"] for row in value["sessions"]] != [identity] for value in report["samples"]):
        found.append("the user did not keep exactly one session")
    if any(value["compositors"] != start["compositors"] for value in report["samples"]):
        found.append("the same compositor process did not serve the session throughout")
    switching = [value for value in report["samples"] if value["step"] == "switching"]
    if any(exposed(value, identity) for value in switching):
        found.append(EXPOSED)
    for step in AWAY:
        if not all(locked(value, identity) for value in steps[step]):
            found.append(f"{step}: the first session did not stay locked")
    for step, values in [("switching", switching), *((step, steps[step]) for step in AWAY)]:
        if any(value["greeter"]["reauthenticated"] for value in values):
            found.append(f"{step}: GDM's login window verified the user before the right password")
    for step in ("switched", "refused"):
        if steps[step][-1]["elapsed"] - steps[step][0]["elapsed"] < MIN_HOLD:
            found.append(f"{step}: not watched for {MIN_HOLD} s")
    if not at_login_window(steps["switched"][-1]):
        found.append("GDM's login window was not the active session on seat0")
    prompt = steps["prompt"][-1]["greeter"]
    if (prompt["page_user"], prompt["channel"]) != (USER, "reauthentication"):
        found.append(f"GDM's login window did not ask {USER} over its re-authentication channel: {prompt}")
    if not steps["refused"][-1]["failures"] > start["failures"]:
        found.append("PAM did not refuse the wrong password")
    returned = steps["returned"][-1]
    if not back(returned, identity):
        found.append("the right password did not bring back the first session unlocked")
    if not returned["greeter"]["reauthenticated"]:
        found.append("GDM's login window never verified the password")
    sent = [row["sent"] for row in report["inputs"]]
    if sent != [ROW, "wrong password", "password"]:
        found.append(f"Switch User… and each password were not entered exactly once: {sent}")
    stop = report["stop"]
    if stop is None or stop["restored"] is not True:
        found.append(f"the guest was not restored: {(stop or {}).get('errors')}")
    elif stop["forced"]:
        found.append(f"only the cleanup brought the session back: {stop['forced']}")
    elif stop["failures"] > start["failures"]:
        found.append(f"failed passwords are still counted: {stop['failures']}, not {start['failures']}")
    return found


def run(qmp, agent, evidence, record, switch_user, password_unlock):
    """Drive and record the gate, then leave the first session active and
    unlocked and the second account removed. Raises only when that cleanup
    fails.

    `switch_user()` chooses Switch User… in the power menu by physical keys;
    `password_unlock()` types the password at this session's lock screen.
    """
    report = {"fixture": None, "start": None, "samples": [], "inputs": [], "stop": None, "error": None,
              "recovery": []}
    begun, forced = time.monotonic(), []

    def save():
        with open(os.path.join(evidence, "lock-user-switch.json"), "w") as stream:
            json.dump(report, stream, indent=2)

    def guest(action, *arguments):
        result = agent.run(action, *arguments, timeout=60)
        if "fixture_error" in result:
            raise RuntimeError(f"{action}: {result['fixture_error']}")
        return result

    def observe(step):
        value = {"step": step, "elapsed": round(time.monotonic() - begun, 2), **guest("userswitch-observe")}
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
                                   f"login window {value['greeter']}")
            time.sleep(POLL)

    def hold(step, identity):
        first = observe(step)
        while observe(step)["elapsed"] - first["elapsed"] < HOLD:
            time.sleep(POLL)
        if not all(locked(value, identity) for value in report["samples"] if value["step"] == step):
            raise RuntimeError(f"{step}: the first session did not stay locked")

    def press(key):
        qmp.keys(key)
        time.sleep(KEY_GAP)

    def password(label, text):
        report["inputs"].append({"sent": label})
        qmp.type_text(text)
        qmp.keys("ret")

    def asked(value):
        greeter = value["greeter"]
        return greeter["page_user"] == USER and greeter["questions"] > greeter["answers"]

    def drive():
        start = report["start"]
        identity = start["sessions"][0]["id"]
        observe("before")
        report["inputs"].append({"sent": ROW})
        switch_user()

        def switched(value):
            if exposed(value, identity):
                raise RuntimeError(EXPOSED)
            return at_login_window(value)
        until("switching", switched, SWITCH_TIMEOUT,
              "Switch User… did not leave the session locked behind GDM's login window")
        hold("switched", identity)

        users = until("prompt", lambda value: value["greeter"]["page"] == "users"
                      and USER in value["greeter"]["users"], GREETER_TIMEOUT,
                      "GDM's login window never listed the users")["greeter"]["users"]
        # The list opens with its first row focused.
        for _ in range(users.index(USER)):
            press("down")
        press("ret")
        value = until("prompt", asked, ASK_TIMEOUT, "GDM's login window never asked for the password")
        if value["greeter"]["channel"] != "reauthentication":
            raise RuntimeError(f"GDM's login window did not use its re-authentication channel: {value['greeter']}")

        password("wrong password", "wrongpass")
        until("refused", lambda value: value["failures"] > start["failures"] and asked(value), ASK_TIMEOUT,
              "PAM did not refuse the wrong password and ask again")
        hold("refused", identity)

        password("password", "tuna")
        # The login window's own trace of the verification can trail the unlock.
        until("returned", lambda value: back(value, identity) and value["greeter"]["reauthenticated"],
              RETURN_TIMEOUT,
              "the right password did not bring back the first session unlocked")

    def recover():
        """The first session active, unlocked and lit, whatever happened:
        logind activates it, the lock screen takes the password, and only then
        logind unlocks it. A failed run may have left a shell menu open;
        Escape closes it, so that it does not hold the keyboard for the later
        gates."""
        identity = report["start"]["sessions"][0]["id"]
        ways = ["password", "unlock"]
        deadline, tried = time.monotonic() + RECOVER_TIMEOUT, None
        while True:
            now, value = time.monotonic(), guest("userswitch-observe")
            seat, dark = value["seat_active"]["id"], value["power_save_mode"] not in (0, None)
            report["recovery"].append({"seat": seat, "locked": value["locked"], "dark": dark})
            if seat == identity and value["locked"] is False and not dark:
                if report["error"]:
                    press("esc")
                return
            if now >= deadline:
                raise RuntimeError(f"the session did not come back after {GATE}: {report['recovery'][-1]}")
            if seat != identity:
                if "activate" not in forced:
                    forced.append("activate")
                guest("userswitch-activate")
                time.sleep(POLL)
            elif value["locked"] and ways and (tried is None or now - tried >= RECOVER_TIMEOUT / 4):
                tried = now
                if ways.pop(0) == "password":
                    password_unlock()
                else:
                    forced.append("unlock")
                    guest("unlock-session")
            elif dark:
                qmp.keys("ctrl")
            time.sleep(POLL)

    def cleanup():
        errors, unrecovered = [], None
        stop = {"restored": True, "errors": [], "failures": None}
        if report["start"] is not None:
            try:
                recover()
            except CAUGHT as caught:
                unrecovered = f"{type(caught).__name__}: {caught}"
                errors.append(unrecovered)
            try:
                stop = guest("userswitch-stop")
            except CAUGHT as caught:
                stop = {"restored": False, "errors": [f"{type(caught).__name__}: {caught}"], "failures": None}
        errors += stop["errors"]
        try:
            if guest("gates-switch-user-fixture", "stop")["exists"] is not False:
                errors.append("the second account was not removed")
        except CAUGHT as caught:
            errors.append(f"the second account was not removed: {type(caught).__name__}: {caught}")
        report["stop"] = stop | {"restored": stop["restored"] is True and not errors, "errors": errors,
                                 "forced": forced}

    try:
        report["fixture"] = guest("gates-switch-user-fixture", "start")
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
               "Switch User… from the power menu by physical keys locked the session, which stayed locked behind "
               "GDM's login window on seat0; there the same user's password was asked over GDM's "
               "re-authentication channel, a wrong one left the session locked, and the right one brought back the "
               "same logind session and compositor process unlocked, with no second session "
               "(lifecycle/lock-user-switch.json)")
    if report["stop"]["restored"] is not True:
        raise RuntimeError(f"the seat was not restored after {GATE}: {report['stop']['errors']}")
