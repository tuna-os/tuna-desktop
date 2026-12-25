"""V-NOTIFY-SETTINGS on the marlin-vm lifecycle boot (#348, P-NT-03).

Real GNOME Settings Notifications panel writes, and what the installed shell
does with them. The other V-NOTIFY-* gates write the keys themselves.

Two fixture apps (the guest probe's gates-notify-panel) notify through the real
org.freedesktop.Notifications: `plain`, whose page is opened
in Settings, and `control`, left at GNOME's defaults. Each switch is clicked
with the pointer on GNOME Settings 51.0's own page of the app
(cc-app-notifications-page.blp) or of the panel (cc-notifications-panel.blp),
and the stored key is read back:

- "Show in notifications list" off takes the app's listed card out of the date
  menu, and its normal and critical notifications show no banner and no card;
- on again, it banners again;
- "Sound" off stores enable-sound-alerts=false for the one app, which still
  banners (V-NOTIFY-SOUND listens to what that key silences);
- "Show Content" on stores force-expanded: the app's banner opens expanded, the
  control's collapsed;
- the panel's "Do Not Disturb" on stores the global show-banners=false: neither
  app banners, both are listed; off, a banner shows again;
- "Show notifications above apps" off lists it without a banner;
- the lock screen's "Show Content" on (details-in-lock-screen), while its
  "Show Banners" is on, puts the app's title and body in the locked shell's
  accessible tree, and not the control's;
- "Show notifications on lock screen" off keeps its name, title and body out of
  the locked shell's accessible tree, while the control's source shows;
- the panel's "Lock Screen Notifications" off stores the global
  show-in-lock-screen=false: neither app's name, title or body is in the tree of
  a locked screen that is there, after both sends were answered; on again, the
  control's source shows.
"""
import json
import os
import time

import vm_notify_app
from vm_desktop_gates import GateError, widget_point
from vm_notify_app import (
    ACTION,
    BANNERS,
    MENU,
    TREE_TIMEOUT,
    TREE_TRIES,
    Banners,
    banner_names,
    body_height,
    names_shown,
)
from vm_notify_lock import FRAME, listed, lit
from vm_shell_gates import SETTINGS_APP_ID, labels_under

GATE = "V-NOTIFY-SETTINGS"
# The app whose page Settings writes, and the one left at GNOME's defaults.
APP, CONTROL = "plain", "control"
# The switches of the app's page, each told by its subtitle: two of them are
# titled "Show Banners". With the key each writes.
SWITCHES = {"enable": "Show in notifications list",
            "enable-sound-alerts": "Allow notification sounds from app",
            "show-banners": "Show notifications above apps",
            "force-expanded": "Include message details in notification banners",
            "show-in-lock-screen": "Show notifications on lock screen",
            "details-in-lock-screen": "Include message details on lock screen"}
# The panel's own row, without a subtitle: on stores the global
# show-banners=false.
DND, DND_LABEL = "do-not-disturb", "Do Not Disturb"
# And its other one, which stores the global show-in-lock-screen.
LOCK_ALL, LOCK_LABEL = "lock-screen-notifications", "Lock Screen Notifications"
WORDS = {"first": "Earlier", "kept": "Keptbefore", "control-off": "Keptoff", "off-normal": "Offnormal",
         "off-critical": "Offcritical", "again": "Backagain", "control-quiet": "Keptquiet", "quiet": "Unbannered",
         "sound": "Soundless", "content": "Opened", "content-control": "Stillfolded", "dnd": "Heldback",
         "dnd-control": "Heldtoo", "dnd-off": "Released",
         "locked-content": "Detailshown", "locked-content-control": "Detailfolded",
         "locked": "Lockhidden", "locked-control": "Lockshown",
         "locked-all": "Globalhidden", "locked-all-control": "Globalheld",
         "locked-back": "Laterhidden", "locked-back-control": "Globalback"}
