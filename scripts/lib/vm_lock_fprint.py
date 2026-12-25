"""V-LOCK-FPRINT on the marlin-vm lifecycle boot (#366, P-LK-02).

Fingerprint unlock through the installed stack: the lock screen opens GDM's
reauthentication channel, GDM's root session worker runs the `gdm-fingerprint`
PAM service of the GDM package installed in the VM, and the real
pam_fprintd.so claims a reader on the guest's system bus. In marlin-vm that GDM
is the pinned native candidate (51.1.1), not the one the image shipped, so the
evidence records the service file's owner and sha256. Only fprintd and the
reader behind it are emulated (ADR 0008 item 5):
scripts/lib/tuna-fprintd-mock.py owns net.reactivated.Fprint while
fprintd.service is stopped and runtime-masked, and a root-only socket drives
its finger.

- locked by Super+L, the curtain lifted by Escape alone: the reader is claimed
  and verifying, and the claimant is GDM's session worker with pam_fprintd.so
  mapped, neither the compositor (which only asks for a reader and prints) nor
  Tuna's private PAM helper;
- a finger that does not match: the session stays locked and the same
  pam_fprintd begins another verification;
- a finger that matches: the session unlocks and the claim is released, with
  no password typed;
- fprintd vanishes mid-scan (the mock leaves the bus while fprintd.service
  stays masked, so nothing takes its place): the session stays locked in the
  same compositor and lock screen processes, and the password unlocks. Once
  the mock is back the next lock verifies again and a finger unlocks. This
  stands for a vanished fprintd service, not a USB reader unplugged;
- as many fingers that do not match as the installed pam_fprintd's max-tries:
  the session stays locked, the reader is released and nothing claims it again
  in that lock, a matching finger sent then does not unlock, and the password
  unlocks. The next lock offers fingerprint again and a finger unlocks it;
- the control, with no enrolled prints: the compositor asks for the prints,
  nothing claims the reader, and the password still unlocks.

The login keyring is read (guest `keyring-state`, which never starts the
daemon) before the first lock, locked before the first matching finger and
after that unlock: locking the screen leaves it unlocked, the same daemon
serves it, and no keyring prompt follows the unlock.

Then a keyring locked before a fingerprint unlock. After the password unlock
that follows the last try, the guest locks it over the secrets service
(`keyring-lock`, no prompt), the screen is locked and a finger unlocks: the
session is unlocked and, for at least the hold, the keyring stays locked in the
same daemon with no prompt and no password typed. A finger gives
pam_gnome_keyring no password, and none is guessed or reused for it. The later
password unlock without prints reopens it. A keyring still locked when the gate
ends is reopened with the fixture password, which fails the gate, and a failure
to reopen it stops the tour.

fprintd's own D-Bus policy and the installed PAM files are left alone. The mock
is stopped and fprintd.service unmasked on every path, and a keyring the gate
locked is left open.
"""
import json
import os
import re
import time

GATE = "V-LOCK-FPRINT"
WORKER = "gdm-session-worker"
LOCK_TIMEOUT = 20
# The curtain, the compositor's probe, GDM's worker and pam_fprintd's claim.
CLAIM_TIMEOUT = 20
# How long the session must stay locked after a finger that does not match,
# and the reader unclaimed without prints.
HOLD = 3
MIN_HOLD = 2
RESTART_TIMEOUT = 10
UNLOCK_TIMEOUT = 15
RECOVER_TIMEOUT = 20
WAKE_INTERVAL = 1
POLL = 0.3
# Stopping and masking fprintd.service, the mock's start and its bus name.
ACTION_TIMEOUT = 90
STEPS = ("before", "claimed", "no-match", "match", "vanish-claimed", "vanished", "vanish-password",
         "return-claimed", "return-match", "max-claimed", "released", "exhausted", "exhausted-match",
         "exhausted-password", "again-claimed", "again-match", "no-prints-before", "no-prints", "password")
# pam_fprintd released the reader after its last try and nothing took it again.
EXHAUSTED_STEPS = ("exhausted", "exhausted-match", "exhausted-password")
NOT_VERIFYING = "net.reactivated.Fprint.Test.Error.NotVerifying"
KEYRING_STEPS = ("before", "locked", "unlocked")
# The keyring the gate locks itself: locked, kept so through a fingerprint
# unlock, then reopened by a password.
RELOCK_STEPS = ("relock", "kept", "reopened")
# Observed while the mock is off the bus, so without a reader.
GONE_STEPS = ("vanished", "vanish-password")
CAUGHT = (OSError, RuntimeError, ValueError, KeyError, TypeError)


