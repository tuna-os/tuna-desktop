"""V-LOCK-KEYRING on the lifecycle boot of both VM images (#366, P-LK-02).

What the login password does to the login keyring, at login and at the lock
screen, with the installed GDM, pam_gnome_keyring.so and gnome-keyring-daemon
and nothing emulated:

- before the gate changes anything, the login collection exists and is
  unlocked in a daemon that was already running, and the module's own record
  from the login session's leader (GDM's session worker) says it unlocked it;
- a collection locked through org.freedesktop.Secret.Service.Lock stays locked
  while the session is, and the password that unlocks the session unlocks it
  again without a prompt: a test item stored before reads back, from the same
  daemon process;
- one wrong password leaves both locked, and the right one then unlocks both.

Why the unlock works (gnome-keyring 51.1 pam/gkr-pam-module.c, GDM 51.1
daemon/gdm-session-worker.c): the module's auth phase sends the password to the
running daemon's socket at $GNOME_KEYRING_CONTROL/control, else at
$XDG_RUNTIME_DIR/keyring/control, and needs no session phase for that. GDM
starts the reauthentication worker with the login worker's PAM environment
(reauthentication_request_new), which has XDG_RUNTIME_DIR from pam_systemd.
"""
import json
import os
import re
import time

GATE = "V-LOCK-KEYRING"
WORKER = "/usr/lib/gdm-session-worker"
DAEMON = "gnome-keyring-daemon"
UNLOCKED = "gkr-pam: unlocked login keyring"
STARTED = "gkr-pam: gnome-keyring-daemon started properly and unlocked keyring"
LOCK_TIMEOUT = 20
# How long both must stay locked, before a password and after the wrong one.
HOLD = 3
MIN_HOLD = 2
UNLOCK_TIMEOUT = 15
RECOVER_TIMEOUT = 20
WAKE_INTERVAL = 1
POLL = 0.3
STEPS = ("before", "keyring-locked", "locked", "unlocked", "keyring-relocked", "relocked", "refused", "restored")
CAUGHT = (OSError, RuntimeError, ValueError, KeyError, TypeError)


def problems(report):
    """What the recorded run fails of the gate; [] when it holds. A missing or
    malformed observation is a failure, never an exception."""
    try:
        return judge(report)
    except (KeyError, TypeError, AttributeError, IndexError) as error:
        return [f"malformed keyring observations: {error!r}"]


def login_problems(start):
    """What the login itself fails: the PAM facts and the keyring it left."""
    if start is None:
        return ["the login keyring was never recorded"]
    for key, shape in (("pam_service", "/.+"), ("pam_service_sha256", "[0-9a-f]{64}"),
                       ("pam_service_owner", r"\S+ \S+"), ("package", r"gnome-keyring \S+")):
        if type(start[key]) is not str or not re.fullmatch(shape, start[key]):
            return [f"the installed PAM facts were not recorded: {key} {start[key]!r}"]
    found = []
    if start["module_installed"] is not True:
        found.append("pam_gnome_keyring.so is not installed")
    lines = start["pam_lines"]
    if not any(line["type"] == "auth" for line in lines):
        found.append(f"the login service's auth stack does not run pam_gnome_keyring.so: {lines}")
    if not any(line["type"] == "session" and "auto_start" in line["arguments"] for line in lines):
        found.append(f"the login service's session stack does not run pam_gnome_keyring.so auto_start: {lines}")
    state = start["state"]
    daemon = state["daemon"]
    if daemon is None:
        return [*found, "no process owned the secrets service after the login"]
    if os.path.basename(daemon["executable"]) != DAEMON or daemon["uid"] != start["session_uid"]:
        found.append(f"the secrets service is not the session user's {DAEMON}: {daemon}")
    if state["exists"] is not True:
        found.append("the login collection does not exist after the login")
    elif state["locked"] is not False:
        found.append("the login collection is locked after the password login")
    if not any(row["message"] in (UNLOCKED, STARTED) and row["pid"] == start["leader"]
               and row["exe"] in (WORKER, None) for row in start["login_records"]):
        found.append("the login's own session worker did not record that pam_gnome_keyring.so unlocked the login "
                     f"keyring: {start['login_records']}")
    return found


def unlocks(rows):
    """How many times GDM's workers recorded an unlocked login keyring."""
    return sum(row["message"] == UNLOCKED and row["exe"] in (WORKER, None) for row in rows)


