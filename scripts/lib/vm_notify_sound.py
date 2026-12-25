"""V-NOTIFY-SOUND on the marlin-vm lifecycle boot (#348, P-NT-03).

The per-app notification sound policy in the installed GDM/DRM session, where
the nested G-NOTIFY-SOUND has no installed image, player or sound card.

V-NOTIFY-APP's fixture apps send real Notify calls with a `sound-name` hint,
each inside its own capture of the monitor of the lane's HDA sink:

- the default app's banner shows and the monitor hears it;
- with that app's enable-sound-alerts off, and then with the global
  event-sounds off, the banner shows and the monitor is silent;
- an enable=false app, sending a normal and a critical notification, shows no
  banner and the monitor is silent;
- with the settings restored, the default app is heard again, so that a sink
  that died on the way cannot have passed the silent cases.
"""
import json
import os
import time

import vm_notify_app
from vm_notify_app import BANNERS, Banners, banner_names
from vm_shell_gates import SILENT_PEAK, capture_problems, hda_sink_problems, sound_audible

GATE = "V-NOTIFY-SOUND"
# name, app, urgency, the settings changed before it, whether its banner shows
# and whether it is heard. The changes add up from one case to the next.
CASES = (
    ("positive", "plain", "normal", (("event-sounds", "true"),), True, True),
    ("app-muted", "plain", "normal", (("sound-alerts", "false"),), True, False),
    ("events-off", "plain", "normal", (("sound-alerts", "true"), ("event-sounds", "false")), True, False),
    ("disabled", "off", "normal", (("event-sounds", "true"),), False, False),
    ("disabled-critical", "off", "critical", (), False, False),
    ("restored", "plain", "normal", (), True, True),
)
WORDS = {"positive": "Chime", "app-muted": "Muted", "events-off": "Silenced", "disabled": "Blocked",
         "disabled-critical": "Urgent", "restored": "Again"}
# The lane's hda-duplex card has no other output profile (PROFILE_CARD).
STEREO = "output:analog-stereo"
# A changed key reaches the shell before the next Notify.
SETTLE = 0.6
POLL = 0.25
# How long a disabled app's banner is looked for.
ABSENT_WATCH = 4
# A banner or a silent Notify must land this long before the capture ends, for
# its sound to fall inside it.
SOUND_MARGIN = 3
HEARD_TIMEOUT = 100


def texts(tag):
    return {name: (f"{word} title {tag}", f"{word} body {tag}") for name, word in WORDS.items()}


def output_problems(output):
    """Why the output is not the lane's own HDA card as booted."""
    found = hda_sink_problems(output["sink"])
    if output["usb_card"] is not None:
        found.append(f"a USB sound card is still plugged in: {output['usb_card']}")
    if not str(output["profile"]).startswith(STEREO):
        found.append(f"the default sink's card runs profile {output['profile']}, not {STEREO}")
    levels = output["channels"]
    if max(levels) - min(levels) > 1e-4:
        found.append(f"the sink's channels are unbalanced: {levels}")
    return found


def case_problems(name, case, banner, audible, title, defaults):
    heard, seconds = case.get("heard"), case.get("seconds")
    if heard is None or seconds is None:
        return [f"{name}: nothing was captured"]
    found = capture_problems(name, heard, defaults)
    samples = case.get("samples") or []
    if not samples:
        found.append(f"{name}: the banners were never read")
    elif banner and not any(title in sample for sample in samples):
        found.append(f"{name}: the banner never showed")
    elif not banner and any(title in sample for sample in samples):
        found.append(f"{name}: the disabled app showed a banner")
    # The latest the shell can have played: as its banner was seen, else as it
    # answered Notify.
    by = case.get("banner_at") if banner else case.get("sent_at")
    if by is None or by > seconds - SOUND_MARGIN:
        found.append(f"{name}: sent too late for the {seconds} s capture ({by} s into it) to prove anything")
    pcm = heard["pcm"]
    if audible and not sound_audible(heard):
        found.append(f"{name}: the sink's monitor peaked at {pcm['peak']} (RMS {pcm['rms']}), not a sound")
    elif not audible and pcm["peak"] > SILENT_PEAK:
        found.append(f"{name}: a sound played, the monitor peaked at {pcm['peak']}")
    return found


