"""V-LOCK-SMARTCARD-UNLOCK on pinned marlin:tuna-testing (#3123, P-LK-02).

Configures real sssd (proxy provider + certmap for tuna-test) and presents an
emulated QEMU usb-ccid smart card backed by an NSS certificate database.
Locks the session, selects Smartcard in Login Options, proves a wrong PIN keeps
the session locked, and proves the card's real PIN unlocks without typing the
account password, then restores guest sssd/dconf state.
"""
import base64
import json
import os
import pathlib
import subprocess
import time

from vm_lock_smartcard import (
    CAUGHT,
    GTK_SHELL,
    INSERT_CARD,
    KEY_PAUSE,
    LOCK_TIMEOUT,
    MIN_HOLD,
    POLL,
    QUESTION_TIMEOUT,
    SELECT_TIMEOUT,
    UNLOCK_TIMEOUT,
    conversation,
    events,
)

GATE = "V-LOCK-SMARTCARD-UNLOCK"
CARD_PIN = "246810"
WRONG_PIN = "999999"
CERT_NICKNAMES = ("tuna-test", "signing-unused", "encryption-unused")
VERIFY_TIMEOUT = 25
RETIRE_TIMEOUT = 5
NSS_POLL = 0.3


def qemu_card_args(card):
    """QEMU devices for the emulated reader and card.

    The reader needs UHCI, not the lane's xHCI. usb-ccid follows a 64-byte
    response with a zero-length packet, which only a controller that reads 64
    bytes at a time consumes. On xHCI it stayed queued, answered the next
    command, and pcscd never got a token from the card.
    """
    return [
        "-device", "piix3-usb-uhci,id=tuna-ccid-uhci",
        "-device", "usb-ccid,bus=tuna-ccid-uhci.0",
        "-device",
        (f"ccid-card-emulated,backend=certificates,db=sql:{card['db_dir']},"
         f"cert1={card['cert1']},cert2={card['cert2']},cert3={card['cert3']}"),
    ]


def _openssl_sign(workdir, ca_pem, ca_key, name, subject, ext_body):
    key = workdir / f"{name}.key"
    csr = workdir / f"{name}.csr"
    cert = workdir / f"{name}.pem"
    ext = workdir / f"{name}.ext"
    ext.write_text(ext_body)
    subprocess.run(
        ["openssl", "req", "-newkey", "rsa:2048", "-nodes",
         "-keyout", str(key), "-out", str(csr), "-subj", subject],
        check=True, capture_output=True, text=True, timeout=30,
    )
    subprocess.run(
        ["openssl", "x509", "-req", "-in", str(csr),
         "-CA", str(ca_pem), "-CAkey", str(ca_key), "-CAcreateserial",
         "-out", str(cert), "-days", "30", "-extfile", str(ext)],
        check=True, capture_output=True, text=True, timeout=30,
    )
    return key, cert