def sample(value, step, elapsed):
    """One guest observation, narrowed to the lock, the reader and the
    compositor and lock screen processes."""
    if step in GONE_STEPS:
        return {"step": step, "elapsed": round(elapsed, 2)} | {
            key: value[key] for key in ("locked", "masked", "bus_owner", "processes")}
    state = value["state"]
    return {"step": step, "elapsed": round(elapsed, 2), "locked": value["locked"],
            "claimed": state["claimed"], "verifying": state["action"] == "verify" and not state["verify_done"],
            "claims": state["counts"].get("Claim", 0), "verify_starts": state["counts"].get("VerifyStart", 0),
            "print_queries": state["counts"].get("ListEnrolledFingers", 0),
            "enrolled": bool(state["enrolled"]), "claimant": value["claimant"], "processes": value["processes"]}


def by_worker(claimant):
    """GDM's root session worker holds the reader, through pam_fprintd."""
    return (claimant is not None and claimant["uid"] == 0
            and os.path.basename(claimant["exe"]) == WORKER and claimant["pam_fprintd"] is True)


def problems(report):
    """What the recorded run fails of the gate; [] when it holds. A missing or
    malformed observation is a failure, never an exception."""
    try:
        return judge(report)
    except (KeyError, TypeError, AttributeError, IndexError) as error:
        return [f"malformed fingerprint observations: {error!r}"]


