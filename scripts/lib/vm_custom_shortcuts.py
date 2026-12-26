"""V-CUSTOM-SHORTCUTS and V-NUMLOCK-PERSIST on the marlin-vm lifecycle boot
(#346, P-IN-06).

V-CUSTOM-SHORTCUTS adds a custom shortcut in the image's own GNOME Settings
(Keyboard, View and Customize Shortcuts, Custom Shortcuts) in the session
V-RESTART ends, presses it there, presses it again after that real reboot and
login with no setting touched, then removes it in Settings. Settings is driven
by real QMP key events to controls found by their accessible name and role;
custom-keybindings is only ever read, never written with gsettings.

V-NUMLOCK-PERSIST turns a remembered Num Lock on with a real key before the
same reboot; the next session's compositor must report it on.

The guest side is tuna-vm-wm-gates (wm-shortcut-* and wm-numlock-set). Both
classes have FocusPersist's contract: `before` in the session that is
restarted, `after` in the next one, `finish` whatever happened; none raises.
"""
import json
import os
import time

SETTINGS_APP = "org.gnome.Settings"
NAME = "tuna vm proof"
# What the probe installs: it appends one line to its output file per run.
COMMAND = "/home/tuna-test/tuna-vm-shortcut-probe"
CHORD = ("ctrl", "alt", "y")
SHOWN, SAVED = "Ctrl+Alt+Y", "<Control><Alt>y"
CONFLICT = "This key combination is already being used for"
# The accessible roles of the 51.0 panel's controls, by name.
CONTROLS = {"View and Customize Shortcuts": "button", "Custom Shortcuts": "button",
            "Add Shortcut…": "button", "Add Shortcut": "button", "Name": "text", "Command": "text",
            "Shortcut": "list item", "Add": "button", "Remove": "button", NAME: "list item"}
ROWS = ("button", "list item")
ADD_BUTTONS = ("Add Shortcut…", "Add Shortcut")
ACTION_TIMEOUT = 40
UI_TIMEOUT = 30
# gsd-media-keys grabs a chord through the shell some time after it starts or
# the setting changes; nothing on the image announces that it has.
SETTLE = 8
# A command that is going to run has run; a second or wrong run shows up.
RUN_TIMEOUT, QUIET = 15, 3
# Keys tried before a control counts as unreachable.
FOCUS_KEYS = 80
POLL = 0.5
FAILURES = (OSError, RuntimeError, ValueError, KeyError, TypeError)


class ProbeError(RuntimeError):
    """The guest probe ran and reported its own failure."""


def probe(agent, action, *arguments):
    result = agent.run(action, *arguments, timeout=ACTION_TIMEOUT)
    if "gates_error" in result:
        raise ProbeError(f"{action}: {result['gates_error']}")
    return result


def wait_for(predicate, message, timeout=UI_TIMEOUT):
    """The predicate's first true value."""
    deadline = time.monotonic() + timeout
    while True:
        value = predicate()
        if value:
            return value
        if time.monotonic() >= deadline:
            raise RuntimeError(message)
        time.sleep(POLL)


def mine(observed):
    """The saved shortcuts that run the gate's command."""
    return [row for row in observed["shortcuts"] if row["command"] == COMMAND]


def others(observed):
    return [row for row in observed["shortcuts"] if row["command"] != COMMAND]


def boot_problems(before, after):
    boots = [(value or {}).get("boot_id") for value in (before, after)]
    return [] if all(boots) and boots[0] != boots[1] else [f"the boot ID did not change: {boots}"]


class Persist:
    """What both gates share: a report, steps that never raise, one verdict."""

    def __init__(self, evidence, record, qmp):
        self.evidence, self.record, self.qmp = evidence, record, qmp
        self.recorded = self.ready = False

    def _attempt(self, step, agent):
        try:
            step(agent)
            return True
        except FAILURES as caught:
            self.report["errors"].append(f"{type(caught).__name__}: {caught}")
            return False

    def _still(self, name):
        self.qmp.frame(os.path.join(self.evidence, f"{self.PREFIX}-{name}.png"))

    def before(self, agent):
        self.ready = self._attempt(self._store, agent)
        if not self.ready:
            self.recover(agent)

    def after(self, agent):
        if self.ready:
            self._attempt(self._check, agent)
        self.recover(agent)

    def recover(self, agent):
        """Undo what the gate changed, if a usable connection is left."""
        if self.report["original"] is not None and not self.report["cleaned"] \
                and not getattr(agent, "poisoned", False):
            self._attempt(self._restore, agent)

    def finish(self):
        if self.recorded:
            return
        self.recorded = True
        with open(os.path.join(self.evidence, self.REPORT), "w") as stream:
            json.dump(self.report, stream, indent=2)
        found = self.report["errors"] + self.problems(self.report)
        self.record(self.GATE, not found, "; ".join(found)[:900] if found else self.passed())


