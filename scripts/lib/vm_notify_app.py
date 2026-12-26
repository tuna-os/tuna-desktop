"""V-NOTIFY-APP on the marlin-vm lifecycle boot (#348, P-NT-03).

The unlocked per-app notification policy in the installed GDM/DRM session,
where the nested G-NOTIFY-* gates have no installed image.

Four fixture apps (the guest probe's gates-notify-app) notify through the real
org.freedesktop.Notifications: `plain` keeps GNOME's default policy, `quiet`
has show-banners off, `off` has enable off and `forced` has force-expanded on.
Every absence is paired with the default app's banner or listed card:

- `plain`'s banner shows, collapsed: one body line and no action;
- `forced`'s banner opens expanded: more body lines and its action;
- `quiet`, and a critical notification from `off`, each sent behind a `plain`
  banner, show no banner while that one is up or after it left;
- the date menu lists `plain` and `quiet`, and nothing of `off` is anywhere in
  the shell's accessible tree, showing or not;
- switching `plain`'s enable off takes its listed notification away, while
  `quiet`'s stays.
"""
import json
import os
import time

GATE = "V-NOTIFY-APP"
ROLES = ("plain", "quiet", "off", "forced")
SHOW_TIMEOUT = 30
# A banner leaves four seconds after it dropped in, to an active user.
GONE_TIMEOUT = 30
# How long to keep looking once the control banner left: one queued behind it
# drops in at once and stays four seconds.
WATCH = 3
MENU_TIMEOUT = 15
RECOVER_TIMEOUT = 20
POLL = 0.25
SETTLE = 0.6
TREE_TRIES = 3
FIXTURE_TIMEOUT = 60
TREE_TIMEOUT = 75
BANNERS = "Notifications"
MENU = "Previous month"
ACTION = "Reply"
POLICY_STAGES = ("plain", "forced", "listed", "whole")
STAGES = (*POLICY_STAGES, "disabled")
# Where the pointer rests, as fractions of the output: off the banners.
AWAY = ((0.15, 0.80), (0.16, 0.80))


def texts(tag):
    """Every (title, body) the gate sends; synthetic, unique to this run. The
    bodies are long enough to wrap in a banner."""
    words = "with words enough to run well past one banner line " * 2
    # No text holds another: absences are judged by substring.
    return {key: (f"{word} title {tag}", f"{word} body {tag} {words}".strip())
            for key, word in (("plain", "Plain"), ("forced", "Forced"), ("control-quiet", "Beforequiet"),
                              ("quiet", "Quiet"), ("control-off", "Beforemuted"), ("off", "Disabled"))}


def showing(tree):
    return [node for node in tree["nodes"] if node.get("showing", True)]


def banner_names(tree):
    return [node["name"] for node in showing(tree) if node.get("toplevel") == BANNERS and node["name"]]


def names_shown(tree):
    return {node["name"] for node in showing(tree)}


def body_height(tree, body):
    heights = [node["extents"][3] for node in showing(tree)
               if node.get("toplevel") == BANNERS and node["name"] == body and node.get("extents")]
    return max(heights, default=0)


def policy_problems(report):
    """What the recorded banners, date menu and tree fail of the four policies."""
    found, trees, sent = [], report["trees"], report["texts"]
    missing = [stage for stage in POLICY_STAGES if stage not in trees]
    if missing:
        found.append(f"the {', '.join(missing)} trees were never read")
    for role, setting in (("quiet", "show-banners=false"), ("off", "enable=false")):
        control, title = sent[f"control-{role}"][0], sent[role][0]
        samples = report["watched"].get(role)
        if not samples or control not in samples[0]:
            found.append(f"the default app's banner never showed before the {setting} notification")
            continue
        if any(title in sample for sample in samples):
            found.append(f"the app with {setting} showed a banner")
        if control in samples[-1]:
            found.append(f"the watch for the {setting} app ended with the control banner still up, so it proves nothing")
    if "plain" in trees and "forced" in trees:
        line = body_height(trees["plain"], sent["plain"][1])
        tall = body_height(trees["forced"], sent["forced"][1])
        if sent["plain"][0] not in banner_names(trees["plain"]) or not line:
            found.append("the default app's banner shows no title and body")
        elif ACTION in banner_names(trees["plain"]):
            found.append("the default app's banner opened expanded")
        if ACTION not in banner_names(trees["forced"]) or not tall > line * 1.5:
            found.append(f"the force-expanded app's banner did not open expanded (body {tall} px, default {line} px)")
    newest, quiet = sent["control-off"][0], sent["quiet"][0]
    if "listed" in trees:
        listed = names_shown(trees["listed"])
        if MENU not in listed or newest not in listed:
            found.append("the date menu does not list the default app's notification")
        if quiet not in listed:
            found.append("the show-banners=false app's notification is not listed in the date menu")
    if "whole" in trees:
        tree = trees["whole"]
        if tree["lost"]:
            found.append(f"{len(tree['lost'])} nodes could not be read, so nothing is proved absent")
        for secret in (*sent["off"], report["names"].get("off")):
            holders = [node for node in tree["nodes"] if secret and any(
                secret in (node.get(field) or "") for field in ("name", "description", "text"))]
            if holders:
                found.append(f"the enable=false app's {secret!r} is in the accessible tree "
                             f"({'showing' if holders[0].get('showing') else 'not showing'})")
    return found