# Each time the session is locked: both apps send, the app first.
LOCKS = ("locked-content", "locked", "locked-all", "locked-back")
# Long enough to wrap, so an expanded banner's body is the taller one.
LONG = ("content", "content-control")
FILLER = " with words enough to run well past one banner line" * 2
# How long to look for a banner under Do Not Disturb: one drops in at once and
# stays four seconds.
DND_WATCH = 6
# Sent by the app while its Notifications switch is off, or before.
DISABLED = ("first", "off-normal", "off-critical")
WRITE_TIMEOUT = 15
SWITCH_TIMEOUT = 30
# How long Settings, once started, may take to be on the accessibility bus.
REGISTER_TIMEOUT = 30
UNREGISTERED = "the application's accessibility root is not unique"
TAB_LIMIT = 120
LOCK_TIMEOUT = 15
LOCK_SHOW_TIMEOUT = 30
# How long the lock screen gets to show what it must not.
LOCK_WATCH = 6
POLL = 0.25
SETTLE = 0.6


def texts(tag):
    return {name: (f"{word} title {tag}", f"{word} body {tag}{FILLER if name in LONG else ''}")
            for name, word in WORDS.items()}


def switch_row(nodes, subtitle):
    """The one switch of the row with `subtitle`, or None. A switch's row is
    the switch itself or its nearest ancestor that holds any label. A switch
    inside a switch, as in AdwSwitchRow, is part of the outer one."""
    found, outer = [], None
    for index, node in enumerate(nodes):
        if outer is not None and node["depth"] > outer:
            continue
        outer = None
        if node["role"] != "switch":
            continue
        depth = outer = node["depth"]
        if node.get("description") == subtitle:
            found.append(node)
            continue
        labels = labels_under(nodes, index)
        for above in range(index - 1, -1, -1):
            if labels:
                break
            if nodes[above]["depth"] >= depth:
                continue
            depth = nodes[above]["depth"]
            labels = labels_under(nodes, above)
        if subtitle in labels:
            found.append(node)
    if len(found) > 1:
        raise GateError(f"{len(found)} switches are called {subtitle!r}")
    return found[0] if found else None


def labelled(nodes, label):
    """The one showing label `label`, or None."""
    found = [node for node in nodes if node["role"] == "label" and node["name"] == label]
    if len(found) > 1:
        raise GateError(f"{len(found)} labels read {label!r}")
    return found[0] if found else None


def focus_on(nodes, label):
    """Whether the keyboard focus is on the row that reads `label`."""
    for index, node in enumerate(nodes):
        if (node.get("focused") and node["role"] not in ("application", "frame", "window")
                and (label in (node["name"], node.get("description")) or label in labels_under(nodes, index))):
            return True
    return False


def menu_problems(report, stage, absent, present):
    """A date menu read: it lists the `present` texts and none of `absent`."""
    tree, sent = report["trees"].get(stage), report["texts"]
    if tree is None:
        return [f"{stage}: the date menu was never read"]
    shown = names_shown(tree)
    if MENU not in shown:
        return [f"{stage}: the date menu was not open"]
    found = [f"{stage}: the date menu does not list the {name} notification"
             for name in present if sent[name][0] not in shown]
    found += [f"{stage}: the date menu lists the {name} notification"
              for name in absent if set(sent[name]) & shown]
    return found


def watch_problems(report, stage, control, subjects):
    """The banners read from the control's until after it left."""
    samples, sent = report["watched"].get(stage), report["texts"]
    title = sent[control][0]
    if not samples or title not in samples[0]:
        return [f"{stage}: the control banner never showed"]
    found = [f"{stage}: the app showed a banner for the {name} notification"
             for name in subjects if any(sent[name][0] in sample for sample in samples)]
    if title in samples[-1]:
        found.append(f"{stage}: the watch ended with the control banner still up, so it proves nothing")
    return found


