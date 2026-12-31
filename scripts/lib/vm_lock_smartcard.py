"""V-LOCK-SMARTCARD-UNCONFIGURED on the marlin-vm lifecycle boot (#366, P-LK-02).

The source-built image carries tunaOS's gdm-smartcard service (tunaOS#6149):
/etc/pam.d/gdm-smartcard runs sssd's pam_sss.so with require_cert_auth. No
sssd is configured here, and the gate proves the lock screen fails closed on
it, with nothing emulated and no PAM file changed:

- with `enable-smartcard-authentication` on for the gate alone, Super+L locks,
  Escape lifts the curtain, and the keyboard chooses Smartcard in Login Options;
- GDM's reauthentication channel runs the service, and pam_sss sends its own
  "insert the card" message (with no sssd socket it logs nothing);
- pam_sss then asks one hidden question, its own request to insert a card, and
  ends only once that is answered (sssd src/sss_client/pam_sss.c
  `prompt_sc_pin` with no certificate): what is typed there, not a PIN and not
  the password, unlocks nothing;
- the smart card ends unauthenticated and unavailable, the prompt goes back to
  the password by itself and does not try the card again, and the session stays
  locked;
- the account password then unlocks.

It proves no smart-card unlock: V-LOCK-SMARTCARD-UNLOCK does, with a configured
sssd and an emulated card (vm_lock_smartcard_unlock.py).
"""
import json
import os
import re
import time

GATE = "V-LOCK-SMARTCARD-UNCONFIGURED"
SERVICE = "gdm-smartcard"
PAM_FILE = "/etc/pam.d/gdm-smartcard"
CONVERSATION = "tuna-compositor: lock conversation "
BACKEND = "tuna-compositor: lock verification backend "
# The shell writes these after its own name: the GTK shell's or Runa's (`runa-tuna`).
GTK_SHELL = "tuna-shell-gtk"
SELECTED = ": lock auth select service="
ASKED = ": lock auth query service=smartcard "
# pam_sss's SC_INSERT_PROMPT, its only question without a card.
INSERT_CARD = "Please (re)insert (different) Smartcard"
NOT_A_PIN = "0000"
LOCK_TIMEOUT = 20
# The curtain, GDM's worker and its first question.
QUESTION_TIMEOUT = 20
KEY_PAUSE = 0.7
SELECT_TIMEOUT = 5
# pam_authenticate's failure delay, GDM's result and the next password question.
RETURN_TIMEOUT = 30
# How long the session must stay locked on the password, the card untried.
HOLD = 3
MIN_HOLD = 2
UNLOCK_TIMEOUT = 15
RECOVER_TIMEOUT = 20
WAKE_INTERVAL = 1
POLL = 0.3
STEPS = ("before", "asked", "chosen", "card", "back", "hold", "password")
CAUGHT = (OSError, RuntimeError, ValueError, KeyError, TypeError)


def conversation(records, shell=GTK_SHELL):
    """The lock's own trace, narrowed to what the gate judges: every password
    and smart-card event, backend, choice and smart-card question. The trace
    carries no answers. A record still being written is kept as malformed: it
    fails the verdict only if the last reading still has it."""
    rows = []
    for record in records:
        for prefix, kind in ((CONVERSATION, "conversation"), (BACKEND, "backend"),
                             (shell + SELECTED, "select"), (shell + ASKED, "asked")):
            if prefix not in record:
                continue
            text = record.split(prefix, 1)[1].strip()
            try:
                if kind == "select":
                    row = {"service": text}
                elif kind == "asked":
                    row = {"service": "smartcard", "question": text.split(" question=", 1)[1]}
                else:
                    row = dict(json.loads(text))
            except (ValueError, TypeError, IndexError):
                rows.append({"kind": "malformed", "service": SERVICE})
                continue
            rows.append({"kind": kind} | {key: row[key] for key in
                        ("event", "service", "request", "backend", "authenticated", "canceled",
                         "secret", "question") if key in row})
    return [row for row in rows if row.get("service") in ("password", "smartcard", SERVICE)]


def events(rows, service, event):
    return [index for index, row in enumerate(rows)
            if row["kind"] == "conversation" and row["service"] == service and row["event"] == event]


def back_to_password(rows):
    """The index of the password question asked after the card ended; None
    before there is one."""
    ended = events(rows, "smartcard", "unavailable")
    return next((index for index in events(rows, "password", "query") if ended and index > ended[-1]), None)