def shortcut_problems(report):
    """What the recorded run fails of V-CUSTOM-SHORTCUTS; [] when it holds."""
    original, unadded, pressed = report["original"], report["unadded"], report["pressed"]
    if original is None or unadded is None:
        return ["the gate never reached Add"]
    found = []
    if mine(original):
        found.append(f"the gate's command already had a shortcut: {mine(original)}")
    if unadded["ran"] != 0:
        found.append(f"before Add the chord ran the command {unadded['ran']} times")
    added = [(row["name"], row["binding"]) for row in mine(pressed or {"shortcuts": []})]
    if added != [(NAME, SAVED)]:
        found.append(f"Add in Settings did not save one shortcut on {SAVED}: {added}")
    if pressed is None:
        return found + ["the added shortcut was never pressed"]
    if pressed["ran"] != 1:
        found.append(f"one press after Add ran the command {pressed['ran']} times")
    restarted, relogged, removed = report["restarted"], report["relogged"], report["removed"]
    if restarted is None or relogged is None:
        return found + ["the session after the restart never pressed the shortcut"]
    found += boot_problems(pressed, restarted)
    if mine(restarted) != mine(pressed):
        found.append(f"the shortcut changed after the reboot: {mine(restarted)}")
    if relogged["ran"] != pressed["ran"] + 1:
        found.append(f"one press after the login ran the command {relogged['ran'] - pressed['ran']} times")
    if removed is None:
        return found + ["the shortcut was never removed in Settings"]
    if mine(removed):
        found.append(f"Remove kept the shortcut: {mine(removed)}")
    if others(removed) != others(original):
        found.append(f"the other shortcuts changed: {others(original)} -> {others(removed)}")
    if removed["ran"] != relogged["ran"]:
        found.append("the chord still ran the command after Remove")
    if not report["cleaned"]:
        found.append("the gate's shortcut and command were not cleaned up")
    return found