def judge(report):
    if report["start"] is None:
        return ["the fprintd mock never started in the guest"]
    if not (report["start"]["pam_service"] and report["start"]["package"]
            and type(report["start"]["shipped"]) is bool):
        return [f"the installed fingerprint stack was not recorded: {report['start']}"]
    for key, shape in (("pam_service_sha256", "[0-9a-f]{64}"), ("pam_service_owner", r"\S+ \S+")):
        value = report["start"][key]
        if type(value) is not str or not re.fullmatch(shape, value):
            return [f"the installed PAM service file was not recorded: {key} {value!r}"]
    steps = {step: [value for value in report["samples"] if value["step"] == step] for step in STEPS}
    missing = [step for step in STEPS if not steps[step]]
    found = [f"never observed: {', '.join(missing)}"] if missing else []
    last = {step: values[-1] for step, values in steps.items() if values}

    def held(step):
        return steps[step][-1]["elapsed"] - steps[step][0]["elapsed"] >= MIN_HOLD

    if "before" in last and (last["before"]["claimed"] is not False or last["before"]["claims"] != 0
                             or last["before"]["locked"] is not False or last["before"]["enrolled"] is not True):
        found.append(f"the gate did not begin unlocked with an enrolled, unclaimed reader: {last['before']}")
    if "claimed" in last:
        claimed = last["claimed"]
        if claimed["locked"] is not True or claimed["claimed"] is not True or claimed["verifying"] is not True:
            found.append("no verification was waiting for a finger on the locked session")
        if not by_worker(claimed["claimant"]):
            found.append("the reader was not claimed by GDM's root session worker with pam_fprintd.so mapped: "
                         f"{claimed['claimant']}")
        if "no-match" in last:
            refused = last["no-match"]
            if not held("no-match") or any(value["locked"] is not True for value in steps["no-match"]):
                found.append(f"the session did not stay locked for {MIN_HOLD} s after a finger that does not match")
            if (refused["verifying"] is not True or refused["verify_starts"] <= claimed["verify_starts"]
                    or not by_worker(refused["claimant"])
                    or refused["claimant"]["pid"] != claimed["claimant"]["pid"]):
                found.append("the same pam_fprintd did not begin another verification after the finger "
                             "that does not match")
    if "match" in last:
        if last["match"]["locked"] is not False:
            found.append(f"a finger that matches did not unlock the session within {UNLOCK_TIMEOUT} s")
        if last["match"]["claimed"] is not False:
            found.append("the reader was still claimed after the finger that matches")
    if "vanish-claimed" in last:
        scan = last["vanish-claimed"]
        if (scan["locked"] is not True or scan["claimed"] is not True or scan["verifying"] is not True
                or not by_worker(scan["claimant"])):
            found.append(f"GDM's worker was not scanning when fprintd vanished: {scan}")
    if "vanished" in last and (not held("vanished")
                               or any(value["locked"] is not True for value in steps["vanished"])):
        found.append(f"the session did not stay locked after fprintd vanished for {MIN_HOLD} s")
    if any(value["masked"] is not True or value["bus_owner"] is not None
           for step in GONE_STEPS for value in steps[step]):
        found.append("fprintd was not kept off the bus while it was meant to be gone")
    if "vanish-password" in last and last["vanish-password"]["locked"] is not False:
        found.append("the password did not unlock the session after fprintd vanished")
    if "return-claimed" in last:
        again = last["return-claimed"]
        if (again["locked"] is not True or again["claimed"] is not True or again["verifying"] is not True
                or not by_worker(again["claimant"])):
            found.append(f"no new verification began once fprintd returned: {again}")
    if "return-match" in last and (last["return-match"]["locked"] is not False
                                   or last["return-match"]["claimed"] is not False):
        found.append("a finger that matches did not unlock the session after fprintd returned "
                     "and release the reader")
    found += exhaustion_problems(report, steps, last, held)
    found += keyring_problems(report)
    found += locked_keyring_problems(report)
    if "before" in last:
        # A helper may come and go; none of the first processes may be replaced.
        first = last["before"]["processes"]
        if not all(first[name] and all(set(first[name]) <= set(value["processes"][name])
                                       for values in steps.values() for value in values)
                   for name in ("compositor", "shell")):
            found.append("the compositor and lock screen did not stay the same process")
    if "no-prints-before" in last and "no-prints" in last:
        before, after = last["no-prints-before"], last["no-prints"]
        if before["enrolled"] is not False or after["print_queries"] <= before["print_queries"]:
            found.append("the lock never asked for the prints of a user without any")
        if not held("no-prints") or any(value["locked"] is not True for value in steps["no-prints"]):
            found.append("the session did not stay locked without enrolled prints")
        if any(value["claims"] != before["claims"] or value["claimed"] is not False
               for value in steps["no-prints"] + steps["password"]):
            found.append("the reader was claimed without enrolled prints")
    if "password" in last and last["password"]["locked"] is not False:
        found.append("the password did not unlock the session without enrolled prints")
    if [row["step"] for row in report["inputs"] if row["sent"] == "password"] != [
            "vanish-password", "exhausted-password", "password"]:
        found.append(f"a password was typed outside its three unlocks: {report['inputs']}")
    if report["stop"] is None or report["stop"]["restored"] is not True:
        found.append(f"the guest was not restored: {(report['stop'] or {}).get('errors')}")
    return found


def keyring_problems(report):
    """What the login keyring around the first fingerprint unlock fails of the gate."""
    rows = {step: [row for row in report["keyring"] if row["step"] == step] for step in KEYRING_STEPS}
    missing = [step for step in KEYRING_STEPS if not rows[step]]
    if missing:
        return [f"login keyring never observed: {', '.join(missing)}"]
    states = [row["keyring"] for step in KEYRING_STEPS for row in rows[step]]
    daemons = [state["daemon"] for state in states]
    if None in daemons:
        return ["no process owned the secrets service around the fingerprint unlock"]
    if any(type(daemon[key]) is not int for daemon in daemons for key in ("pid", "start_ticks")):
        return [f"malformed keyring observations: the secrets daemon {daemons}"]
    found = []
    if any(state["exists"] is not True for state in states):
        found.append("the login collection did not exist around the fingerprint unlock")
    elif any(state["locked"] is not False for state in states):
        found.append(f"the login keyring was locked around the fingerprint unlock: "
                     f"{[(step, row['keyring']['locked']) for step in KEYRING_STEPS for row in rows[step]]}")
    if len({(daemon["pid"], daemon["start_ticks"]) for daemon in daemons}) != 1:
        found.append(f"the same secrets daemon did not serve the keyring around the fingerprint unlock: {daemons}")
    if any(row["keyring"]["prompt"] is not False for row in rows["unlocked"]):
        found.append("a keyring prompt was shown after the fingerprint unlock")
    if rows["unlocked"][-1]["elapsed"] - rows["unlocked"][0]["elapsed"] < MIN_HOLD:
        found.append(f"the login keyring was not watched for {MIN_HOLD} s after the fingerprint unlock")
    return found


