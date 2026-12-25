"""V-USB-PROTECTION on the marlin-vm lifecycle boot (#356, P-ST-04).

Tuna Desktop does not ship USBGuard, as the Marlin GNOME baseline does not.
For a user who installs it, GNOME Settings Daemon's usb-protection plugin
(gsd-usb-protection-manager.c `sync_inserted_device_policy`) applies
`usb-protection` at level `lockscreen` by setting USBGuard's
InsertedDevicePolicy to `block` when org.gnome.ScreenSaver turns active and
back to `apply-policy` when it ends. The VM layer installs usbguard without
enabling it; this gate alone runs it.

While org.gnome.SessionManager's SessionIsLocked is true the plugin then
authorizes a blocked device that is only a keyboard, mouse or hub
(`usbguard_in_lockscreen_level`).

QEMU hotplugs a real USB storage device four times, and a keyboard once:

- usb-protection off, session locked: USBGuard admits it (the control: the
  daemon, not the lock, would otherwise explain a block);
- usb-protection on, session locked: InsertedDevicePolicy is `block`, and the
  kernel holds the device unauthorized with no interface;
- still locked, with that disk gone: a USB keyboard is admitted under the same
  `block` policy. No key is sent through it, and it is unplugged before the
  unlock, so the tour's own keyboard gets the input that follows;
- still locked, a disk again: refused again. Unlocking restores
  `apply-policy` and does not admit that device;
- plugged in again, unlocked: admitted.

gsd appends its allow rule asynchronously and does not retry a failed call, so
if the policy does not open in the first setup step, before any lock or
hotplug, the plugin is restarted once and that step tried again; the gate's
detail says so. No later step is retried.

Everything is read from USBGuard and the kernel's sysfs, never from the
settings alone. USBGuard is stopped, and the guest restored, on every path;
that includes closing the critical notification gsd posts about a device
plugged in while locked.
"""
import json
import os
import re
import time

GATE = "V-USB-PROTECTION"
# lock-session to the screen saver's ActiveChanged, and the unlock back.
LOCK_TIMEOUT = 20
# gsd-usb-protection's getParameter/setParameter round trip.
POLICY_TIMEOUT = 15
# Hotplug to USBGuard's decision and the kernel's interfaces.
DEVICE_TIMEOUT = 20
# How long the refused device must stay refused.
HOLD = 3
# The recovery, and again once it has typed the password.
RECOVER_TIMEOUT = 20
# Between wake keys: a late blank can land after the first one.
WAKE_INTERVAL = 1
POLL = 0.3
# generate-policy, two services, polkitd's reload and a plugin restart.
# usbguard-diagnose's four 15 s journal reads fit too: an operation that times
# out in the guest agent would block the cleanup after it.
START_TIMEOUT = 90
ALLOW_RULE = 'allow id *:* label "GNOME_SETTINGS_DAEMON_RULE"'
STEPS = ("off-locked-plugged", "on-unlocked", "on-locked", "on-locked-plugged",
         "on-locked-keyboard", "on-locked-replugged", "on-after-unlock", "on-unlocked-plugged")


def sample(value, step, serial, elapsed):
    """One guest observation, narrowed to the policy and the plugged device."""
    sticks = [row for row in value["devices"] if serial and row["serial"] == serial]
    decision = None
    for line in value["decisions"]:
        match = re.match(r"\d+: (allow|block|reject) ", line)
        if match and serial and f'serial "{serial}"' in line:
            decision = match.group(1)
    return {"step": step, "elapsed": round(elapsed, 2), "serial": serial,
            "protection": value["settings"]["usb-protection"] == "true",
            "level": value["settings"]["usb-protection-level"].strip("'"),
            "parameter": value["parameter"], "allow_rule": any(ALLOW_RULE in rule for rule in value["rules"]),
            "locked": value["locked"] is True and value["screensaver_active"] is True,
            "unlocked": value["locked"] is False and value["screensaver_active"] is False,
            "session_is_locked": value["session_is_locked"],
            "power_save_mode": value["power_save_mode"],
            "stick": sticks[0] if len(sticks) == 1 else None, "decision": decision}


def admitted(value):
    stick = value["stick"]
    return (stick is not None and stick["authorized"] == 1 and bool(stick["interfaces"])
            and value["decision"] == "allow")


def refused(value):
    """Present, decided `block`, and without any interface in the kernel."""
    stick = value["stick"]
    return (stick is not None and stick["authorized"] == 0 and not stick["interfaces"]
            and value["decision"] == "block")


def opened(value):
    """gsd let USBGuard's own rules decide, with usb-protection off."""
    return not value["protection"] and value["allow_rule"] and value["parameter"] == "apply-policy"