class CustomShortcuts(Persist):
    GATE, PREFIX, REPORT = "V-CUSTOM-SHORTCUTS", "custom-shortcuts", "custom-shortcuts.json"
    problems = staticmethod(shortcut_problems)

    def __init__(self, evidence, record, qmp):
        super().__init__(evidence, record, qmp)
        self.report = {"original": None, "unadded": None, "pressed": None, "restarted": None, "relogged": None,
                       "removed": None, "cleaned": False, "errors": []}

    def passed(self):
        return (f"a custom shortcut added in the image's GNOME Settings ran nothing before Add and its command once "
                f"per {SHOWN} press before and after V-RESTART's reboot and login ({self.report['pressed']['boot_id']} "
                f"-> {self.report['restarted']['boot_id']}); removed in Settings, it left custom-keybindings and the "
                f"chord ran nothing (lifecycle/{self.REPORT})")

    # ---- the Keyboard panel -------------------------------------------------

    def _tree(self, agent):
        nodes = probe(agent, "wm-shortcut-tree")["nodes"]
        with open(os.path.join(self.evidence, f"{self.PREFIX}-{self.case}-a11y.json"), "w") as stream:
            json.dump(nodes, stream, indent=1)
        return nodes

    def _find(self, name, nodes):
        found = [(index, node) for index, node in enumerate(nodes)
                 if node["showing"] and node["name"] == name and node["role"] == CONTROLS[name]]
        if len(found) > 1:
            raise RuntimeError(f"{len(found)} showing controls are named {name}")
        return found[0] if found else None

    def _wait_control(self, agent, name, present=True):
        wait_for(lambda: (self._find(name, self._tree(agent)) is not None) == present,
                 f"{name} is {'not there' if present else 'still there'}")

    def _label(self, agent, start, control=None):
        """Whether a label starting so shows (inside the named control)."""
        nodes = self._tree(agent)
        inside = self._find(control, nodes) if control else None
        if control and inside is None:
            return False
        return any(node["showing"] and node["role"] == "label" and node["name"].startswith(start)
                   and (inside is None or inside[0] in node["ancestors"]) for node in nodes)

    def _focus(self, agent, name):
        """Reach the control with real keys only. Tab enters a list of
        shortcuts at one row and then leaves it: its rows take the arrows."""
        for _ in range(FOCUS_KEYS):
            nodes = self._tree(agent)
            control = self._find(name, nodes)
            if control is not None and control[1]["focused"]:
                return
            step = "tab"
            if control is not None and control[1]["role"] in ROWS:
                for index, node in enumerate(nodes):
                    if node["focused"] and node["role"] in ROWS and node["ancestors"] == control[1]["ancestors"]:
                        step = "down" if index < control[0] else "up"
            self.qmp.keys(step)
            time.sleep(0.2)
        raise RuntimeError(f"no key ever focused {name}")

    def _press(self, agent, name):
        """Return activates a row or a button (Space on a row starts a search)."""
        self._focus(agent, name)
        self.qmp.keys("ret")
        time.sleep(0.5)

    def _fill(self, agent, name, text):
        self._focus(agent, name)
        self.qmp.type_text(text)

    def _open(self, agent, case):
        """The Custom Shortcuts page; returns the name of its Add button."""
        self.case = case
        probe(agent, "wm-shortcut-settings", "open")
        wait_for(lambda: probe(agent, "wm-shortcut-observe")["focused_app_id"] == SETTINGS_APP,
                 "Settings never had the compositor's focus")
        self._press(agent, "View and Customize Shortcuts")
        self._press(agent, "Custom Shortcuts")

        def add_button():
            nodes = self._tree(agent)
            return next((name for name in ADD_BUTTONS if self._find(name, nodes)), None)
        return wait_for(add_button, "the Custom Shortcuts page has no Add button")

    def _close(self, agent):
        """Stop Settings, open or not. A lost connection cannot: the lane
        recovers on a new one."""
        if not getattr(agent, "poisoned", False):
            probe(agent, "wm-shortcut-settings", "close")
            time.sleep(1)

    def dismiss(self, agent):
        """For the lane, when `recover` lost its connection too: at least leave
        no window to take the power menu's keys."""
        self._attempt(self._close, agent)

    def _shows_chord(self, agent, control):
        wait_for(lambda: self._label(agent, SHOWN, control), f"{control} does not show {SHOWN}")

    def _add(self, agent):
        button = self._open(agent, "add")
        self._press(agent, button)
        self._fill(agent, "Name", NAME)
        self._fill(agent, "Command", COMMAND)
        self._press(agent, "Shortcut")
        wait_for(lambda: self._label(agent, "Enter the new shortcut"), "Settings does not ask for a chord")
        time.sleep(1)
        self.qmp.keys(*CHORD)
        self._shows_chord(agent, "Shortcut")
        if self._label(agent, CONFLICT):
            raise RuntimeError(f"Settings says {SHOWN} is already taken")
        self._still("captured")
        self._press(agent, "Add")
        self._wait_control(agent, "Command", present=False)
        self._shows_chord(agent, NAME)
        self._still("added")

    def _remove(self, agent):
        self._open(agent, "remove")
        self._press(agent, NAME)
        self._wait_control(agent, "Remove")
        self._press(agent, "Remove")
        self._wait_control(agent, "Command", present=False)
        self._wait_control(agent, NAME, present=False)
        self._still("removed")

    # ---- the steps ------------------------------------------------------------

    def _chord(self, agent, expected=None):
        """The session after one real press: once the command ran `expected`
        times in all, or after waiting for a run that should not happen."""
        self.qmp.keys(*CHORD)
        if expected is not None:
            deadline = time.monotonic() + RUN_TIMEOUT
            while probe(agent, "wm-shortcut-observe")["ran"] < expected and time.monotonic() < deadline:
                time.sleep(POLL)
        time.sleep(QUIET)
        return probe(agent, "wm-shortcut-observe")

    def _media_keys(self, agent):
        wait_for(lambda: probe(agent, "wm-shortcut-observe")["gsd_media_keys"], "gsd-media-keys is not running")
        time.sleep(SETTLE)

    def _store(self, agent):
        self.report["original"] = probe(agent, "wm-shortcut-observe")
        probe(agent, "wm-shortcut-fixture", "install")
        self._media_keys(agent)
        self.report["unadded"] = self._chord(agent)
        if self.report["unadded"]["ran"]:
            raise RuntimeError("before Add the chord already ran the command")
        try:
            self._add(agent)
        finally:
            self._close(agent)
        time.sleep(SETTLE)
        self.report["pressed"] = self._chord(agent, 1)

    def _check(self, agent):
        self._media_keys(agent)
        self.report["restarted"] = probe(agent, "wm-shortcut-observe")
        self._still("relogged")
        self.report["relogged"] = self._chord(agent, self.report["restarted"]["ran"] + 1)
        if not mine(self.report["restarted"]):
            raise RuntimeError("the shortcut was lost after the reboot")
        try:
            self._remove(agent)
        finally:
            self._close(agent)
        time.sleep(SETTLE)
        self.report["removed"] = self._chord(agent)

    def _restore(self, agent):
        """Close what a lost connection left open, remove what is left of the
        shortcut, in Settings, and the command."""
        self._close(agent)
        try:
            if mine(probe(agent, "wm-shortcut-observe")):
                try:
                    self._remove(agent)
                finally:
                    self._close(agent)
        finally:
            if not getattr(agent, "poisoned", False):
                left = mine(probe(agent, "wm-shortcut-observe"))
                probe(agent, "wm-shortcut-fixture", "remove")
                self.report["cleaned"] = not left