def content_problems(report):
    """The banners after Show Content was switched on, as V-NOTIFY-APP tells an
    expanded one from a collapsed one."""
    tree, control, sent = report["trees"].get("content"), report["trees"].get("content-control"), report["texts"]
    if tree is None or control is None:
        return ["content: the two banners were never read"]
    line = body_height(control, sent["content-control"][1])
    tall = body_height(tree, sent["content"][1])
    found = []
    if sent["content-control"][0] not in banner_names(control) or not line:
        found.append("content: the control app's banner shows no title and body")
    elif ACTION in banner_names(control):
        found.append("content: the control app's banner opened expanded")
    if ACTION not in banner_names(tree) or not tall > line * 1.5:
        found.append(f"content: the banner did not open expanded (body {tall} px, the control's {line} px)")
    return found


def dnd_problems(report):
    """Neither app banners under Do Not Disturb, though both notifications
    arrived, and a banner shows once it is off."""
    samples, sent = report["watched"].get("dnd"), report["texts"]
    found = []
    if not samples:
        found.append("dnd: the banners were never watched")
    else:
        found += [f"dnd: the app showed a banner for the {name} notification" for name in ("dnd", "dnd-control")
                  if any(sent[name][0] in sample for sample in samples)]
    found += menu_problems(report, "dnd", (), ("dnd", "dnd-control"))
    off = report["trees"].get("dnd-off")
    if off is None or sent["dnd-off"][0] not in banner_names(off):
        found.append("dnd: switched off again, no banner showed")
    return found


def holds(nodes, secret):
    return any(secret in (node.get(field) or "") for node in nodes for field in ("name", "description", "text"))


def lock_problems(report, stage):
    """A locked screen's tree. It shows the control app's source unless the
    global key is off, and the app's text only with its details on."""
    tree, handled = report["trees"].get(stage), report["handled"].get(stage)
    if tree is None:
        return [f"{stage}: the lock screen's tree was never read"]
    found, names, sent = [], report["names"], report["texts"]
    shown = listed(tree["nodes"])
    if tree["lost"]:
        found.append(f"{stage}: {len(tree['lost'])} nodes could not be read, so nothing is proved absent")
    if tree["scene"]["locked"] is not True:
        found.append(f"{stage}: the session was not locked")
    if not shown:
        found.append(f"{stage}: the lock screen showed nothing, so the absence proves nothing")
    if handled is None or len(handled) != 2:
        found.append(f"{stage}: the two sends were not both answered: {handled}")
    if stage != "locked-all" and names[CONTROL] not in [node["name"] for node in shown]:
        found.append(f"{stage}: the control app's source does not show")
    absent = [(CONTROL, secret) for secret in sent[f"{stage}-control"]]
    if stage == "locked-content":
        if not all(holds(shown, secret) for secret in sent[stage]):
            found.append(f"{stage}: the app's title and body are not on the lock screen")
    else:
        absent += [(APP, secret) for secret in (names[APP], *sent[stage])]
    if stage == "locked-all":
        absent.append((CONTROL, names[CONTROL]))
    return found + [f"{stage}: {secret!r} of the {role} app is in the accessible tree"
                    for role, secret in absent if holds(tree["nodes"], secret)]


