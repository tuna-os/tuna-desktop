"""GNOME Settings' Multitasking page on the installed image (#337, P-WM-08).

Shared by its three marlin-vm gates:

  V-WORKSPACES-SETTINGS  the page's workspace controls, worked by real keys
                         beside a second virtual output (vm_app_integration.py runs it, on the
                         boot that has one); this module reads the page
  V-MULTITASKING-SETTINGS-APPS-EDGES
                         the page's App Switching and Window Resize controls, worked by
                         real keys (vm_app_integration.py runs it); this module judges them
  V-WORKSPACES-PERSIST   the three workspace keys and edge-tiling keep their values over
                         V-RESTART's real reboot and the next session's compositor applies
                         them; app switching's current-workspace-only is checked as a
                         stored value only

What a session applies is read from the compositor's own snapshot, never from
gsettings: GNOME's defaults for these keys are per-desktop overrides, which a
probe outside the session need not see.
"""
import json
import os
import time

SETTINGS_GATE = "V-WORKSPACES-SETTINGS"
PERSIST_GATE = "V-WORKSPACES-PERSIST"
APPS_EDGES_GATE = "V-MULTITASKING-SETTINGS-APPS-EDGES"

# Rows of GNOME Settings 51's page (cc-multitasking-panel.blp), top to bottom.
DYNAMIC, FIXED, COUNT = "Dynamic Workspaces", "Fixed Number of Workspaces", "Number of Workspaces"
PRIMARY_ONLY, ALL_DISPLAYS = "Workspaces on primary display only", "Workspaces on all displays"
EDGE_TILING = "Window Resize"
ALL_APPS, CURRENT_APPS = "Include apps from all workspaces", "Include apps from the current workspace only"
PAGE = ("Hot Corner", EDGE_TILING, DYNAMIC, FIXED, COUNT, PRIMARY_ONLY, ALL_DISPLAYS, ALL_APPS, CURRENT_APPS)

# The login to a compositor that has the shell's settings, and a key to it.
# The keys wm-multitasking sets; the other two go through wm-apps-edges.
WORKSPACE_KEYS = ("num-workspaces", "dynamic-workspaces", "workspaces-only-on-primary")
STORED_KEYS = ("edge-tiling", "current-workspace-only")

APPLY_TIMEOUT = 30
POLL = 0.5


def page_focus(nodes):
    """(title, role) of the keyboard focus in a preorder dump with depths: the
    page's row holding it, and the focused control's role. The title is None
    off the page's rows. A row is the nearest ancestor carrying exactly one of
    the page's titles, whichever node carries it; GTK may keep the mnemonic's
    underscore in one."""
    at = next((index for index, node in enumerate(nodes) if node.get("focused")), None)
    if at is None:
        return None, None
    role, start = nodes[at]["role"], at
    while True:
        titles = set()
        for index in range(start, len(nodes)):
            if index > start and nodes[index]["depth"] <= nodes[start]["depth"]:
                break
            titles.add(nodes[index]["name"].replace("_", ""))
        titles &= set(PAGE)
        if titles:
            return (titles.pop() if len(titles) == 1 else None), role
        start = next((index for index in range(start - 1, -1, -1)
                      if nodes[index]["depth"] < nodes[start]["depth"]), None)
        if start is None:
            return None, role


def in_silent_control(title, previous, key):
    """Whether an unmarked focus is in the control of the row `title`: `key`,
    pressed on the row `previous`, stepped into it. In main run 51658806339 the
    number row's text had the keyboard and the walk did not recognise it, so
    only the row it was entered from says where it is."""
    index = PAGE.index(title)
    if key == ("tab",):
        return previous in PAGE[max(index - 1, 0):index + 1]
    return key == ("shift", "tab") and previous in PAGE[index + 1:index + 2]


def switcher_items(nodes):
    """The named list items of a dump of the shell's showing nodes: while the
    app switcher is up, the apps it lists."""
    return [node["name"] for node in nodes if node["role"] == "list item" and node["name"]]