def judge(report):
    start = report["start"]
    found = login_problems(start)
    if found:
        return found
    steps = {step: [value for value in report["samples"] if value["step"] == step] for step in STEPS}
    missing = [step for step in STEPS if not steps[step]]
    if missing:
        found.append(f"never observed: {', '.join(missing)}")

    def both(step, session, keyring, values):
        if any((value["session"], value["keyring"]["locked"]) != (session, keyring) for value in values):
            found.append(f"{step}: the session and the login keyring were not "
                         f"{'locked' if session else 'unlocked'} and {'locked' if keyring else 'unlocked'}")

    both("before", False, False, steps["before"][-1:])
    for step in ("keyring-locked", "keyring-relocked"):
        both(step, False, True, steps[step][-1:])
    for step in ("locked", "relocked", "refused"):
        both(step, True, True, steps[step])
    for step in ("locked", "refused"):
        if steps[step] and steps[step][-1]["elapsed"] - steps[step][0]["elapsed"] < MIN_HOLD:
            found.append(f"{step}: not watched for {MIN_HOLD} s")
    for step in ("unlocked", "restored"):
        both(step, False, False, steps[step][-1:])

    if any(value["keyring"]["daemon"] != start["state"]["daemon"] for value in report["samples"]):
        found.append("the same daemon process did not serve the keyring throughout")
    if report["stored"] != {"stored": True, "prompt": False}:
        found.append(f"the test item was not stored without a prompt: {report['stored']}")
    if [row["prompt"] for row in report["locks"]] != [False, False]:
        found.append(f"the login keyring was not locked twice without a prompt: {report['locks']}")
    if report["reads"] != [True, True]:
        found.append(f"the test item did not read back after both unlocks: {report['reads']}")
    if report["refused"] is not True:
        found.append("PAM did not refuse the wrong password")
    first, wrong, second = (unlocks(report["records"].get(step, [])) for step in ("unlocked", "refused", "restored"))
    if not 0 < first == wrong < second:
        found.append("pam_gnome_keyring.so did not record an unlock for each right password and none for the wrong "
                     f"one: {first}, {wrong}, {second}")
    typed = [row["sent"] for row in report["inputs"] if "password" in row["sent"]]
    if typed != ["password", "wrong password", "password"]:
        found.append(f"the passwords were not typed exactly once each: {typed}")
    stop = report["stop"]
    if stop is None or stop["restored"] is not True:
        found.append(f"the guest was not restored: {(stop or {}).get('errors')}")
    elif stop["forced_unlock"] is not False:
        found.append("only the cleanup unlocked the login keyring")
    elif stop["failures"] != start["failures"]:
        found.append(f"failed passwords are still counted: {stop['failures']}, not {start['failures']}")
    return found


