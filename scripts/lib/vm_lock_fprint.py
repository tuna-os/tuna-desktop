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
- the control, with no enrolled prints: the compositor asks for the prints,
  nothing claims the reader, and the password still unlocks.

fprintd's own D-Bus policy and the installed PAM files are left alone. The mock
is stopped and fprintd.service unmasked on every path.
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
STEPS = ("before", "claimed", "no-match", "match", "no-prints-before", "no-prints", "password")
CAUGHT = (OSError, RuntimeError, ValueError, KeyError, TypeError)


def sample(value, step, elapsed):
    """One guest observation, narrowed to the lock and the reader."""
    state = value["state"]
    return {"step": step, "elapsed": round(elapsed, 2), "locked": value["locked"],
            "claimed": state["claimed"], "verifying": state["action"] == "verify" and not state["verify_done"],
            "claims": state["counts"].get("Claim", 0), "verify_starts": state["counts"].get("VerifyStart", 0),
            "print_queries": state["counts"].get("ListEnrolledFingers", 0),
            "enrolled": bool(state["enrolled"]), "claimant": value["claimant"]}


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
    if [row["step"] for row in report["inputs"] if row["sent"] == "password"] != ["password"]:
        found.append(f"a password was typed outside the control's unlock: {report['inputs']}")
    if report["stop"] is None or report["stop"]["restored"] is not True:
        found.append(f"the guest was not restored: {(report['stop'] or {}).get('errors')}")
    return found


def run(qmp, agent, evidence, record, serial_mark, answer_password, password_unlock):
    """Drive and record V-LOCK-FPRINT, then leave fprintd as it was and the
    session unlocked. Raises only when that cleanup fails.

    `serial_mark()` is the serial journal's current end; `answer_password(mark)`
    answers the open password question of a conversation begun after `mark`, and
    returns the request it answered or None; `password_unlock()` types the
    password from the clock.
    """
    report = {"start": None, "samples": [], "inputs": [], "log": None, "stop": None, "error": None, "recovery": []}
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
        value = sample(guest("fprint-state"), step, time.monotonic() - begun)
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

    def drive():
        observe("before")
        lock("lock")
        if not until("claimed", lambda value: value["claimed"] and value["verifying"], CLAIM_TIMEOUT):
            raise RuntimeError("no fingerprint verification began on the locked session")
        starts = report["samples"][-1]["verify_starts"]
        guest("fprint-press", "verify-no-match")
        if not until("no-match", lambda value: value["verify_starts"] > starts and value["verifying"],
                     RESTART_TIMEOUT, HOLD):
            raise RuntimeError("no further verification began after a finger that does not match")
        guest("fprint-press", "verify-match")
        if not until("match", lambda value: value["locked"] is False and value["claimed"] is False,
                     UNLOCK_TIMEOUT):
            raise RuntimeError("a finger that matches did not unlock the session and release the reader")

        guest("fprint-enrolled", "false")
        queries = observe("no-prints-before")["print_queries"]
        lock("no-prints-lock")
        # The hold counts from the compositor's own question, not the lock.
        if not until("no-prints-asked", lambda value: value["print_queries"] > queries, CLAIM_TIMEOUT):
            raise RuntimeError("the lock never asked for the enrolled prints")
        until("no-prints", lambda value: True, RESTART_TIMEOUT, HOLD)
        sent("password", "password")
        answer_password(marks[-1])
        until("password", lambda value: value["locked"] is False, UNLOCK_TIMEOUT)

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
               "with no password typed and releases the reader; without enrolled prints nothing claims it and the "
               "password unlocks (lifecycle/lock-fprint.json)")

    # Whatever the verdict, the tour goes on from an unlocked session.
    try:
        recover()
    finally:
        save()
    if report["stop"].get("restored") is not True:
        raise RuntimeError(f"the fprintd mock's changes to the guest were not undone: {report['stop'].get('errors')}")