def problems(report):
    """What the recorded run fails of V-NOTIFY-SETTINGS; [] when it holds."""
    found = []
    # What each step stores for the app and keeps for the control.
    for step, key, value, kept in (("disable", "enable", "false", "true"), ("enable", "enable", "true", "true"),
                                   ("sound-off", "enable-sound-alerts", "false", "true"),
                                   ("content-on", "force-expanded", "true", "false"),
                                   ("banners-off", "show-banners", "false", "true"),
                                   ("lock-content-on", "details-in-lock-screen", "true", "false"),
                                   ("lock-off", "show-in-lock-screen", "false", "true")):
        stored = report["written"].get(step)
        if stored is None or stored[APP][key] != value or stored[CONTROL][key] != kept:
            found.append(f"{step}: Settings' switch did not store {key}={value} for the one app: {stored}")
    for step, key, value in (("dnd-on", "show-banners", "false"), ("dnd-off", "show-banners", "true"),
                             ("lock-all-off", "show-in-lock-screen", "false"),
                             ("lock-all-on", "show-in-lock-screen", "true")):
        stored = report["written"].get(step)
        if stored is None or stored["global"][key] != value:
            found.append(f"{step}: the panel's switch did not store the global {key}={value}: {stored}")
    found += menu_problems(report, "before", (), ("first", "kept"))
    found += menu_problems(report, "removed", ("first",), ("kept",))
    found += watch_problems(report, "disabled", "control-off", ("off-normal", "off-critical"))
    found += menu_problems(report, "disabled", DISABLED, ("control-off",))
    again = report["trees"].get("again")
    if again is None or report["texts"]["again"][0] not in banner_names(again):
        found.append("switched on again, the app showed no banner")
    sound = report["trees"].get("sound")
    if sound is None or report["texts"]["sound"][0] not in banner_names(sound):
        found.append("with its sound switched off, the app showed no banner")
    found += content_problems(report)
    found += dnd_problems(report)
    found += watch_problems(report, "quiet", "control-quiet", ("quiet",))
    found += menu_problems(report, "quiet", (), ("quiet", "control-quiet"))
    for stage in LOCKS:
        found += lock_problems(report, stage)
    if report["stop"] is None or not report["stop"]["restored"]:
        found.append(f"the fixtures were not restored: {(report['stop'] or {}).get('errors')}")
    return found