def locked_keyring_problems(report):
    """What the keyring locked before a fingerprint unlock fails of the gate."""
    rows = {step: [row for row in report["keyring"] if row["step"] == step] for step in RELOCK_STEPS}
    missing = [step for step in RELOCK_STEPS if not rows[step]]
    if missing:
        return [f"locked keyring never observed: {', '.join(missing)}"]
    found = []
    reopen, lock = report["reopen"], report["keyring_lock"]
    if reopen is None or reopen["restored"] is not True:
        found.append(f"the login keyring the gate locked was not left open: {reopen}")
    elif reopen["forced"] is not False:
        found.append("only the cleanup reopened the login keyring")
    if lock["prompt"] is not False or rows["relock"][-1]["keyring"]["locked"] is not True:
        found.append(f"the login keyring did not lock without a prompt: {lock}")
    states = [row["keyring"] for step in RELOCK_STEPS for row in rows[step]]
    earlier = [row["keyring"]["daemon"] for row in report["keyring"] if row["step"] in KEYRING_STEPS]
    daemons = [state["daemon"] for state in states]
    if None in daemons or any(daemon is None or (daemon["pid"], daemon["start_ticks"])
                              != (earlier[0]["pid"], earlier[0]["start_ticks"]) for daemon in daemons + earlier[:1]):
        found.append(f"the same secrets daemon did not serve the locked keyring: {daemons}")
    if any(row["session"] is not False for row in rows["kept"]):
        found.append("the session did not stay unlocked after the fingerprint unlock with the keyring locked")
    if any(row["keyring"]["exists"] is not True or row["keyring"]["locked"] is not True for row in rows["kept"]):
        found.append("the login keyring did not stay locked through the fingerprint unlock")
    if any(row["keyring"]["prompt"] is not False for row in rows["relock"] + rows["kept"]):
        found.append("a keyring prompt was shown with the keyring locked")
    if rows["kept"][-1]["elapsed"] - rows["kept"][0]["elapsed"] < MIN_HOLD:
        found.append(f"the locked keyring was not watched for {MIN_HOLD} s after the fingerprint unlock")
    sent = [row["sent"] for row in report["inputs"]]
    if sent.count("keyring-lock") != 1 or sent.count("keyring-held") != 1:
        found.append(f"the locked keyring's window was not recorded: {report['inputs']}")
    elif "password" in sent[sent.index("keyring-lock"):sent.index("keyring-held")]:
        found.append("a password was typed with the keyring locked")
    if rows["reopened"][-1]["keyring"]["locked"] is not False:
        found.append("the password did not reopen the login keyring")
    return found


def exhaustion_problems(report, steps, last, held):
    """What the fingers that ran out of tries fail of the gate."""
    tries = report["start"].get("max_tries")
    if type(tries) is not int or tries < 1:
        return [f"the installed pam_fprintd's max-tries is unknown: {tries!r}"]
    found = []
    fingers = [row for row in report["inputs"] if row["step"] == "max-finger"]
    if len(fingers) != tries or any(row["sent"] != "verify-no-match" for row in fingers):
        found.append(f"pam_fprintd's {tries} tries did not get as many fingers that do not match: {fingers}")
    late = [row for row in report["inputs"] if row["step"] == "exhausted-match"]
    if [(row["sent"], row["accepted"]) for row in late] != [("verify-match", False)]:
        found.append(f"no matching finger was tried, and refused, after the last one: {late}")
    if "max-claimed" not in last:
        return found
    first = last["max-claimed"]
    if (first["locked"] is not True or first["claimed"] is not True or first["verifying"] is not True
            or not by_worker(first["claimant"])):
        return found + [f"GDM's worker was not scanning before the fingers ran out: {first}"]
    retries = [value for value in report["samples"] if value["step"] == "max-retry"]
    if any(value["locked"] is not True or (value["claimed"] and value["claimant"] is not None
           and value["claimant"]["pid"] != first["claimant"]["pid"]) for value in retries):
        found.append("the session did not stay locked in one pam_fprintd conversation while it had tries left")
    if "released" in last and (last["released"]["claimed"] is not False
                               or last["released"]["verifying"] is not False):
        found.append(f"the reader was not released after {tries} fingers that do not match")
    if any(value["locked"] is not True for step in ("released", "exhausted", "exhausted-match")
           for value in steps[step]) or any(step in last and not held(step)
                                            for step in ("exhausted", "exhausted-match")):
        found.append(f"the session did not stay locked after the last finger that does not match for {MIN_HOLD} s")
    if any(value["claimed"] is not False or value["verifying"] is not False or value["claims"] != first["claims"]
           or value["verify_starts"] != first["verify_starts"] + tries - 1
           for step in EXHAUSTED_STEPS for value in steps[step]):
        found.append("the reader was claimed or verified again after the last finger that does not match")
    if "exhausted-password" in last and last["exhausted-password"]["locked"] is not False:
        found.append("the password did not unlock the session after the last finger that does not match")
    if "again-claimed" in last and "again-match" in last:
        again, matched = last["again-claimed"], last["again-match"]
        if (again["locked"] is not True or again["claimed"] is not True or again["verifying"] is not True
                or again["claims"] <= first["claims"] or not by_worker(again["claimant"])
                or matched["locked"] is not False or matched["claimed"] is not False):
            found.append("the next lock did not offer fingerprint again and unlock with a finger")
    return found