def problems(report):
    """What the recorded run fails of the gate; [] when it holds. A missing or
    malformed observation is a failure, never an exception."""
    try:
        return judge(report)
    except (KeyError, TypeError, AttributeError, IndexError) as error:
        return [f"malformed smart-card observations: {error!r}"]


def judge(report):
    start = report["start"]
    if start is None:
        return ["the installed smart-card service was never recorded"]
    for key, shape in (("pam_service", "/.+"), ("pam_service_sha256", "[0-9a-f]{64}")):
        if type(start[key]) is not str or not re.fullmatch(shape, start[key]):
            return [f"the installed PAM service file was not recorded: {key} {start[key]!r}"]
    if (start["pam_service"] != PAM_FILE or start["pam_modules"][0] != ["auth", "pam_sss.so"]
            or not any(re.fullmatch(r"auth\s+requisite\s+pam_sss\.so\s.*\brequire_cert_auth\b.*", line)
                       for line in start["pam_service_lines"])):
        return [f"the installed {SERVICE} is not tunaOS's: {start['pam_service']} runs {start['pam_modules']}"]
    if start["missing_modules"] != []:
        return [f"{SERVICE} names modules that are not installed: {start['missing_modules']}"]
    if start["sssd_configured"] is not False or start["sssd_active"] is not False:
        return ["sssd is configured or running, so this run does not show the unconfigured denial"]
    if start["enabled"] is not True:
        return ["smart-card authentication was not turned on for the gate"]
    steps = {step: [value for value in report["samples"] if value["step"] == step] for step in STEPS}
    missing = [step for step in STEPS if not steps[step]]
    found = [f"never observed: {', '.join(missing)}"] if missing else []
    if steps["before"] and steps["before"][-1]["locked"] is not False:
        found.append("the gate did not begin unlocked")
    locked_steps = ("asked", "chosen", "card", "back", "hold")
    if any(value["locked"] is not True for step in locked_steps for value in steps[step]):
        found.append("the session did not stay locked until the password")
    if steps["hold"] and steps["hold"][-1]["elapsed"] - steps["hold"][0]["elapsed"] < MIN_HOLD:
        found.append(f"the session was not watched for {MIN_HOLD} s after the card")
    if steps["password"] and steps["password"][-1]["locked"] is not False:
        found.append("the password did not unlock the session after the card")

    rows = report["trace"]
    if any(row["kind"] == "malformed" for row in rows):
        found.append("the lock's trace has a malformed record")
    if [row["service"] for row in rows if row["kind"] == "select"] != ["smartcard"]:
        found.append("the smart card was not chosen exactly once in Login Options")
    if [row["backend"] for row in rows if row["kind"] == "backend" and row["service"] == SERVICE] != ["gdm"]:
        found.append(f"GDM's channel did not run {SERVICE} exactly once")
    begun = events(rows, "smartcard", "begin")
    if len(begun) != 1:
        found.append(f"the smart card began {len(begun)} times, not once")
    questions = [row["question"] for row in rows if row["kind"] == "asked"]
    if (questions != [INSERT_CARD] or events(rows, "smartcard", "choices")
            or [rows[index]["secret"] for index in events(rows, "smartcard", "query")] != [True]):
        found.append(f"the smart card asked for something else than one hidden '{INSERT_CARD}': {questions}")
    retired = [rows[index] for index in events(rows, "smartcard", "retired")]
    if [(row["authenticated"], row["canceled"]) for row in retired] != [(False, False)]:
        found.append(f"the smart card did not end once, unauthenticated and uncancelled: {retired}")
    if len(events(rows, "smartcard", "unavailable")) != 1:
        found.append("the lock was not told once that the smart card is unavailable")
    if back_to_password(rows) is None:
        found.append("the password was not asked for again after the smart card")

    if not events(rows, "smartcard", "info"):
        found.append("pam_sss said nothing: the smart-card conversation had no message")
    if [row["step"] for row in report["inputs"] if row["sent"] == "password"] != ["password"]:
        found.append(f"the password was not typed exactly once, for the final unlock: {report['inputs']}")
    if [row["sent"] for row in report["inputs"] if row["step"] == "card"] != [NOT_A_PIN]:
        found.append("the card's question was not answered exactly once with what is not a PIN")
    if report["stop"] is None or report["stop"]["restored"] is not True:
        found.append(f"the guest was not restored: {(report['stop'] or {}).get('errors')}")
    return found