def create_emulated_card(directory, pin=CARD_PIN):
    """Build a throwaway CA, three distinct certificates (only cert1 with EKU
    clientAuth and CN=tuna-test, as required by QEMU's ccid-card-emulated and
    unambiguous SSSD certmap), and an NSS SQLite DB protected by `pin`."""
    if pin == WRONG_PIN or pin == "tuna":
        raise ValueError("card PIN must differ from both WRONG_PIN and fixture password")
    workdir = pathlib.Path(directory)
    workdir.mkdir(parents=True, exist_ok=True)
    db_dir = workdir / "nssdb"
    db_dir.mkdir(exist_ok=True)
    pin_file = workdir / "pin.txt"
    p12_pass = workdir / "p12pass.txt"
    pin_file.write_text(f"{pin}\n")
    os.chmod(pin_file, 0o600)
    p12_pass.write_text("p12-transport\n")
    os.chmod(p12_pass, 0o600)

    ca_key = workdir / "ca.key"
    ca_pem = workdir / "ca.pem"
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
         "-keyout", str(ca_key), "-out", str(ca_pem), "-days", "30",
         "-subj", "/CN=Tuna VM Smartcard Test CA",
         "-addext", "basicConstraints = critical, CA:TRUE",
         "-addext", "keyUsage = critical, keyCertSign, cRLSign"],
        check=True, capture_output=True, text=True, timeout=30,
    )

    specs = [
        (CERT_NICKNAMES[0], "/CN=tuna-test",
         "basicConstraints = CA:FALSE\n"
         "keyUsage = critical, digitalSignature\n"
         "extendedKeyUsage = clientAuth\n"
         "subjectKeyIdentifier = hash\n"
         "authorityKeyIdentifier = keyid,issuer\n"),
        (CERT_NICKNAMES[1], "/CN=signing-unused",
         "basicConstraints = CA:FALSE\n"
         "keyUsage = critical, digitalSignature, nonRepudiation\n"
         "extendedKeyUsage = emailProtection\n"),
        (CERT_NICKNAMES[2], "/CN=encryption-unused",
         "basicConstraints = CA:FALSE\n"
         "keyUsage = critical, keyEncipherment\n"),
    ]

    subprocess.run(
        ["certutil", "-N", "-d", f"sql:{db_dir}", "-f", str(pin_file)],
        check=True, capture_output=True, text=True, timeout=30,
    )
    subprocess.run(
        ["certutil", "-A", "-d", f"sql:{db_dir}", "-f", str(pin_file),
         "-t", "TC,TC,TC", "-n", "tuna-vm-ca", "-i", str(ca_pem)],
        check=True, capture_output=True, text=True, timeout=30,
    )

    for nick, subject, ext_body in specs:
        key, cert = _openssl_sign(workdir, ca_pem, ca_key, nick, subject, ext_body)
        p12 = workdir / f"{nick}.p12"
        subprocess.run(
            ["openssl", "pkcs12", "-export", "-in", str(cert), "-inkey", str(key),
             "-certfile", str(ca_pem), "-name", nick,
             "-out", str(p12), "-passout", f"file:{p12_pass}"],
            check=True, capture_output=True, text=True, timeout=30,
        )
        subprocess.run(
            ["pk12util", "-d", f"sql:{db_dir}", "-i", str(p12),
             "-k", str(pin_file), "-w", str(p12_pass)],
            check=True, capture_output=True, text=True, timeout=30,
        )

    listed = subprocess.run(
        ["certutil", "-L", "-d", f"sql:{db_dir}"],
        check=True, capture_output=True, text=True, timeout=30,
    ).stdout
    for nick in CERT_NICKNAMES:
        if nick not in listed:
            raise RuntimeError(f"NSS DB missing expected certificate {nick}")

    return {
        "db_dir": str(db_dir),
        "cert1": CERT_NICKNAMES[0],
        "cert2": CERT_NICKNAMES[1],
        "cert3": CERT_NICKNAMES[2],
        "ca_pem": ca_pem.read_text(),
        "pin": pin,
    }


def _event_rows(rows, service, event):
    return [rows[index] for index in events(rows, service, event)]


def _secret_smartcard_queries(rows):
    return [row for row in _event_rows(rows, "smartcard", "query") if row.get("secret") is True]


def _asked_smartcard_questions(rows):
    """Return smart-card prompt texts recorded from the shell's lock auth query lines."""
    return [str(row.get("question") or "") for row in rows if row.get("kind") == "asked"]


def _insert_card_asked(rows):
    """Return whether pam_sss asked to insert a smart card instead of requesting a PIN."""
    return any(INSERT_CARD in question for question in _asked_smartcard_questions(rows))


def _has_smartcard_prompt(rows, count):
    """Return whether both compositor secret queries and shell question rows reached count."""
    return len(_secret_smartcard_queries(rows)) >= count and len(_asked_smartcard_questions(rows)) >= count


def _step_rows(report, name):
    return [row for row in report["steps"] if row["step"] == name]