def problems(report):
    """What the recorded run fails of V-NOTIFY-APP; [] when it holds."""
    found, trees, sent = policy_problems(report), report["trees"], report["texts"]
    if "disabled" not in trees:
        found.append("the disabled trees were never read")
    else:
        quiet = sent["quiet"][0]
        listed = names_shown(trees["disabled"])
        plain = {sent[key][0] for key in ("plain", "control-quiet", "control-off")}
        if MENU not in listed or quiet not in listed:
            found.append("the date menu lost its other notification, so the disabled app's absence proves nothing")
        if plain & listed:
            found.append("the notification of an app then switched to enable=false is still listed")
    if report["stop"] is None or not report["stop"]["restored"]:
        found.append(f"the fixtures were not restored: {(report['stop'] or {}).get('errors')}")
    return found


class Banners:
    """The fixture apps of the guest probe's `action`, and what the shell
    shows of their notifications, recorded in `report`."""

    def __init__(self, qmp, agent, report, action, key):
        self.qmp, self.agent, self.report, self.action, self.key = qmp, agent, report, action, key
        self.nudges, self.opened = 0, False

    def guest(self, action, *arguments, timeout=FIXTURE_TIMEOUT):
        result = self.agent.run(action, *arguments, timeout=timeout)
        if "gates_error" in result:
            raise RuntimeError(f"{action}: {result['gates_error']}")
        return result

    def fixture(self, operation, *arguments):
        return self.guest(self.action, operation, self.key, *arguments)

    def nudge(self):
        """Pointer motion off the banners: a banner waits for an away user."""
        self.nudges += 1
        x, y = AWAY[self.nudges % 2]
        self.qmp.cmd("input-send-event", events=[
            {"type": "abs", "data": {"axis": axis, "value": int(at * 32767)}} for axis, at in (("x", x), ("y", y))])

    def dump(self, *frames):
        self.nudge()
        return self.guest("gates-a11y", *frames, timeout=TREE_TIMEOUT)

    def until(self, predicate, timeout, message, *frames):
        deadline = time.monotonic() + timeout
        while True:
            tree = self.dump(*frames)
            if predicate(tree):
                return tree
            if time.monotonic() >= deadline:
                raise RuntimeError(message)
            time.sleep(POLL)

    def notify(self, role, text, urgency="normal"):
        return self.fixture("send", role, *self.report["texts"][text], urgency)

    def banner(self, text):
        """The banner of the notification `text`, settled."""
        title = self.report["texts"][text][0]
        self.until(lambda tree: title in banner_names(tree), SHOW_TIMEOUT, f"no banner for the {text} notification",
                   BANNERS)
        time.sleep(SETTLE)
        return self.dump(BANNERS)

    def left(self, text):
        title = self.report["texts"][text][0]
        return self.until(lambda tree: title not in banner_names(tree), GONE_TIMEOUT,
                          f"the {text} banner never left", BANNERS)

    def watch(self, role, urgency):
        """Send `role`'s notification behind a default banner and record every
        banner until a while after that one left."""
        control = f"control-{role}"
        self.notify("plain", control)
        samples = self.report["watched"][role] = []
        title = self.report["texts"][control][0]
        self.until(lambda tree: title in banner_names(tree), SHOW_TIMEOUT, f"no banner for the {control} notification",
                   BANNERS)
        samples.append([title])
        self.notify(role, role, urgency)
        deadline, gone = time.monotonic() + GONE_TIMEOUT, None
        while True:
            names = banner_names(self.dump(BANNERS))
            samples.append(names)
            now = time.monotonic()
            if title not in names:
                gone = gone or now
                if now - gone >= WATCH:
                    return
            if now >= deadline:
                if gone is None:
                    raise RuntimeError(f"the {control} banner never left")
                return
            time.sleep(POLL)

    def menu(self, predicate):
        """The open date menu once `predicate` accepts it, or as it last was."""
        deadline = time.monotonic() + MENU_TIMEOUT
        while True:
            tree = self.dump()
            if predicate(names_shown(tree)) or time.monotonic() >= deadline:
                return tree
            time.sleep(POLL)

    def prove_policy(self):
        """Record the four policies' banners, then the date menu and the whole
        tree, leaving the menu open."""
        sent, trees = self.report["texts"], self.report["trees"]
        for role in ("plain", "forced"):
            self.notify(role, role)
            trees[role] = self.banner(role)
            self.left(role)
        self.watch("quiet", "normal")
        self.watch("off", "critical")
        self.qmp.keys("meta_l", "v")
        self.opened = True
        self.until(lambda tree: MENU in names_shown(tree), MENU_TIMEOUT, "Super+V never opened the date menu")
        newest, quiet = sent["control-off"][0], sent["quiet"][0]
        trees["listed"] = self.menu(lambda shown: {newest, quiet} <= shown)
        for _ in range(TREE_TRIES):
            trees["whole"] = self.guest("gates-a11y-whole", timeout=TREE_TIMEOUT)
            if not trees["whole"]["lost"]:
                break