def run(qmp, agent, evidence, record, serial_mark, lock_password, password_unlock):
    """Drive and record the gate, then leave the session and the login keyring
    unlocked and the test item deleted. Raises only when that cleanup fails.

    `serial_mark()` is the serial journal's current end;
    `lock_password(text, raise_curtain=, mark=)` types a password into an open
    question of a conversation begun after `mark` and returns the request it
    answered, or None, and whether PAM refused it; `password_unlock()` types
    the password from the clock.
    """
    report = {"start": None, "samples": [], "inputs": [], "stored": None, "locks": [], "reads": [], "refused": None,
              "records": {}, "stop": None, "error": None, "recovery": []}
    begun, marks = time.monotonic(), []

    def save():
        with open(os.path.join(evidence, "lock-keyring.json"), "w") as stream:
            json.dump(report, stream, indent=2)

    def guest(action):
        result = agent.run(action)
        if "fixture_error" in result:
            raise RuntimeError(f"{action}: {result['fixture_error']}")
        return result

    def observe(step):
        value = {"step": step, "elapsed": round(time.monotonic() - begun, 2),
                 "session": agent.run("inventory")["state"]["locked"], "keyring": guest("keyring-state")}
        report["samples"].append(value)
        return value

    def until(step, predicate, timeout):
        started = time.monotonic()
        while True:
            value = observe(step)
            if predicate(value):
                return True
            if time.monotonic() - started >= timeout:
                return False
            time.sleep(POLL)

    def hold(step):
        first = observe(step)["elapsed"]
        until(step, lambda value: value["elapsed"] - first >= HOLD, HOLD * 3)

    def lock_both(keyring_step, lock_step):
        report["locks"].append(guest("keyring-lock"))
        if observe(keyring_step)["keyring"]["locked"] is not True:
            raise RuntimeError("the login keyring did not lock")
        marks.append(serial_mark())
        report["inputs"].append({"step": lock_step, "sent": "super-l"})
        qmp.keys("meta_l", "l")
        if not until("locking", lambda value: value["session"] is True, LOCK_TIMEOUT):
            raise RuntimeError("Super+L did not lock the session")

    def password(step, text, **how):
        report["inputs"].append({"step": step, "sent": text})
        request, refused = lock_password("tuna" if text == "password" else "wrongpass", **how)
        if request is None:
            raise RuntimeError(f"{step}: the lock never asked for the password")
        return refused

    def opened(step):
        """The password unlocked both, and the test item is readable again."""
        if not until(step, lambda value: value["session"] is False and value["keyring"]["locked"] is False,
                     UNLOCK_TIMEOUT):
            raise RuntimeError(f"{step}: the password did not unlock both the session and the login keyring")
        report["reads"].append(guest("keyring-read")["matches"])
        report["records"][step] = guest("keyring-records")["records"]

    def drive():
        observe("before")
        report["stored"] = guest("keyring-store")
        lock_both("keyring-locked", "locked")
        hold("locked")
        password("unlocked", "password", raise_curtain=True)
        opened("unlocked")

        lock_both("keyring-relocked", "relocked")
        observe("relocked")
        report["refused"] = password("refused", "wrong password", raise_curtain=True)
        # The next question comes after the refusal; only it takes a password.
        marks.append(serial_mark())
        hold("refused")
        report["records"]["refused"] = guest("keyring-records")["records"]
        password("restored", "password", mark=marks[-1])
        opened("restored")

    def recover():
        """Leave the session unlocked, lit and without a keyring prompt, by
        password if it is locked."""
        ways = [("question", lambda: lock_password("tuna", mark=marks[-1])[0])] if marks else []
        ways.append(("clock", password_unlock))
        deadline, tried, pressed = time.monotonic() + RECOVER_TIMEOUT, None, None
        while True:
            now, state = time.monotonic(), agent.run("inventory").get("state") or {}
            row = {"locked": state.get("locked"), "power_save_mode": state.get("power_save_mode"),
                   "prompt": agent.run("keyring-state").get("prompt"), "sent": None}
            report["recovery"].append(row)
            if row["locked"] is False and row["power_save_mode"] in (0, None) and not row["prompt"]:
                return
            if row["locked"] is True and ways and (tried is None or now - tried >= RECOVER_TIMEOUT / 2):
                row["sent"], way = ways.pop(0)
                answered = way()
                # No question was open: the clock's way need not wait.
                tried = None if row["sent"] == "question" and answered is None else time.monotonic()
                deadline = time.monotonic() + RECOVER_TIMEOUT
            elif now >= deadline:
                raise RuntimeError(f"the session did not come back unlocked and lit after {GATE}: {row}")
            elif row["locked"] is False and (pressed is None or now - pressed >= WAKE_INTERVAL):
                # Escape dismisses a prompt some client's request opened while
                # the keyring was locked; it answers nothing.
                row["sent"], pressed = "esc" if row["prompt"] else "ctrl", now
                qmp.keys(row["sent"])
            time.sleep(POLL)

    try:
        report["start"] = guest("keyring-start")
        # A login that left no unlocked keyring is the finding; nothing after
        # it could be proven, and nothing is changed.
        if not login_problems(report["start"]):
            drive()
    except CAUGHT as caught:
        report["error"] = f"{type(caught).__name__}: {caught}"
    # Whatever the verdict, the tour goes on from an unlocked session. That
    # comes first: its password is what unlocks the keyring.
    unrecovered = None
    try:
        recover()
    except CAUGHT as caught:
        unrecovered = f"{type(caught).__name__}: {caught}"
    try:
        report["stop"] = guest("keyring-stop")
    except CAUGHT as caught:
        report["stop"] = {"restored": False, "errors": [f"{type(caught).__name__}: {caught}"]}
    save()

    found = [text for text in (report["error"], unrecovered) if text] + problems(report)
    if found:
        record(GATE, False, "; ".join(found)[:900])
    else:
        start = report["start"]
        record(GATE, True,
               f"{start['pam_service']} of {start['pam_service_owner']} runs pam_gnome_keyring.so "
               f"({start['package']}): GDM's password login left the login keyring unlocked; locked over D-Bus, it "
               "stayed locked with the session, and the password typed once at the lock screen unlocked both without "
               "a prompt, the same daemon returning the test item; a wrong password left both locked "
               "(lifecycle/lock-keyring.json)")
    if unrecovered:
        raise RuntimeError(unrecovered)
    if report["stop"].get("restored") is not True:
        raise RuntimeError(f"the login keyring was not restored: {report['stop'].get('errors')}")