def switcher_problems(items, current_only):
    """How the switcher's `items` differ from Settings on the active workspace
    and, unless `current_only`, one other app from the other workspace."""
    wanted = 1 if current_only else 2
    if len(items) == wanted and sum("Settings" in name for name in items) == 1:
        return []
    return [f"the app switcher lists {items}, not Settings" + ("" if current_only else " and the other app")]


def edge_drop_problems(before, after, tiling, width):
    """How a window dropped on the left screen edge, `before` and `after` the
    drag, differs from tiled on the left half, or from floating at its size."""
    if tiling:
        held = after[0] == 0 and abs(after[2] - width / 2) <= 2 and after[3] > before[3]
        return [] if held else [f"the window is at {after}, not tiled on the left half of {width}"]
    held = after[2:] == before[2:] and after[0] < before[0]
    return [] if held else [f"the window went from {before} to {after}, not dropped floating at its size"]


def applied_values(scene):
    """The compositor's Multitasking state as the values gsettings takes."""
    state = scene["multitasking"]
    return {"num-workspaces": str(state["num_workspaces"]),
            "dynamic-workspaces": str(state["dynamic_workspaces"]).lower(),
            "workspaces-only-on-primary": str(state["workspaces_only_on_primary"]).lower()}


def value_problems(observed, values):
    """How an observation differs from `values`, fixed workspaces included."""
    scene = observed["scene"]
    problems = [f"the compositor applies {name} {value}, not {values[name]}"
                for name, value in applied_values(scene).items() if value != values[name]]
    if "edge-tiling" in values:
        tiling = str(scene["multitasking"]["edge_tiling"]).lower()
        if tiling != values["edge-tiling"]:
            problems.append(f"the compositor applies edge-tiling {tiling}, not {values['edge-tiling']}")
    count = len(scene["workspaces"] or [])
    if values["dynamic-workspaces"] == "false" and str(count) != values["num-workspaces"]:
        problems.append(f"{count} workspaces, not the fixed {values['num-workspaces']}")
    return problems


def stored_problems(observed, stored):
    """How what dconf stores of the STORED_KEYS differs from `stored`."""
    found = observed.get("apps_edges") or {}
    return [f"dconf stores {name} {found.get(name)!r}, not {stored[name]!r}"
            for name in STORED_KEYS if found.get(name) != stored[name]]


def persist_target(original, stored):
    """Fixed workspaces, with a count and a per-output choice the session does
    not have. When its workspaces are fixed already, those two still differ.
    Edge tiling is the opposite of what is applied, app switching of what is
    stored (unset is its default, false)."""
    return {"num-workspaces": "5" if original["num-workspaces"] == "3" else "3", "dynamic-workspaces": "false",
            "workspaces-only-on-primary": "false" if original["workspaces-only-on-primary"] == "true" else "true",
            "edge-tiling": "false" if original["edge-tiling"] == "true" else "true",
            "current-workspace-only": "false" if stored["current-workspace-only"] == "true" else "true"}


def persist_problems(report):
    """What the recorded run fails of V-WORKSPACES-PERSIST; [] when it holds."""
    found = []
    chosen = report["target"]

    def missed(observed):
        return value_problems(observed, chosen) + stored_problems(observed, chosen)
    if report["stored"] is None:
        found.append("the settings were never set before the restart")
    else:
        found += [f"before the restart: {problem}" for problem in missed(report["stored"])]
    if report["restarted"] is None:
        found.append("the session after the restart was never observed")
    else:
        boots = [(value or {}).get("boot_id") for value in (report["stored"], report["restarted"])]
        if not all(boots) or boots[0] == boots[1]:
            found.append(f"the boot ID did not change: {boots}")
        found += [f"after the restart: {problem}" for problem in missed(report["restarted"])]
    if (report["original"] is None or report["restored"] is None
            or value_problems(report["restored"], report["original"])
            or stored_problems(report["restored"], report["original_stored"])):
        found.append("the original settings were not restored")
    return found