def recover(qmp, agent, password_unlock, gate):
    """Whatever the verdict, the tour goes on from an unlocked, lit session."""
    def state():
        return agent.run("inventory")["state"]

    value = state()
    if value["locked"] is True:
        password_unlock()
    elif value["power_save_mode"] != 0:
        qmp.keys("ctrl")
    deadline = time.monotonic() + RECOVER_TIMEOUT
    while value["locked"] is not False or value["power_save_mode"] != 0:
        value = state()
        if time.monotonic() >= deadline:
            raise RuntimeError(f"the session did not come back unlocked and lit after {gate}: {value}")
        time.sleep(POLL)


def run(qmp, agent, evidence, record, password_unlock):
    """Drive and record V-NOTIFY-APP, leaving the session unlocked and lit.

    Raises only when the fixtures' cleanup or the session's recovery fails.
    """
    key = os.urandom(8).hex()
    report = {"names": {}, "texts": texts(key[:8]), "trees": {}, "watched": {}, "stop": None, "error": None}
    sent, trees = report["texts"], report["trees"]
    banners = Banners(qmp, agent, report, "gates-notify-app", key)
    try:
        report["names"] = banners.fixture("start")["names"]
        banners.prove_policy()
        newest, quiet = sent["control-off"][0], sent["quiet"][0]
        banners.fixture("enable", "plain", "false")
        trees["disabled"] = banners.menu(lambda shown: newest not in shown and quiet in shown)
    except (OSError, RuntimeError, ValueError, KeyError) as caught:
        report["error"] = f"{type(caught).__name__}: {caught}"
    finally:
        if banners.opened:
            qmp.keys("esc")
        try:
            report["stop"] = banners.fixture("stop")
        except (OSError, RuntimeError, ValueError, KeyError) as caught:
            report["stop"] = {"restored": False, "errors": [f"{type(caught).__name__}: {caught}"]}
        with open(os.path.join(evidence, "notify-app.json"), "w") as stream:
            json.dump(report, stream, indent=1)
    found = ([report["error"]] if report["error"] else []) + problems(report)
    if found:
        record(GATE, False, "; ".join(found)[:900])
    else:
        record(GATE, True,
               "real Notify calls from four installed apps in the unlocked session: the default app's banner opens "
               "collapsed, force-expanded's opens expanded; show-banners=false shows no banner but is listed in the "
               "date menu; enable=false shows no banner even when critical, and its name, title and body are nowhere "
               "in the shell's accessible tree; switching enable=false takes a listed notification away "
               "(lifecycle/notify-app.json)")

    recover(qmp, agent, password_unlock, GATE)
    if not report["stop"]["restored"]:
        raise RuntimeError(f"{GATE}'s fixtures were not undone: {report['stop']['errors']}")