def numlock_on(observed):
    return (observed.get("keyboard") or {}).get("num_lock") is True


def numlock_saved(observed, on):
    keyboard = observed.get("keyboard") or {}
    return (keyboard.get("num_lock") is on and keyboard.get("numlock_saving") is False
            and observed["numlock_settings"]["numlock-state"] == str(on).lower())


def numlock_problems(report):
    """What the recorded run fails of V-NUMLOCK-PERSIST; [] when it holds."""
    stored, restarted = report["stored"], report["restarted"]
    if stored is None:
        return ["a remembered Num Lock was never turned on before the restart"]
    if restarted is None:
        return ["the session after the restart was never observed"]
    found = boot_problems(stored, restarted)
    if not numlock_on(restarted):
        found.append(f"Num Lock is not on in the session after the reboot: {restarted.get('keyboard')}")
    if not report["cleaned"]:
        found.append("the original Num Lock state and keys were not restored")
    return found


class NumlockPersist(Persist):
    GATE, PREFIX, REPORT = "V-NUMLOCK-PERSIST", "numlock-persist", "numlock-persist.json"
    problems = staticmethod(numlock_problems)

    def __init__(self, evidence, record, qmp):
        super().__init__(evidence, record, qmp)
        self.report = {"original": None, "stored": None, "restarted": None, "cleaned": False, "errors": []}

    def passed(self):
        return (f"Num Lock turned on by a real key with remember-numlock-state set is on in the compositor after "
                f"V-RESTART's reboot and login ({self.report['stored']['boot_id']} -> "
                f"{self.report['restarted']['boot_id']}); the original state is restored (lifecycle/{self.REPORT})")

    def _toggle(self, agent, on):
        self.qmp.keys("num_lock")
        wait_for(lambda: numlock_saved(probe(agent, "wm-shortcut-observe"), on),
                 f"Num Lock never turned {'on' if on else 'off'} and saved")

    def _store(self, agent):
        self.report["original"] = probe(agent, "wm-shortcut-observe")
        probe(agent, "wm-numlock-set", "remember-numlock-state", "true")
        # The real key, not a restored state, is what turns it on.
        if numlock_on(probe(agent, "wm-shortcut-observe")):
            self._toggle(agent, False)
        self._toggle(agent, True)
        self.report["stored"] = probe(agent, "wm-shortcut-observe")

    def _check(self, agent):
        """The restore is read off the compositor's loop, so it may land a
        little after the login."""
        deadline = time.monotonic() + UI_TIMEOUT
        while True:
            self.report["restarted"] = probe(agent, "wm-shortcut-observe")
            if numlock_on(self.report["restarted"]) or time.monotonic() >= deadline:
                break
            time.sleep(POLL)
        self._still("relogged")

    def _restore(self, agent):
        original = self.report["original"]
        was = numlock_on(original)

        def settled():
            keyboard = probe(agent, "wm-shortcut-observe").get("keyboard") or {}
            return keyboard.get("num_lock") is was and keyboard.get("numlock_saving") is False
        try:
            if numlock_on(probe(agent, "wm-shortcut-observe")) != was:
                self.qmp.keys("num_lock")
            wait_for(settled, "Num Lock never returned to its original state")
        finally:
            # The keys go back even when Num Lock itself would not.
            if not getattr(agent, "poisoned", False):
                for name in ("numlock-state", "remember-numlock-state"):
                    probe(agent, "wm-numlock-set", name, original["numlock_settings"][name])
        self.report["cleaned"] = (probe(agent, "wm-shortcut-observe")["numlock_settings"]
                                  == original["numlock_settings"])