def problems(report):
    """What the recorded run fails of V-NOTIFY-SOUND; [] when it holds."""
    output = report["output"]
    if output is None:
        found = ["the sound output was never read"]
    else:
        found = output_problems(output)
        for name, _role, _urgency, _changes, banner, audible in CASES:
            case = report["cases"].get(name)
            if case is None:
                found.append(f"the {name} case never ran")
                continue
            found += case_problems(name, case, banner, audible, report["texts"][name][0], output["sink"]["defaults"])
    if report["stop"] is None or not report["stop"]["restored"]:
        found.append(f"the fixtures were not restored: {(report['stop'] or {}).get('errors')}")
    if report["sound_stop"] is None or report["sound_stop"]["errors"]:
        found.append(f"the sink was not restored: {(report['sound_stop'] or {}).get('errors')}")
    return found


class Sounds(Banners):
    """One notification inside one capture of the sink's monitor."""

    def sound(self, operation):
        # `heard` waits out the capture and may then spend sound_release's 45 s.
        return self.guest("gates-sound", operation, self.key, timeout=HEARD_TIMEOUT)

    def prove_case(self, name, role, urgency, changes, banner):
        for setting, value in changes:
            self.fixture(setting, value)
        if changes:
            time.sleep(SETTLE)
        title, body = self.report["texts"][name]
        case = self.report["cases"][name] = {"samples": [], "sent_at": None, "banner_at": None}
        self.nudge()
        case["seconds"] = self.sound("listen")["seconds"]
        sent = self.fixture("chime", role, title, body, urgency)
        returned = time.monotonic()
        case["sent_at"] = sent["into_capture"]
        if banner:
            tree = self.until(lambda tree: title in banner_names(tree), vm_notify_app.SHOW_TIMEOUT,
                              f"no banner for the {name} notification", BANNERS)
            if case["sent_at"] is not None:
                case["banner_at"] = round(case["sent_at"] + time.monotonic() - returned, 2)
            case["samples"].append(banner_names(tree))
        else:
            deadline = returned + ABSENT_WATCH
            while True:
                case["samples"].append(banner_names(self.dump(BANNERS)))
                if time.monotonic() >= deadline:
                    break
                time.sleep(POLL)
        # The sound, then the banner, end before the next capture starts.
        case["heard"] = self.sound("heard")
        if banner:
            self.left(name)


def run(qmp, agent, evidence, record, password_unlock):
    """Drive and record V-NOTIFY-SOUND, leaving the session unlocked and lit.

    Raises only when the fixtures' or the sink's cleanup, or the session's
    recovery, fails.
    """
    key = os.urandom(8).hex()
    report = {"names": {}, "texts": texts(key[:8]), "output": None, "cases": {}, "stop": None,
              "sound_stop": None, "error": None}
    sounds = Sounds(qmp, agent, report, "gates-notify-app", key)
    failures = (OSError, RuntimeError, ValueError, KeyError)
    try:
        report["output"] = sounds.sound("output")
        refused = output_problems(report["output"])
        if refused:
            raise RuntimeError("; ".join(refused))
        report["names"] = sounds.fixture("start")["names"]
        for name, role, urgency, changes, banner, _audible in CASES:
            sounds.prove_case(name, role, urgency, changes, banner)
    except failures as caught:
        report["error"] = f"{type(caught).__name__}: {caught}"
    finally:
        try:
            report["sound_stop"] = sounds.sound("stop")
        except failures as caught:
            report["sound_stop"] = {"errors": [f"{type(caught).__name__}: {caught}"]}
        try:
            report["stop"] = sounds.fixture("stop")
        except failures as caught:
            report["stop"] = {"restored": False, "errors": [f"{type(caught).__name__}: {caught}"]}
        with open(os.path.join(evidence, "notify-sound.json"), "w") as stream:
            json.dump(report, stream, indent=1)
    found = ([report["error"]] if report["error"] else []) + problems(report)
    if found:
        record(GATE, False, "; ".join(found)[:900])
    else:
        peaks = ", ".join(f"{name} {report['cases'][name]['heard']['pcm']['peak']}" for name, *_ in CASES)
        record(GATE, True,
               "real Notify calls with a sound-name from installed apps, heard on the monitor of the HDA sink: the "
               "default app's banner sounds; enable-sound-alerts=false and event-sounds=false keep the banner and "
               "are silent; an enable=false app shows no banner and is silent, also when critical; restored, it "
               f"sounds again (peaks: {peaks}; lifecycle/notify-sound.json)")

    vm_notify_app.recover(qmp, agent, password_unlock, GATE)
    if not report["stop"]["restored"] or report["sound_stop"]["errors"]:
        raise RuntimeError(f"{GATE}'s fixtures were not restored: {report['stop'].get('errors')}, "
                           f"{report['sound_stop']['errors']}")