def describe(value):
    if value is None:
        return "never observed"
    stick = value["stick"]
    return (f"InsertedDevicePolicy {value['parameter']}, USBGuard decision {value['decision']}, device "
            + (f"authorized={stick['authorized']} with {len(stick['interfaces'])} interfaces" if stick else "absent"))


def setup_state(value):
    return ", ".join(f"{key}={value[key]}" for key in ("protection", "allow_rule", "parameter", "locked", "unlocked",
                                                       "power_save_mode"))


def problems(report):
    """What the recorded run fails of the gate; [] when it holds."""
    start, stop = report["start"], report["stop"]
    if start is None:
        return ["USBGuard never started in the guest"]
    found = []
    # The disposition: neither installed by the image nor running until now.
    if start["shipped"]:
        found.append("the Marlin image ships usbguard, against the P-ST-04 disposition")
    if start["active_before"] or start["available_before"] is not False:
        found.append("USBGuard ran, or gsd reported it available, before the gate started it")
    if start["available"] is not True:
        found.append("gsd's UsbProtection plugin does not report the running USBGuard as available")
    baseline = {row["name"]: row["authorized"] for row in start["baseline"]}
    current = {row["name"]: row["authorized"] for row in start["devices"]}
    if not baseline or any(current.get(name) != value for name, value in baseline.items()):
        found.append(f"starting USBGuard changed devices already plugged in: {baseline} became {current}")

    steps = {step: [value for value in report["samples"] if value["step"] == step] for step in STEPS}
    last = {step: values[-1] if values else None for step, values in steps.items()}

    def require(step, ok, message):
        value = last[step]
        if value is None or not ok(value):
            found.append(f"{message} ({describe(value)})")

    def on(value):
        return value["protection"] and value["level"] == "lockscreen"
    require("off-locked-plugged",
            lambda value: (not value["protection"] and value["locked"]
                           and value["parameter"] == "apply-policy" and admitted(value)),
            "with usb-protection off, a device plugged in while locked was not admitted")
    require("on-unlocked",
            lambda value: (on(value) and value["unlocked"] and value["allow_rule"]
                           and value["parameter"] == "apply-policy"),
            "with usb-protection on and unlocked, the policy was not apply-policy with gsd's allow rule")
    require("on-locked", lambda value: on(value) and value["locked"] and value["parameter"] == "block",
            "InsertedDevicePolicy never became block on the locked session")

    def require_held(step, what):
        decided = [index for index, value in enumerate(steps[step]) if refused(value)]
        held = steps[step][decided[0]:] if decided else []
        if len(held) < 2 or not all(value["locked"] and value["parameter"] == "block" and refused(value)
                                    for value in held):
            found.append(f"{what} did not stay blocked ({describe(last[step])})")
        return held
    held = require_held("on-locked-plugged", "a device plugged in while locked")
    require("on-locked-keyboard",
            lambda value: (on(value) and value["locked"] and value["session_is_locked"]
                           and value["parameter"] == "block" and admitted(value)),
            "a keyboard plugged in while locked was not admitted under the block policy")
    held += require_held("on-locked-replugged", "a device plugged in while locked after the keyboard")
    locked = held + [last[step] for step in ("off-locked-plugged", "on-locked", "on-locked-keyboard") if last[step]]
    if not all(value["session_is_locked"] for value in locked):
        found.append("the session manager's SessionIsLocked was not true on the locked session")
    require("on-after-unlock", lambda value: not value["session_is_locked"],
            "the session manager's SessionIsLocked was not false after the unlock")
    require("on-after-unlock", lambda value: value["unlocked"] and value["parameter"] == "apply-policy",
            "InsertedDevicePolicy never returned to apply-policy after the unlock")
    require("on-after-unlock", refused, "the device blocked while locked was authorized by the unlock alone")
    require("on-unlocked-plugged", lambda value: on(value) and value["unlocked"] and admitted(value),
            "a device plugged in after the unlock was not admitted")
    if stop is None or not stop["restored"]:
        found.append(f"the guest was not restored: {(stop or {}).get('errors')}")
    return found