class MultitaskingPersist:
    """V-WORKSPACES-PERSIST around V-RESTART, with PrivacyPersist's contract:
    `before` in the session that is restarted, `after` in the next one,
    `finish` whatever happened; none of them raises."""

    def __init__(self, evidence, record):
        self.evidence, self.record, self.recorded = evidence, record, False
        self.report = {"original": None, "original_stored": None, "target": None, "stored": None,
                       "restarted": None, "restored": None, "errors": []}

    @staticmethod
    def _ask(agent, *arguments, action="wm-multitasking"):
        result = agent.run(action, *arguments)
        if "gates_error" in result:
            raise RuntimeError(f"{action} {arguments[0]}: {result['gates_error']}")
        return result

    def _observe(self, agent, values):
        """The session once its compositor applies `values`, or at the deadline,
        with what dconf then stores. Just after a login its state file may not
        be there yet."""
        deadline = time.monotonic() + APPLY_TIMEOUT
        while True:
            try:
                observed = self._ask(agent, "observe")
            except RuntimeError:
                if time.monotonic() >= deadline:
                    raise
            else:
                if not value_problems(observed, values) or time.monotonic() >= deadline:
                    return {**observed, "apps_edges": self._ask(agent, "get", action="wm-apps-edges")}
            time.sleep(POLL)

    def _attempt(self, step, agent):
        try:
            step(agent)
            return True
        except (OSError, RuntimeError, ValueError, KeyError, TypeError) as caught:
            self.report["errors"].append(f"{type(caught).__name__}: {caught}")
            return False

    def _set(self, agent, values, stored):
        """Set the workspace keys of `values` and the dconf values `stored`."""
        refused = []
        writes = [("wm-multitasking", name, values[name]) for name in WORKSPACE_KEYS]
        writes += [("wm-apps-edges", name, stored[name]) for name in STORED_KEYS]
        for action, name, value in writes:  # every key, whatever one of them does
            try:
                self._ask(agent, "set", name, value, action=action)
            except (OSError, RuntimeError, ValueError) as error:
                refused.append(error)
        if refused:
            raise refused[0]
        return self._observe(agent, values)

    def _store(self, agent):
        scene = self._ask(agent, "observe")["scene"]
        stored = self._ask(agent, "get", action="wm-apps-edges")
        original = {**applied_values(scene), "edge-tiling": str(scene["multitasking"]["edge_tiling"]).lower()}
        target = persist_target(original, stored)
        self.report.update(original=original, original_stored=stored, target=target)
        self.report["stored"] = self._set(agent, target, target)

    def _check(self, agent):
        self.report["restarted"] = self._observe(agent, self.report["target"])

    def _restore(self, agent):
        self.report["restored"] = self._set(agent, self.report["original"], self.report["original_stored"])

    def before(self, agent):
        if not self._attempt(self._store, agent) and self.report["original"] is not None:
            self._attempt(self._restore, agent)

    def after(self, agent):
        if self.report["stored"] is not None:
            self._attempt(self._check, agent)
        # Also when `before` lost its connection before it could restore.
        if self.report["original"] is not None and self.report["restored"] is None:
            self._attempt(self._restore, agent)
        self.finish()

    def finish(self):
        if self.recorded:
            return
        self.recorded = True
        with open(os.path.join(self.evidence, "workspaces-persist.json"), "w") as stream:
            json.dump(self.report, stream, indent=2)
        found = self.report["errors"] + persist_problems(self.report)
        if found:
            self.record(PERSIST_GATE, False, "; ".join(found)[:900])
        else:
            target = self.report["target"]
            self.record(PERSIST_GATE, True,
                        f"after V-RESTART's reboot ({self.report['stored']['boot_id']} -> "
                        f"{self.report['restarted']['boot_id']}) the next session's compositor again has "
                        f"{target['num-workspaces']} fixed workspaces and workspaces-only-on-primary "
                        f"{target['workspaces-only-on-primary']} and edge-tiling {target['edge-tiling']}, and dconf "
                        f"still stores that and app switching's current-workspace-only "
                        f"{target['current-workspace-only']} (stored value only: the switcher's behaviour is not "
                        f"checked). Set in place of {self.report['original']} (dconf {self.report['original_stored']}), "
                        "which are restored (lifecycle/workspaces-persist.json)")