class Panel(Banners):
    """The fixtures, and stock Settings on its Notifications panel."""

    # The nodes of the last tree read from Settings, kept in a failed run's
    # report: the gate's error alone does not say what Settings showed.
    settings_nodes = None

    def tree(self):
        """Settings' tree and the scene, waiting while Settings is not on the
        accessibility bus yet. Any other error is raised at once."""
        deadline = time.monotonic() + REGISTER_TIMEOUT
        while True:
            try:
                tree = self.fixture("tree")
                self.settings_nodes = tree["nodes"]
                return tree
            except RuntimeError as error:
                if UNREGISTERED not in str(error):
                    raise
                if time.monotonic() > deadline:
                    raise GateError(f"Settings never registered on the accessibility bus: {error}") from error
            time.sleep(POLL)

    def settings_window(self, tree):
        scene = tree["scene"]
        for window in scene.get("windows") or []:
            if window.get("id") == scene.get("focused") and window.get("app_id") == SETTINGS_APP_ID:
                return window
        return None

    def bring(self, find, label, what):
        """The point of `find`'s node once two reads in a row agree on it. A
        row scrolled out of the window is first focused by Tab, which scrolls
        it into view."""
        deadline, tabs, last = time.monotonic() + SWITCH_TIMEOUT, 0, None
        while True:
            tree = self.tree()
            window, node = self.settings_window(tree), find(tree["nodes"])
            point = None
            if window is not None and node is not None:
                try:
                    point = widget_point(window["rect"], node["extents"])
                except GateError:
                    if not focus_on(tree["nodes"], label):
                        if tabs >= TAB_LIMIT:
                            raise GateError(f"Tab never brought {what} into view")
                        tabs += 1
                        deadline = time.monotonic() + SWITCH_TIMEOUT
                        self.qmp.keys("tab")
            if point is not None and point == last:
                return point, node
            last = point
            if time.monotonic() > deadline:
                raise GateError(f"Settings never showed {what}, focused and on screen")
            time.sleep(POLL)

    def open_app(self, name):
        """Open the app's page from the list of the running Settings' panel."""
        self.tree()  # the wait for the bus is not part of bring's deadline
        point, _ = self.bring(lambda nodes: labelled(nodes, name), name, f"the row of {name!r}")
        self.qmp.click(*point)
        deadline = time.monotonic() + SWITCH_TIMEOUT
        while switch_row(self.tree()["nodes"], SWITCHES["enable"]) is None:
            if time.monotonic() > deadline:
                raise GateError(f"a click on {name!r} did not open its notification page")
            time.sleep(POLL)

    def back(self):
        """Pop the app's page (AdwNavigationView's Alt+Left)."""
        self.qmp.keys("alt", "left")
        deadline = time.monotonic() + SWITCH_TIMEOUT
        while True:
            nodes = self.tree()["nodes"]
            if switch_row(nodes, SWITCHES["enable"]) is None and switch_row(nodes, DND_LABEL) is not None:
                return
            if time.monotonic() > deadline:
                raise GateError("Alt+Left did not go back to the Notifications panel")
            time.sleep(POLL)

    def toggle(self, step, key, wanted):
        """Click the switch for `key`, on the app's page or the panel, and
        record what is stored."""
        label = {DND: DND_LABEL, LOCK_ALL: LOCK_LABEL}.get(key) or SWITCHES[key]
        point, node = self.bring(lambda nodes: switch_row(nodes, label), label, f"the {label!r} switch")
        if node["checked"] is wanted:
            raise GateError(f"the {label!r} switch already reads {'on' if wanted else 'off'}")
        self.qmp.click(*point)
        # Do Not Disturb is bound inverted to show-banners.
        name, value = {DND: ("show-banners", not wanted), LOCK_ALL: ("show-in-lock-screen", wanted)}.get(
            key, (key, wanted))
        value, deadline = "true" if value else "false", time.monotonic() + WRITE_TIMEOUT
        while True:
            observed = self.fixture("observe")
            stored = self.report["written"][step] = {**observed["settings"], "global": observed["global"]}
            row = stored["global" if key in (DND, LOCK_ALL) else APP]
            if row[name] == value:
                break
            if time.monotonic() > deadline:
                raise GateError(f"a click on the {label!r} switch never stored {name}={value}: {row}")
            time.sleep(POLL)
        time.sleep(SETTLE)

    def send(self, role, text, urgency="normal"):
        self.nudge()
        self.notify(role, text, urgency)

    def watched(self, stage, control, subjects):
        """Send the app's `subjects` behind a control banner and record every
        banner until a while after that one left."""
        self.send(CONTROL, control)
        title = self.report["texts"][control][0]
        self.until(lambda tree: title in banner_names(tree), vm_notify_app.SHOW_TIMEOUT,
                   f"no banner for the {control} notification", BANNERS)
        samples = self.report["watched"][stage] = [[title]]
        for text, urgency in subjects:
            self.send(APP, text, urgency)
        deadline, gone = time.monotonic() + vm_notify_app.GONE_TIMEOUT, None
        while True:
            names = banner_names(self.dump(BANNERS))
            samples.append(names)
            now = time.monotonic()
            if title not in names:
                gone = gone or now
                if now - gone >= vm_notify_app.WATCH:
                    return
            if now >= deadline:
                return
            time.sleep(POLL)

    def date_menu(self, stage, predicate):
        """Read the date menu under `predicate`, and close it again."""
        self.qmp.keys("meta_l", "v")
        self.opened = True
        self.until(lambda tree: MENU in names_shown(tree), vm_notify_app.MENU_TIMEOUT,
                   "Super+V never opened the date menu")
        self.report["trees"][stage] = self.menu(predicate)
        self.qmp.keys("esc")
        self.opened = False
        self.until(lambda tree: MENU not in names_shown(tree), vm_notify_app.MENU_TIMEOUT,
                   "Escape never closed the date menu")

    def shown_then_gone(self, role, text):
        self.send(role, text)
        tree = self.banner(text)
        self.left(text)
        return tree

    def held(self):
        """Send from both apps under Do Not Disturb and record the banners for
        longer than one would stay. The date menu then shows both arrived."""
        self.send(APP, "dnd")
        self.send(CONTROL, "dnd-control")
        samples = self.report["watched"]["dnd"] = []
        deadline = time.monotonic() + DND_WATCH
        while len(samples) < 2 or time.monotonic() < deadline:
            samples.append(banner_names(self.dump(BANNERS)))
            time.sleep(POLL)
        wanted = {self.report["texts"]["dnd"][0], self.report["texts"]["dnd-control"][0]}
        self.date_menu("dnd", lambda shown: wanted <= shown)

    def prove_panel(self):
        report, sent = self.report, self.report["texts"]
        first, kept = sent["first"][0], sent["kept"][0]
        # Each notification also registers its app, which lists it in the panel.
        self.shown_then_gone(APP, "first")
        self.shown_then_gone(CONTROL, "kept")
        self.date_menu("before", lambda shown: {first, kept} <= shown)
        # Once: the probe refuses a second start, and going back keeps it open.
        self.fixture("settings")
        self.open_app(report["names"][APP])
        self.toggle("disable", "enable", False)
        self.date_menu("removed", lambda shown: first not in shown and kept in shown)
        self.watched("disabled", "control-off", (("off-normal", "normal"), ("off-critical", "critical")))
        control = sent["control-off"][0]
        self.date_menu("disabled", lambda shown: control in shown)
        self.toggle("enable", "enable", True)
        report["trees"]["again"] = self.shown_then_gone(APP, "again")
        self.toggle("sound-off", "enable-sound-alerts", False)
        report["trees"]["sound"] = self.shown_then_gone(APP, "sound")
        # While Show Banners is still on: the row is insensitive after.
        self.toggle("content-on", "force-expanded", True)
        report["trees"]["content"] = self.shown_then_gone(APP, "content")
        report["trees"]["content-control"] = self.shown_then_gone(CONTROL, "content-control")
        self.back()
        self.toggle("dnd-on", DND, True)
        self.held()
        self.toggle("dnd-off", DND, False)
        report["trees"]["dnd-off"] = self.shown_then_gone(APP, "dnd-off")
        self.open_app(report["names"][APP])
        self.toggle("banners-off", "show-banners", False)
        self.watched("quiet", "control-quiet", (("quiet", "normal"),))
        wanted = {sent["quiet"][0], sent["control-quiet"][0]}
        self.date_menu("quiet", lambda shown: wanted <= shown)
        # While the lock screen's Show Banners is still on: the row is
        # insensitive after.
        self.toggle("lock-content-on", "details-in-lock-screen", True)
        self.fixture("close")

    def switch_in_settings(self, step, key, wanted):
        """Start Settings again, click one switch and close it."""
        self.fixture("settings")
        if key != LOCK_ALL:
            self.open_app(self.report["names"][APP])
        else:
            self.tree()  # the wait for the bus is not part of bring's deadline
        self.toggle(step, key, wanted)
        self.fixture("close")

    def prove_lock(self, stage):
        """Lock, send from both apps and read the whole tree once the control
        shows, or, with every app kept off, after a while. The app's goes
        first, so the shell has handled it by then."""
        # The closed date menu would keep what it lists, app name and all.
        self.fixture("clear")
        self.qmp.keys("meta_l", "l")
        deadline = time.monotonic() + LOCK_TIMEOUT
        while self.agent.run("inventory")["state"]["locked"] is not True:
            if time.monotonic() > deadline:
                raise GateError("Super+L never locked the session")
            time.sleep(POLL)
        self.report["handled"][stage] = [self.notify(APP, stage)["id"],
                                         self.notify(CONTROL, f"{stage}-control")["id"]]
        control = self.report["names"][CONTROL]
        watched, deadline = time.monotonic() + LOCK_WATCH, time.monotonic() + LOCK_SHOW_TIMEOUT
        while True:
            self.relight()
            tree = self.guest("gates-a11y", FRAME, timeout=TREE_TIMEOUT)
            if stage == "locked-all":
                if time.monotonic() >= watched:
                    break
            elif control in [node["name"] for node in listed(tree["nodes"])]:
                break
            elif time.monotonic() > deadline:
                raise GateError(f"{stage}: the lock screen never showed the control app's source")
            time.sleep(POLL)
        for _ in range(TREE_TRIES):
            self.relight()
            self.report["trees"][stage] = self.guest("gates-a11y-whole", timeout=TREE_TIMEOUT)
            if not self.report["trees"][stage]["lost"]:
                break

    def unlock(self, password_unlock):
        # While still locked, or what is listed would banner after the unlock.
        self.fixture("clear")
        vm_notify_app.recover(self.qmp, self.agent, password_unlock, GATE)

    def prove_locks(self, password_unlock):
        """The lock screen under each of its switches, unlocking between."""
        self.prove_lock("locked-content")
        self.unlock(password_unlock)
        self.switch_in_settings("lock-off", "show-in-lock-screen", False)
        self.prove_lock("locked")
        self.unlock(password_unlock)
        self.switch_in_settings("lock-all-off", LOCK_ALL, False)
        self.prove_lock("locked-all")
        self.unlock(password_unlock)
        self.switch_in_settings("lock-all-on", LOCK_ALL, True)
        self.prove_lock("locked-back")

    def relight(self):
        """A blanked shell draws nothing, and on the clock any key but Shift
        would lift the curtain."""
        if not lit(self.agent.run("inventory")["state"]):
            self.qmp.keys("shift")
            time.sleep(SETTLE)