def run(qmp, agent, evidence, record, password_unlock, usb_bus):
    """Drive and record V-USB-PROTECTION, then leave USBGuard stopped and the
    session unlocked and lit. Raises only when that cleanup fails: the tour's
    own USB keyboard and tablet depend on it.

    `usb_bus` names the guest's USB bus from `info qtree` text.
    """
    report = {"start": None, "samples": [], "stop": None, "error": None,
              "setup_retry": None, "diagnostics": {}, "recovery": [], "recovery_note": None}
    begun, plugged, nodes = time.monotonic(), [], []

    def save():
        with open(os.path.join(evidence, "usb-protection.json"), "w") as stream:
            json.dump(report, stream, indent=2)

    def guest(action, *arguments, timeout=30):
        result = agent.run(action, *arguments, timeout=timeout)
        if "fixture_error" in result:
            raise RuntimeError(f"{action}: {result['fixture_error']}")
        return result

    def observe(step, serial=None):
        value = sample(guest("usbguard-observe"), step, serial, time.monotonic() - begun)
        report["samples"].append(value)
        return value

    def diagnose(when):
        """Keep the guest's journal tails since the gate began. This never
        raises: it must not change the verdict or skip the cleanup."""
        try:
            seconds = int(time.monotonic() - begun) + 1
            report["diagnostics"][when] = guest("usbguard-diagnose", str(seconds), timeout=START_TIMEOUT)
        except Exception as caught:
            report["diagnostics"][when] = {"error": f"{type(caught).__name__}: {caught}"[:600]}

    def look():
        """One recovery sample: is the session unlocked, and is it lit?"""
        observed = agent.run("inventory")
        if "state" not in observed:
            raise RuntimeError(f"no session snapshot: {observed}")
        state = observed["state"]
        report["recovery"].append({"elapsed": round(time.monotonic() - begun, 2), "locked": state.get("locked"),
                                   "power_save_mode": state.get("power_save_mode"),
                                   "rendered_frames": state.get("rendered_frames"), "sent": None})
        return report["recovery"][-1]

    def recover():
        """Leave the session unlocked and lit, with a fresh idle timer: the
        gate itself sends no input, so one key is sent even when it is lit."""
        current, typed, woken = look(), False, None
        deadline = time.monotonic() + RECOVER_TIMEOUT
        while not (typed or woken) or current["locked"] is not False or current["power_save_mode"] != 0:
            now = time.monotonic()
            if now >= deadline:
                raise RuntimeError(f"the session did not come back unlocked and lit after {GATE}: "
                                   f"locked={current['locked']} at PowerSaveMode {current['power_save_mode']}; "
                                   f"last sample {current}")
            if current["locked"] is True and not typed:
                # Only once: a second could land in the session the first unlocks.
                password_unlock()
                current["sent"], typed = "password", True
                deadline = time.monotonic() + RECOVER_TIMEOUT
            elif current["locked"] is False and (woken is None or now - woken >= WAKE_INTERVAL):
                # gsd-power may have blanked the output; only input lights it again.
                qmp.keys("ctrl")
                current["sent"], woken = "ctrl", now
            time.sleep(POLL)
            current = look()

    def until(step, predicate, timeout, serial=None):
        deadline = time.monotonic() + timeout
        while True:
            value = observe(step, serial)
            if predicate(value) or time.monotonic() >= deadline:
                return predicate(value)
            time.sleep(POLL)

    def plug():
        """Hotplug one empty USB disk; returns the serial that names it."""
        serial = f"TUNAUSB{len(nodes) + 1}"
        node = f"tuna-usbguard-disk-{len(nodes) + 1}"
        qmp.cmd("blockdev-add", driver="null-co", size=1 << 20, **{"node-name": node, "read-zeroes": True})
        nodes.append(node)
        qmp.cmd("device_add", driver="usb-storage", id=f"dev-{node}", bus=bus, drive=node, serial=serial)
        plugged.append(f"dev-{node}")
        return serial

    def plug_keyboard():
        """Hotplug one USB keyboard; returns the serial that names it."""
        serial, device = "TUNAUSBKBD1", "dev-tuna-usbguard-keyboard"
        qmp.cmd("device_add", driver="usb-kbd", id=device, bus=bus, serial=serial)
        plugged.append(device)
        return serial

    def unplug(serial):
        qmp.cmd("device_del", id=plugged[-1])
        plugged.pop()
        if not until("unplugged", lambda value: value["stick"] is None, DEVICE_TIMEOUT, serial):
            raise RuntimeError(f"USB device {serial} did not leave the guest")

    def lock(step):
        agent.run("lock-session")
        if not until(step, lambda value: value["locked"], LOCK_TIMEOUT):
            raise RuntimeError("loginctl lock-session never activated the screen saver")
        # It follows logind's LockedHint, so it can trail the screen saver.
        # problems() judges a value that never came.
        until(step, lambda value: value["session_is_locked"], LOCK_TIMEOUT)

    def hold_refused(step, serial):
        if until(step, refused, DEVICE_TIMEOUT, serial):
            deadline = time.monotonic() + HOLD
            while True:
                time.sleep(POLL)
                observe(step, serial)
                if time.monotonic() >= deadline:
                    break

    def drive():
        # The control: the same daemon, lock and device with the setting off.
        guest("usbguard-protection", "false")
        if not until("off-unlocked", opened, POLICY_TIMEOUT):
            report["setup_retry"] = {"last": report["samples"][-1], "opened": False}
            diagnose("off-unlocked")
            guest("usbguard-restart-plugin", timeout=START_TIMEOUT)
            if not until("off-unlocked-retry", opened, POLICY_TIMEOUT):
                raise RuntimeError("gsd never opened USBGuard's policy with usb-protection off: "
                                   + setup_state(report["samples"][-1]))
            report["setup_retry"]["opened"] = True
        lock("off-locked")
        serial = plug()
        until("off-locked-plugged", admitted, DEVICE_TIMEOUT, serial)
        unplug(serial)
        agent.run("unlock-session")
        if not until("off-unlock", lambda value: value["unlocked"], LOCK_TIMEOUT):
            raise RuntimeError("loginctl unlock-session never ended the screen saver")

        guest("usbguard-protection", "true")
        until("on-unlocked", lambda value: (value["protection"] and value["allow_rule"]
                                            and value["parameter"] == "apply-policy"), POLICY_TIMEOUT)
        lock("on-lock")
        if not until("on-locked", lambda value: value["parameter"] == "block", POLICY_TIMEOUT):
            return
        serial = plug()
        hold_refused("on-locked-plugged", serial)
        unplug(serial)
        keyboard = plug_keyboard()
        until("on-locked-keyboard", admitted, DEVICE_TIMEOUT, keyboard)
        unplug(keyboard)
        serial = plug()
        hold_refused("on-locked-replugged", serial)
        agent.run("unlock-session")
        until("on-after-unlock",
              lambda value: (value["unlocked"] and value["parameter"] == "apply-policy"
                             and not value["session_is_locked"]),
              LOCK_TIMEOUT + POLICY_TIMEOUT, serial)
        unplug(serial)
        serial = plug()
        until("on-unlocked-plugged", admitted, DEVICE_TIMEOUT, serial)
        unplug(serial)

    failing = True
    try:
        bus = usb_bus(qmp.cmd("human-monitor-command", **{"command-line": "info qtree"}))
        report["start"] = guest("usbguard-start", timeout=START_TIMEOUT)
        drive()
        # The cleanup's own verdict is not known yet.
        failing = bool(problems(report | {"stop": {"restored": True, "errors": []}}))
    except (OSError, RuntimeError, ValueError, KeyError) as caught:
        report["error"] = f"{type(caught).__name__}: {caught}"
    finally:
        for device in reversed(plugged):
            try:
                qmp.cmd("device_del", id=device)
            except RuntimeError:
                pass
        for node in nodes:
            # A node still releasing its device stays; it holds no storage.
            try:
                qmp.cmd("blockdev-del", **{"node-name": node})
            except RuntimeError:
                pass
        if failing:
            diagnose("failed")
        try:
            report["stop"] = guest("usbguard-stop", timeout=START_TIMEOUT)
        except (OSError, RuntimeError, ValueError) as caught:
            report["stop"] = {"restored": False, "errors": [f"{type(caught).__name__}: {caught}"]}
        save()

    # How the gate's steps left the session, before any input. It is not part
    # of the verdict (waking on unlock is V-UNLOCK-WAKE's subject), but input
    # must not hide a session left dark.
    try:
        before = look()
        if before["locked"] is False and before["power_save_mode"] not in (0, None):
            report["recovery_note"] = ("the session was unlocked but dark before recovery input "
                                       f"(PowerSaveMode {before['power_save_mode']})")
    except (OSError, RuntimeError, ValueError, KeyError) as caught:
        report["recovery_note"] = ("the session's state before recovery input is unknown: "
                                   f"{type(caught).__name__}: {caught}")[:300]
    notes = [report["recovery_note"]] if report["recovery_note"] else []
    if report["setup_retry"]:
        notes.insert(0, "setup retried once, gsd-usb-protection restarted after its policy did not open "
                        f"({setup_state(report['setup_retry']['last'])})")
    note = "".join(f"; note: {text}" for text in notes)
    found = ([report["error"]] if report["error"] else []) + problems(report)
    if found:
        record(GATE, False, "; ".join(found)[:900 - len(note)] + note)
    else:
        record(GATE, True,
               f"{report['start']['version']}, absent from the shipped image and started for this gate: with "
               "usb-protection off a USB disk plugged in while locked is admitted; at level lockscreen the lock "
               "sets InsertedDevicePolicy to block and a disk plugged in stays unauthorized with no interface, "
               "while SessionIsLocked is true and a USB keyboard plugged in is admitted; "
               "the unlock restores apply-policy without admitting it, and plugging in again does "
               "(lifecycle/usb-protection.json)" + note)

    # Whatever the verdict, the tour goes on from an unlocked, lit session.
    try:
        recover()
    finally:
        save()
    if not report["stop"]["restored"]:
        raise RuntimeError(f"USBGuard's changes to the guest were not undone: {report['stop']['errors']}")