def problems(report):
    found = []
    if report.get("error"):
        found.append(str(report["error"]))
    start = report.get("start")
    if start is None:
        found.append("guest preflight did not run")
    elif start.get("fixture_error"):
        found.append(f"guest preflight failed: {start['fixture_error']}")
    else:
        if not start.get("pam_file"):
            found.append("no gdm-smartcard PAM file present")
        if start.get("missing_modules"):
            found.append(f"missing smart-card PAM modules: {start['missing_modules']}")
        pcscd = start.get("pcscd_socket") or {}
        if not (pcscd.get("enabled") is True and pcscd.get("active") is True):
            found.append(f"pcscd.socket not enabled and active: {pcscd}")
        if not (start.get("sssd_service") or {}).get("active"):
            found.append("sssd.service not active after configuration")
        if start.get("enabled") is not True:
            found.append("enable-smartcard-authentication did not turn on")
        for field in ("shipped_package", "tested_package"):
            if not str(start.get(field) or "").startswith("tuna-desktop "):
                found.append(f"missing {field} in guest evidence")

    rows = report.get("trace") or []
    if rows and isinstance(rows[0], str):
        rows = conversation(rows)
    if any(row.get("kind") == "malformed" for row in rows):
        found.append("the lock's trace has a malformed record")
    if not any(row.get("kind") == "select" and row.get("service") == "smartcard" for row in rows):
        found.append("Smartcard was not selected in Login Options")
    if not any(row.get("canceled") is True and row.get("authenticated") is False
               for row in _event_rows(rows, "password", "retired")):
        found.append("the password conversation did not retire canceled before switching to Smartcard")
    if _event_rows(rows, "smartcard", "unavailable"):
        found.append("gdm-smartcard reported Unavailable with configured sssd and emulated card")

    asked_questions = _asked_smartcard_questions(rows)
    if _insert_card_asked(rows):
        found.append("pam_sss asked to insert smart card instead of seeing the emulated card")
    pin_prompts = [question for question in asked_questions if question.strip() and INSERT_CARD not in question]
    secret_queries = _secret_smartcard_queries(rows)
    if len(secret_queries) < 2 or len(pin_prompts) < 2:
        found.append(
            f"expected initial PIN prompt and retry PIN prompt after wrong PIN, "
            f"got {len(secret_queries)} secret queries and {len(pin_prompts)} PIN prompts"
        )

    retired_smartcard = _event_rows(rows, "smartcard", "retired")
    if not any(row.get("authenticated") is False and row.get("canceled") is False for row in retired_smartcard):
        found.append("wrong PIN was not rejected cleanly by gdm-smartcard")
    unlocked_sc = [row for row in retired_smartcard
                   if row.get("authenticated") is True and row.get("canceled") is False]
    if len(unlocked_sc) != 1:
        found.append(f"smartcard did not retire authenticated once: {retired_smartcard}")
    if any(row.get("authenticated") is True for row in _event_rows(rows, "password", "retired")):
        found.append("password conversation unlocked instead of smartcard")

    wrong_rows = _step_rows(report, "wrong_pin")
    hold_rows = _step_rows(report, "hold_wrong") + _step_rows(report, "retry_prompt")
    if not wrong_rows or not hold_rows:
        found.append("wrong-PIN hold samples were not collected")
    else:
        if any(row.get("locked") is not True for row in wrong_rows + hold_rows):
            found.append("the session unlocked before the correct PIN was entered")
        held = max(row["elapsed"] for row in hold_rows) - min(row["elapsed"] for row in wrong_rows)
        if held < MIN_HOLD:
            found.append(f"the wrong-PIN hold lasted {held:.1f}s (< {MIN_HOLD:.1f}s)")

    unlocked_rows = _step_rows(report, "unlocked")
    if not unlocked_rows or unlocked_rows[-1].get("locked") is not False:
        found.append("the session did not unlock after entering the correct PIN")

    expected_inputs = [{"step": "wrong_pin", "sent": "wrong_pin"}, {"step": "correct_pin", "sent": "pin"}]
    if report.get("inputs") != expected_inputs:
        found.append(f"unexpected unlock inputs: {report.get('inputs')}")

    stop = report.get("stop")
    if stop is None or stop.get("restored") is not True or stop.get("errors"):
        found.append(f"the guest was not restored: {(stop or {}).get('errors')}")
    return found


def judge(report):
    found = problems(report)
    start = report.get("start") or {}
    pkgs = start.get("packages") or {}
    summary = (
        f"real sssd certmap + QEMU ccid-card-emulated unlock passed "
        f"(shipped={start.get('shipped_package', 'unknown')}, "
        f"tested={start.get('tested_package', 'unknown')}, "
        f"sssd={pkgs.get('sssd', '?')}, opensc={pkgs.get('opensc', '?')}, "
        f"ccid={pkgs.get('ccid', '?')}; lock-smartcard-unlock.json)"
    )
    if found:
        return False, "; ".join(found)
    return True, summary