def run(qmp, agent, evidence, record, password_unlock):
    """Drive and record V-NOTIFY-SETTINGS, leaving the session unlocked and lit.

    Raises only when the fixtures' cleanup or the session's recovery fails.
    """
    key = os.urandom(8).hex()
    report = {"names": {}, "texts": texts(key[:8]), "trees": {}, "watched": {}, "written": {},
              "handled": {}, "stop": None, "error": None}
    panel = Panel(qmp, agent, report, "gates-notify-panel", key)
    failures = (OSError, RuntimeError, ValueError, KeyError, GateError)
    try:
        report["names"] = panel.fixture("start")["names"]
        panel.prove_panel()
        panel.prove_locks(password_unlock)
    except failures as caught:
        report["error"] = f"{type(caught).__name__}: {caught}"
        report["failed_tree"] = panel.settings_nodes
    finally:
        if panel.opened:
            qmp.keys("esc")
        errors = []
        try:
            panel.fixture("close")
        except failures as caught:
            errors.append(f"Settings was not closed: {type(caught).__name__}: {caught}")
        # While still locked, or what is listed would banner after the unlock.
        try:
            report["stop"] = panel.fixture("stop")
        except failures as caught:
            report["stop"] = {"restored": False, "errors": [f"{type(caught).__name__}: {caught}"]}
        if errors:
            report["stop"] = {"restored": False, "errors": report["stop"]["errors"] + errors}
        with open(os.path.join(evidence, "notify-settings.json"), "w") as stream:
            json.dump(report, stream, indent=1)
    found = ([report["error"]] if report["error"] else []) + problems(report)
    if found:
        record(GATE, False, "; ".join(found)[:900])
    else:
        record(GATE, True,
               "switches clicked on GNOME Settings' page of an installed app: Notifications off takes its listed card "
               "out of the date menu and its normal and critical notifications give no banner or card; on again, it "
               "banners; Sound off stores enable-sound-alerts=false and it still banners; Show Content on opens its "
               "banner expanded, not the control's; the panel's Do Not Disturb holds both apps' banners back, lists "
               "both, and off banners again; Show Banners off lists it without one; the lock screen's Show Content on "
               "puts its title and body, not the second app's, in the locked shell's accessible tree; its "
               "lock-screen Show Banners off keeps its name and text out while the second app's source shows; the "
               "panel's Lock Screen Notifications off keeps both apps' names and text out, and on again the second "
               "app's source shows (lifecycle/notify-settings.json)")

    vm_notify_app.recover(qmp, agent, password_unlock, GATE)
    if not report["stop"]["restored"]:
        raise RuntimeError(f"{GATE}'s fixtures were not undone: {report['stop']['errors']}")