def run(qmp, agent, evidence, record, serial_mark, records_since, answer_password, password_unlock):
    """Drive and record the gate, then restore the setting and leave the
    session unlocked. Raises only when that cleanup fails.

    `serial_mark()` is the serial journal's current end and
    `records_since(mark)` the session's whole records after `mark`;
    `answer_password(mark)` answers the open password question of a
    conversation begun after `mark`, and returns the request it answered or
    None; `password_unlock()` types the password from the clock.
    """
    report = {"start": None, "samples": [], "inputs": [], "trace": [], "stop": None, "error": None,
              "recovery": []}
    begun, marks = time.monotonic(), []

    def save():
        with open(os.path.join(evidence, "lock-smartcard.json"), "w") as stream:
            json.dump(report, stream, indent=2)

    def guest(action):
        result = agent.run(action)
        if "fixture_error" in result:
            raise RuntimeError(f"{action}: {result['fixture_error']}")
        return result

    def observe(step):
        locked = agent.run("inventory")["state"]["locked"]
        if marks:
            report["trace"] = conversation(records_since(marks[0]))
        value = {"step": step, "elapsed": round(time.monotonic() - begun, 2), "locked": locked}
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

    def press(step, *keys):
        report["inputs"].append({"step": step, "sent": "-".join(keys)})
        qmp.keys(*keys)

    def drive():
        observe("before")
        marks.append(serial_mark())
        press("lock", "meta_l", "l")
        if not until("lock", lambda value: value["locked"] is True, LOCK_TIMEOUT):
            raise RuntimeError("Super+L did not lock the session")
        press("lock", "esc")
        if not until("asked", lambda value: events(report["trace"], "password", "query"), QUESTION_TIMEOUT):
            raise RuntimeError("the lock never asked for the password")
        # The hardware session offers Suspend (#365), so the Power button is
        # shown: Shift+Tab from the entry reaches it, a second one Login
        # Options. Once that is open, Tab goes to Power, the entry, Password
        # and Smartcard, whether or not another user may log in
        # (`actual_gtk_login_options_choose_the_smart_card` presses the same
        # keys on the real widgets). A locked session's accessibility tree
        # is never read, so the shell's own trace says what was chosen.
        for keys in (("shift", "tab"), ("shift", "tab"), ("spc",), ("tab",), ("tab",), ("tab",), ("tab",), ("spc",)):
            time.sleep(KEY_PAUSE)
            press("choose", *keys)
        if not until("chosen", lambda value: any(row["kind"] == "select" for row in report["trace"]), SELECT_TIMEOUT):
            raise RuntimeError("the keyboard did not choose Smartcard in Login Options")
        if not until("card", lambda value: value["locked"] is not True
                     or any(row["kind"] == "asked" for row in report["trace"]), QUESTION_TIMEOUT):
            raise RuntimeError("the smart card never asked for a card")
        time.sleep(KEY_PAUSE)
        report["inputs"].append({"step": "card", "sent": NOT_A_PIN})
        qmp.type_text(NOT_A_PIN)
        qmp.keys("ret")
        if not until("back", lambda value: value["locked"] is not True
                     or back_to_password(report["trace"]) is not None, RETURN_TIMEOUT):
            raise RuntimeError("the prompt did not go back to the password after the smart card")
        first = observe("hold")["elapsed"]
        until("hold", lambda value: value["elapsed"] - first >= HOLD, HOLD * 3)
        report["inputs"].append({"step": "password", "sent": "password"})
        answer_password(marks[0])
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
        report["start"] = guest("smartcard-start")
        drive()
    except CAUGHT as caught:
        report["error"] = f"{type(caught).__name__}: {caught}"
    finally:
        try:
            report["stop"] = guest("smartcard-stop")
        except CAUGHT as caught:
            report["stop"] = {"restored": False, "errors": [f"{type(caught).__name__}: {caught}"]}
        save()

    found = ([report["error"]] if report["error"] else []) + problems(report)
    if found:
        record(GATE, False, "; ".join(found)[:900])
    else:
        record(GATE, True,
               f"not a smart-card unlock: with no sssd configured, pam_sss in {PAM_FILE} denied the card chosen by "
               "keyboard in Login Options; it asked only to insert a card, what was typed there unlocked nothing, "
               "it ended unavailable and went back to the password; "
               "the session stayed locked until the password unlocked it (lifecycle/lock-smartcard.json)")

    # Whatever the verdict, the tour goes on from an unlocked session.
    try:
        recover()
    finally:
        save()
    if report["stop"].get("restored") is not True:
        raise RuntimeError(f"the smart-card setting was not restored: {report['stop'].get('errors')}")