def run(qmp, agent, evidence, record, serial_mark, answer_password, password_unlock):
    """Drive and record V-LOCK-FPRINT, then leave fprintd as it was and the
    session unlocked. Raises only when that cleanup fails.

    `serial_mark()` is the serial journal's current end; `answer_password(mark)`
    answers the open password question of a conversation begun after `mark`, and
    returns the request it answered or None; `password_unlock()` types the
    password from the clock.
    """
    report = {"start": None, "samples": [], "keyring": [], "inputs": [], "keyring_lock": None, "reopen": None,
              "log": None, "stop": None, "error": None, "recovery": []}
    begun, marks = time.monotonic(), []

    def save():
        with open(os.path.join(evidence, "lock-fprint.json"), "w") as stream:
            json.dump(report, stream, indent=2)

    def guest(action, *arguments, timeout=30):
        result = agent.run(action, *arguments, timeout=timeout)
        if "fixture_error" in result:
            raise RuntimeError(f"{action}: {result['fixture_error']}")
        return result

    def observe(step):
        action = "fprint-gone" if step in GONE_STEPS else "fprint-state"
        value = sample(guest(action), step, time.monotonic() - begun)
        report["samples"].append(value)
        return value

    def until(step, predicate, timeout, hold=0):
        """Sample `step` until `predicate`, and for at least `hold` seconds."""
        started, first = time.monotonic(), None
        while True:
            value = observe(step)
            first = value["elapsed"] if first is None else first
            if ((predicate(value) and value["elapsed"] - first >= hold)
                    or time.monotonic() - started >= timeout):
                return predicate(value)
            time.sleep(POLL)

    def keyring(step, hold=0, session=False):
        """Read the login keyring, and keep reading it for `hold` seconds;
        with `session`, whether the session is locked too."""
        started = time.monotonic()
        while True:
            now = time.monotonic()
            row = {"step": step, "elapsed": round(now - begun, 2), "keyring": guest("keyring-state")}
            if session:
                row["session"] = guest("inventory")["state"]["locked"]
            report["keyring"].append(row)
            if now - started >= hold:
                return row["keyring"]
            time.sleep(POLL)

    def reopen():
        """Open the keyring the gate locked, if nothing else has."""
        row = report["reopen"] = {"forced": False, "restored": False, "errors": []}
        try:
            if guest("keyring-state")["locked"] is not False:
                row["forced"] = True
                guest("keyring-unlock")
            state = guest("keyring-state")
            row["restored"] = state["locked"] is False
            if not row["restored"]:
                row["errors"].append(f"the login keyring is still locked: {state['locked']}")
        except CAUGHT as caught:
            row["errors"].append(f"{type(caught).__name__}: {caught}"[:300])

    def sent(step, what):
        report["inputs"].append({"step": step, "sent": what})

    def lock(step):
        """Super+L, then Escape alone, which lifts the curtain without typing."""
        marks.append(serial_mark())
        sent(step, "super-l")
        qmp.keys("meta_l", "l")
        if not until(step, lambda value: value["locked"] is True, LOCK_TIMEOUT):
            raise RuntimeError("Super+L did not lock the session")
        sent(step, "escape")
        qmp.keys("esc")

    def password(step):
        sent(step, "password")
        answer_password(marks[-1])
        return until(step, lambda value: value["locked"] is False, UNLOCK_TIMEOUT)

    def scan(step):
        return until(step, lambda value: value["claimed"] and value["verifying"], CLAIM_TIMEOUT)

    def match(step):
        guest("fprint-press", "verify-match")
        return until(step, lambda value: value["locked"] is False and value["claimed"] is False, UNLOCK_TIMEOUT)

    def vanish():
        """fprintd leaves the bus mid-scan, then returns for the next lock."""
        lock("vanish-lock")
        if not scan("vanish-claimed"):
            raise RuntimeError("no fingerprint verification began before fprintd was to vanish")
        guest("fprint-vanish", timeout=ACTION_TIMEOUT)
        until("vanished", lambda value: True, RESTART_TIMEOUT, HOLD)
        if any(value["locked"] is not True for value in report["samples"] if value["step"] == "vanished"):
            raise RuntimeError("the session did not stay locked after fprintd vanished")
        if not password("vanish-password"):
            raise RuntimeError("the password did not unlock the session after fprintd vanished")
        guest("fprint-return", timeout=ACTION_TIMEOUT)
        lock("return-lock")
        if not scan("return-claimed"):
            raise RuntimeError("no new verification began once fprintd returned")
        if not match("return-match"):
            raise RuntimeError("a finger that matches did not unlock the session after fprintd returned")

    def exhaust(tries):
        """Every try of one pam_fprintd conversation, then the next lock."""
        lock("max-lock")
        if not scan("max-claimed"):
            raise RuntimeError("no fingerprint verification began before the fingers were to run out")
        for attempt in range(1, tries + 1):
            starts = report["samples"][-1]["verify_starts"]
            sent("max-finger", "verify-no-match")
            guest("fprint-press", "verify-no-match")
            if attempt < tries and not until(
                    "max-retry", lambda value: value["verify_starts"] > starts and value["verifying"],
                    RESTART_TIMEOUT):
                raise RuntimeError(f"no further verification began after finger {attempt} of {tries}")
        if not until("released", lambda value: value["claimed"] is False, RESTART_TIMEOUT):
            raise RuntimeError(f"the reader was not released after {tries} fingers that do not match")
        until("exhausted", lambda value: True, RESTART_TIMEOUT, HOLD)
        # The mock takes a finger only while verifying: any other refusal fails.
        try:
            guest("fprint-press", "verify-match")
            accepted = True
        except RuntimeError as refused:
            if NOT_VERIFYING not in str(refused):
                raise
            accepted = False
        report["inputs"].append({"step": "exhausted-match", "sent": "verify-match", "accepted": accepted})
        until("exhausted-match", lambda value: True, RESTART_TIMEOUT, HOLD)
        if any(value["locked"] is not True for value in report["samples"]
               if value["step"] in ("released", "exhausted", "exhausted-match")):
            raise RuntimeError("the session did not stay locked after the last finger that does not match")
        if not password("exhausted-password"):
            raise RuntimeError("the password did not unlock the session after the last finger that does not match")
        sent("keyring-lock", "keyring-lock")
        # Set first: a lock that fails part way still needs reopening.
        report["keyring_lock"] = {}
        report["keyring_lock"] = guest("keyring-lock")
        if report["keyring_lock"]["prompt"] is not False or keyring("relock")["locked"] is not True:
            raise RuntimeError("the login keyring did not lock without a prompt")
        lock("again-lock")
        if not scan("again-claimed") or not match("again-match"):
            raise RuntimeError("the next lock did not offer fingerprint again and unlock with a finger")
        keyring("kept", HOLD, session=True)
        sent("kept", "keyring-held")

    def drive():
        observe("before")
        keyring("before")
        lock("lock")
        if not scan("claimed"):
            raise RuntimeError("no fingerprint verification began on the locked session")
        starts = report["samples"][-1]["verify_starts"]
        guest("fprint-press", "verify-no-match")
        if not until("no-match", lambda value: value["verify_starts"] > starts and value["verifying"],
                     RESTART_TIMEOUT, HOLD):
            raise RuntimeError("no further verification began after a finger that does not match")
        keyring("locked")
        if not match("match"):
            raise RuntimeError("a finger that matches did not unlock the session and release the reader")
        keyring("unlocked", HOLD)
        vanish()
        exhaust(report["start"]["max_tries"])

        guest("fprint-enrolled", "false")
        queries = observe("no-prints-before")["print_queries"]
        lock("no-prints-lock")
        # The hold counts from the compositor's own question, not the lock.
        if not until("no-prints-asked", lambda value: value["print_queries"] > queries, CLAIM_TIMEOUT):
            raise RuntimeError("the lock never asked for the enrolled prints")
        until("no-prints", lambda value: True, RESTART_TIMEOUT, HOLD)
        password("password")
        started = time.monotonic()
        while keyring("reopened")["locked"] is not False and time.monotonic() - started < UNLOCK_TIMEOUT:
            time.sleep(POLL)

    def recover():
        """Leave the session unlocked and lit, by password if it is locked."""
        ways = [("question", lambda: answer_password(marks[-1]))] if marks else []
        ways.append(("clock", password_unlock))
        deadline, tried, woken = time.monotonic() + RECOVER_TIMEOUT, None, None
        while True:
            now, state = time.monotonic(), agent.run("inventory").get("state") or {}
            row = {"locked": state.get("locked"), "power_save_mode": state.get("power_save_mode"), "sent": None}
            report["recovery"].append(row)
            if row["locked"] is False and row["power_save_mode"] in (0, None):
                return
            if row["locked"] is True and ways and (tried is None or now - tried >= RECOVER_TIMEOUT / 2):
                row["sent"], way = ways.pop(0)
                answered = way()
                # No question was open: the clock's way need not wait.
                tried = None if row["sent"] == "question" and answered is None else time.monotonic()
                deadline = time.monotonic() + RECOVER_TIMEOUT
            elif row["locked"] is False and (woken is None or now - woken >= WAKE_INTERVAL):
                qmp.keys("ctrl")
                row["sent"], woken = "ctrl", now
            elif now >= deadline:
                raise RuntimeError(f"the session did not come back unlocked and lit after {GATE}: {row}")
            time.sleep(POLL)

    try:
        report["start"] = guest("fprint-start", timeout=ACTION_TIMEOUT)
        drive()
    except CAUGHT as caught:
        report["error"] = f"{type(caught).__name__}: {caught}"
    finally:
        try:
            report["log"] = guest("fprint-state")["log"]
        except CAUGHT as caught:
            report["log"] = f"{type(caught).__name__}: {caught}"[:300]
        try:
            report["stop"] = guest("fprint-stop", timeout=ACTION_TIMEOUT)
        except CAUGHT as caught:
            report["stop"] = {"restored": False, "errors": [f"{type(caught).__name__}: {caught}"]}
        if report["keyring_lock"] is not None:
            reopen()
        save()

    found = ([report["error"]] if report["error"] else []) + problems(report)
    if found:
        record(GATE, False, "; ".join(found)[:900])
    else:
        start = report["start"]
        record(GATE, True,
               f"GDM's session worker ran {start['pam_service']} of {start['pam_service_owner']} with the real "
               f"pam_fprintd.so ({start['package']}, "
               f"{'also' if start['shipped'] else 'not'} in the shipped image) against an emulated fprintd and "
               "reader: a finger that does not match stays locked and is asked again, a finger that matches unlocks "
               "with no password typed and releases the reader, the login keyring staying unlocked in the same "
               "daemon with no prompt, and a login keyring locked before a fingerprint unlock stays locked "
               "until a password reopens it; with fprintd gone mid-scan the session stays locked, "
               "the password unlocks and the returned fprintd is verified against again; after "
               f"{start['max_tries']} fingers that do not match the reader is released, the session stays locked "
               "until the password and the next lock takes a finger again; without enrolled prints nothing claims it and the "
               "password unlocks (lifecycle/lock-fprint.json)")

    # Whatever the verdict, the tour goes on from an unlocked session.
    try:
        recover()
    finally:
        save()
    if report["stop"].get("restored") is not True:
        raise RuntimeError(f"the fprintd mock's changes to the guest were not undone: {report['stop'].get('errors')}")
    if report["reopen"] is not None and report["reopen"]["restored"] is not True:
        raise RuntimeError(f"the login keyring was not reopened: {report['reopen']['errors']}")