def run(qmp, agent, evidence, record, serial_mark, records_since, password_unlock, card, *,
        gate=GATE, shell=GTK_SHELL, choose=None):
    """Drive and record `gate` on the shell whose trace lines start with `shell`,
    then restore guest state. `choose` picks Smartcard in Login Options; without
    it, the GTK shell's Tab path does."""
    start = time.monotonic()
    report = {"gate": gate, "start": None, "steps": [], "inputs": [], "trace": [], "stop": None}
    marks = []

    def observe(step):
        value = {"step": step, "elapsed": round(time.monotonic() - start, 3),
                 "locked": agent.run("inventory")["state"]["locked"]}
        report["steps"].append(value)
        return value

    def trace_now():
        return conversation(records_since(marks[0]), shell) if marks else []

    def until(step, ready, timeout):
        deadline = time.monotonic() + timeout
        while True:
            value = observe(step)
            if ready(value):
                return True
            if time.monotonic() >= deadline:
                return False
            time.sleep(POLL)

    try:
        ca_b64 = base64.b64encode(card["ca_pem"].encode("ascii")).decode("ascii")
        report["start"] = agent.run("smartcard-unlock-start", ca_b64)
        if report["start"].get("fixture_error") or report["start"].get("enabled") is not True:
            raise RuntimeError(f"smartcard-unlock-start failed: {report['start']}")

        if observe("before")["locked"] is True:
            raise RuntimeError("the session started locked")

        marks.append(serial_mark())
        qmp.keys("meta_l", "l")
        if not until("locked", lambda v: v["locked"] is True, LOCK_TIMEOUT):
            raise RuntimeError("Super+L did not lock the session")

        qmp.keys("esc")
        if not until("asked", lambda v: v["locked"] is not True or bool(_event_rows(trace_now(), "password", "query")),
                     QUESTION_TIMEOUT):
            raise RuntimeError("the lock never asked for the password")
        if choose:
            choose()
        else:
            for keys in (("shift", "tab"), ("shift", "tab"), ("spc",), ("tab",), ("tab",), ("tab",), ("tab",), ("spc",)):
                time.sleep(KEY_PAUSE)
                qmp.keys(*keys)

        if not until(
            "choose",
            lambda v: any(row.get("kind") == "select" and row.get("service") == "smartcard" for row in trace_now()),
            SELECT_TIMEOUT,
        ):
            raise RuntimeError("Smartcard was not selected in Login Options")

        if not until(
            "first_prompt",
            lambda v: v["locked"] is not True or _has_smartcard_prompt(trace_now(), 1),
            QUESTION_TIMEOUT,
        ):
            raise RuntimeError("gdm-smartcard never asked for a PIN")
        if _insert_card_asked(trace_now()):
            raise RuntimeError("gdm-smartcard asked to insert smartcard; emulated card not recognized")

        observe("wrong_pin")
        time.sleep(KEY_PAUSE)
        report["inputs"].append({"step": "wrong_pin", "sent": "wrong_pin"})
        qmp.type_text(WRONG_PIN)
        qmp.keys("ret")

        wrong_at = time.monotonic()
        if not until(
            "hold_wrong",
            lambda v: v["locked"] is not True
            or (time.monotonic() - wrong_at >= MIN_HOLD and _has_smartcard_prompt(trace_now(), 2)),
            VERIFY_TIMEOUT,
        ):
            raise RuntimeError("wrong PIN did not settle into a second PIN prompt")
        if _insert_card_asked(trace_now()):
            raise RuntimeError("gdm-smartcard asked to insert smartcard; emulated card not recognized")
        observe("retry_prompt")

        observe("correct_pin")
        time.sleep(KEY_PAUSE)
        report["inputs"].append({"step": "correct_pin", "sent": "pin"})
        qmp.type_text(card["pin"])
        qmp.keys("ret")

        if not until("unlocked", lambda v: v["locked"] is False, UNLOCK_TIMEOUT):
            raise RuntimeError("the session stayed locked after entering the correct card PIN")

        # Give the journal serial stream a moment to flush the smartcard retired line.
        retire_deadline = time.monotonic() + RETIRE_TIMEOUT
        while time.monotonic() < retire_deadline:
            rows = trace_now()
            if any(row.get("authenticated") is True for row in _event_rows(rows, "smartcard", "retired")):
                break
            time.sleep(NSS_POLL)
    except CAUGHT as error:
        report["error"] = f"{type(error).__name__}: {error}"
    finally:
        if marks:
            report["trace"] = trace_now()
        try:
            if agent.run("inventory")["state"]["locked"]:
                password_unlock()
        except CAUGHT as error:
            report.setdefault("cleanup_errors", []).append(f"unlock: {error}")
        try:
            report["stop"] = agent.run("smartcard-unlock-stop")
        except CAUGHT as error:
            report.setdefault("cleanup_errors", []).append(f"stop: {error}")
        pathlib.Path(evidence, "lock-smartcard-unlock.json").write_text(json.dumps(report, indent=2))

    ok, detail = judge(report)
    record(gate, ok, detail)
    return ok, detail
