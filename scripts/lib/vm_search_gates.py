"""Installed overview-search gates on the marlin-vm lifecycle boot (P-OV-04,
and the three V- gates P-ST-11).

docs/design/search-result-composition.md's composition rules on the real Marlin
session, against deterministic SearchProvider2 services. The guest probe
(packaging/marlin/vm-lane/tuna-vm-desktop-gates, `--search-provider`) installs
them as an app's package would: a desktop entry, a gnome-shell/search-providers
.ini and a bus name each. The query decides who answers what, and when:

  burst  unlisted, first by desktop id; answers after 1 s in SOURCES and CAPS
  dead   its bus name leaves the bus before FAIL
  empty  always answers with no results
  stuck  answers after 10 s, past the shell's 5 s call timeout
  tail   unlisted, after burst by desktop id; answers at once
  zlate  last by desktop id but first in sort-order; answers after 2 s or more
  shadow a second .ini for burst's desktop id, on its own bus name
  optin  DefaultDisabled in its .ini, so off until `enabled` names it

  J-SEARCH-COMPOSE-SOURCES   the app row, then one section per provider in
                             selection order, though they answer in reverse
  J-SEARCH-COMPOSE-CAPS      6 of 8 matching apps, 3 rows of a provider's 4 or 5
  J-SEARCH-COMPOSE-DEDUP     one provider per desktop id; an app that is also a
                             provider keeps its tile and its section
  J-SEARCH-COMPOSE-SLOW      apps and other providers show while a provider
                             hangs; it never gets a section and search goes on
  J-SEARCH-COMPOSE-FAIL      a loaded provider whose bus name is gone blocks no
                             other; its D-Bus error is recorded apart from a
                             provider that answered with nothing
  J-SEARCH-COMPOSE-ACTIVATE  Enter, a click on a row and a click on a section's
                             app icon each reach the provider that owns them
  J-SEARCH-COMPOSE-CANCEL    a newer query replaces the results, and the
                             older query's late answer never shows

Three settings of the session user, changed live and put back:

  V-SEARCH-DISABLE-EXTERNAL  disable-external on: a fresh search still shows
                             the app's tile, but no provider is asked or shows
                             a row; restored, the provider's row returns
  V-ICON-THEME               icon-theme names a fixture theme whose icon for
                             one app is solid magenta: the framebuffer inside
                             that app's tile gains a block of an icon's size in
                             the open search, and loses it once restored
  V-SEARCH-ENABLED           enabled names the DefaultDisabled provider: never
                             asked before, it is asked and shows its rows;
                             restored, neither, while another provider answers
                             the same query throughout

Every key and click is a QMP input event. The FlatPark builds of the suite apps
and a Flatpak sandbox's own activation are vm_suite_search.py's, on a report-only
leg, and so is J-SEARCH-COMPOSE-COMPASS.
Observations are pure functions, tested in scripts/tests/test_vm_search_gates.py.
"""
import re
import time

from vm_desktop_gates import HEIGHT, WIDTH, GateError, Gates, clip, contains
from vm_shell_gates import FRAME_LAYERS, ShellGates, canonical_role, layer_rect, node_point

# FAIL is last: it takes a provider's bus name away for good.
GATES = (*(f"J-SEARCH-COMPOSE-{name}" for name in ("SOURCES", "CAPS", "DEDUP", "SLOW", "ACTIVATE", "CANCEL")),
         "V-SEARCH-DISABLE-EXTERNAL", "V-ICON-THEME", "V-SEARCH-ENABLED", "J-SEARCH-COMPOSE-FAIL")
# crates/shell-gtk: overview.rs MAX_RESULTS, providers.rs MAX_ROWS and CALL_TIMEOUT_MS.
APP_TILES, PROVIDER_ROWS, CALL_TIMEOUT_S = 6, 3, 5
# Selection order: sort-order's zlate, then the unlisted ones by desktop id.
ORDER = ("Zlate", "Burst", "Tail")
ICONS = {"Zlate": "Vmsource Zlate", "Burst": "Vmdedup Burst", "Tail": "Vmsource Tail"}
# What arm() waits for; not `optin`, which is off until V-SEARCH-ENABLED.
LOADED = {"burst", "dead", "empty", "stuck", "tail", "zlate"}
ICON_TILE = "Vmicon Tile"
OPT_IN_TILE = "Vmoptin Optin"
# The nested G-ICON-THEME's bounds (scripts/lib/icon-block.py): the sides of an
# app icon, and the magenta pixels that are not one.
ICON_SIDES, STRAY_PIXELS, REDRAW_SECONDS = range(48, 161), 50, 15


# ---- observations (scripts/tests/test_vm_search_gates.py) ------------------

def buttons(nodes):
    """The search surface's buttons as (name, extents), top to bottom. GTK's
    nested double exposure of one control counts once, at its innermost;
    two separate buttons with one name stay two."""
    found = {(n["name"], tuple(n["extents"])) for n in nodes
             if n.get("toplevel") == "Search" and canonical_role(n.get("role")) == "push button"}
    inner = [(name, rect) for name, rect in found
             if not any(other == name and r != rect and contains(rect, r) for other, r in found)]
    return sorted(inner, key=lambda b: (b[1][1], b[1][0]))


def rows(shown, source, query):
    """The result names `source` shows for `query`, top to bottom."""
    return [name for name, _ in shown if re.fullmatch(rf"{source} {query} \d+", name)]


def wanted(source, query, count):
    return [f"{source} {query} {n}" for n in range(1, count + 1)]


def order_problems(shown, query):
    """The app row above every section, and the sections in ORDER, each with its
    app icon and none reaching into the next."""
    tiles = [rect for name, rect in shown if name.startswith("Vmcompose Tile")]
    if not tiles:
        return ["no app row"]
    problems, above, bottom = [], "the app row", max(r[1] + r[3] for r in tiles)
    for source in ORDER:
        body = [rect for name, rect in shown if name in rows(shown, source, query)]
        icon = [rect for name, rect in shown if name == ICONS[source]]
        if not body or len(icon) != 1:
            problems.append(f"{source}'s section has {len(body)} rows and {len(icon)} app icons")
            continue
        section = body + icon
        if min(r[1] for r in section) < bottom:
            problems.append(f"{source}'s section is not below {above}")
        above, bottom = f"{source}'s section", max(r[1] + r[3] for r in section)
    return problems


def picked(events, event, query=None, role=None):
    return [e for e in events if e["event"] == event and (query is None or e.get("query") == query)
            and (role is None or e["role"] == role)]


def cap_problems(shown, events, query):
    problems = []
    tiles = [name for name, _ in shown if name.startswith("Vmcompose Tile")]
    if len(tiles) != APP_TILES or len(set(tiles)) != APP_TILES:
        problems.append(f"the app row shows {sorted(tiles)}, not {APP_TILES} of the 8 matching apps")
    for source in ORDER:
        got = rows(shown, source, query)
        if got != wanted(source, query, PROVIDER_ROWS):
            problems.append(f"{source} shows {got}, not its first {PROVIDER_ROWS}")
        offered = [e["count"] for e in picked(events, "answered", query, source.lower())]
        if not offered or min(offered) <= PROVIDER_ROWS:
            problems.append(f"{source} offered {offered}, not more than the cap")
    return problems


def dedup_problems(shown, events, query):
    problems = []
    both = [rect for name, rect in shown if name == ICONS["Burst"]]
    if len(both) != 2:
        problems.append(f"the app that is also a provider shows {len(both)} times, not as a tile and a section")
    got = rows(shown, "Burst", query)
    if got != wanted("Burst", query, 1):
        problems.append(f"its section shows {got}")
    if rows(shown, "Shadow", query) or picked(events, "asked", role="shadow"):
        problems.append("a second provider file for the same desktop id was searched")
    return problems


def external_on_problems(shown, _events, query):
    """The provider's own row shows, beside the tile the caller waited for."""
    got = rows(shown, "Burst", query)
    return [] if got == wanted("Burst", query, 1) else [f"the provider shows {got}, not its one row"]


def external_off_problems(shown, events, query):
    """With disable-external on, the app's tile is the only thing the search
    shows of it, and no provider was asked anything."""
    problems = []
    tiles = [name for name, _ in shown if name == ICONS["Burst"]]
    if len(tiles) != 1:
        problems.append(f"the app shows {len(tiles)} times, not as its tile alone")
    got = [name for name, _ in shown if re.fullmatch(rf"\w+ {query} \d+", name)]
    if got:
        problems.append(f"provider rows still show: {got}")
    asked = sorted({e["role"] for e in picked(events, "asked")})
    if asked:
        problems.append(f"the providers {asked} were still asked")
    return problems


def control_problems(shown, query):
    """The ordinary provider's row shows, so the search did reach providers."""
    got = rows(shown, "Tail", query)
    return [] if got == wanted("Tail", query, 1) else [f"the control provider shows {got}, not its one row"]


def enabled_off_problems(shown, events, query):
    """The opt-in provider is off: its app shows as a tile alone, without rows,
    and it was not asked, though another provider answered."""
    problems = control_problems(shown, query)
    tiles = [name for name, _ in shown if name == OPT_IN_TILE]
    if len(tiles) != 1:
        problems.append(f"the app shows {len(tiles)} times, not as its tile alone")
    got = rows(shown, "Optin", query)
    if got:
        problems.append(f"the opt-in provider's rows still show: {got}")
    if picked(events, "asked", role="optin"):
        problems.append("the opt-in provider was still asked")
    return problems


def enabled_on_problems(shown, events, query):
    """The opt-in provider is on: asked for this query, its rows show."""
    problems = control_problems(shown, query)
    got = rows(shown, "Optin", query)
    if got != wanted("Optin", query, 2):
        problems.append(f"the opt-in provider shows {got}, not its two rows")
    if not picked(events, "asked", query, "optin"):
        problems.append("the opt-in provider was never asked")
    return problems


def tile_rect(tree, name):
    """The one button `name` on screen: its layer's origin plus its extents."""
    found = [rect for label, rect in buttons(tree["nodes"]) if label == name]
    if len(found) != 1:
        raise GateError(f"the tile {name!r} shows {len(found)} times, not once")
    layer, (x, y, w, h) = layer_rect(tree["scene"], FRAME_LAYERS["Search"]), found[0]
    rect = clip([layer[0] + x, layer[1] + y, w, h])
    if w <= 0 or h <= 0 or rect[2:] != [w, h]:
        raise GateError(f"the tile {name!r} at {rect} is not wholly on the output")
    return rect


def magenta(image, rect):
    """(side of the largest solid magenta square, magenta pixels) in `rect`."""
    width, height, data = image
    if (width, height) != (WIDTH, HEIGHT):
        raise GateError(f"the framebuffer is {(width, height)}, not {(WIDTH, HEIGHT)}")
    x, y, w, h = rect
    side, total, above = 0, 0, [0] * (w + 1)
    for line in range(y, y + h):
        # Each entry is the side of the solid square ending at that pixel.
        row = [0] * (w + 1)
        for column in range(1, w + 1):
            offset = (line * width + x + column - 1) * 3
            red, green, blue = data[offset:offset + 3]
            if red >= 230 and green <= 25 and blue >= 230:
                row[column] = 1 + min(above[column - 1], above[column], row[column - 1])
                total += 1
        side, above = max(side, *row), row
    return side, total


def prompt_problems(events, query, shown_at, asked_role):
    """Results showing at `shown_at` came within one call timeout of the query,
    so nothing waited for a provider to time out."""
    asked = picked(events, "asked", query, asked_role)
    if len(asked) != 1:
        return [f"{asked_role} was asked {len(asked)} times for {query!r}, not once"]
    waited = shown_at - asked[0]["t"]
    return [] if waited < CALL_TIMEOUT_S else [
        f"the other results were first seen {waited:.1f} s after the query, not within {CALL_TIMEOUT_S} s"]


def activation_problems(events, event, role, args):
    """Exactly one activation reached any provider: this one."""
    got = [(e["event"], e["role"], e["args"]) for e in events if e["event"] in ("activated", "launched")]
    return [] if got == [(event, role, args)] else [f"the providers received {got}, not {event} {role} {args}"]


def raced(events, old, new, role):
    """The older query's last answer came after the newer query was asked."""
    answered, asked = picked(events, "answered", old, role), picked(events, "asked", new, role)
    return bool(answered and asked) and answered[-1]["t"] > asked[-1]["t"]


# ---- the gates -------------------------------------------------------------

class SearchGates(ShellGates):
    def __init__(self, qmp, agent, out, record, read_ppm):
        Gates.__init__(self, qmp, agent, out, record, read_ppm, name="search-gates")
        self.since = 0.0
        self.composition = None
        self.icon_theme = None
        self.opt_in = None

    def rest(self):
        try:
            self.leave()
        except Exception:  # noqa: BLE001 - the failed gate's own message is the record
            return

    def leave(self):
        """Escape clears a running search; the next closes the overview."""
        for _ in range(3):
            if not self.state()["scene"]["overview_open"]:
                return
            self.qmp.keys("esc")
            time.sleep(0.6)
        self.wait(lambda v: not v["scene"]["overview_open"], 10, "Escape did not close the overview")

    def events(self):
        """The providers' log since the last `ask`."""
        return [e for e in self.guest("gates-search", "read", self.key)["events"] if e["t"] >= self.since]

    def await_events(self, predicate, timeout, message):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            events = self.events()
            if predicate(events):
                return events
            time.sleep(0.3)
        self.save(f"events-timeout-{len(self.log):03d}.json", events)
        raise GateError(message)

    def ask(self, query):
        """A fresh overview search, typed."""
        self.leave()
        self.open_overview()
        time.sleep(0.5)
        self.since = self.guest("gates-search", "read", self.key)["now"]
        self.qmp.type_text(query)

    def showing(self, names, message, timeout=20):
        """The first tree in which every one of `names` is a button."""
        return self.see(lambda nodes: set(names) <= {name for name, _ in buttons(nodes)}, message, "Search",
                        timeout=timeout, interval=0.1)

    def settled(self, names, message):
        """The tree once `names` show and the layout has stopped moving."""
        self.showing(names, message)
        before = None
        for _ in range(10):
            time.sleep(0.3)
            tree = self.dump("Search")
            if buttons(tree["nodes"]) == before:
                return tree
            before = buttons(tree["nodes"])
        raise GateError("the search results never stopped moving")

    def absent(self, names, message, samples=3):
        for _ in range(samples):
            shown = [name for name, _ in buttons(self.dump("Search")["nodes"])]
            if set(names) & set(shown):
                raise GateError(f"{message}: {sorted(set(names) & set(shown))}")
            time.sleep(0.5)

    def finish(self, name, evidence, problems):
        self.save(f"{name}.json", evidence)
        self.leave()
        if problems:
            raise GateError("; ".join(problems))

    def arm(self):
        """Search until the shell has loaded every provider: it reloads them
        on its own time after the settings and the app list change."""
        asked = set()
        for _ in range(10):
            self.ask("vmready")
            time.sleep(1.5)
            asked = {e["role"] for e in picked(self.events(), "asked", "vmready")}
            if LOADED <= asked:
                return self.leave()
        raise GateError(f"the shell only ever searched {sorted(asked)} of the providers {sorted(LOADED)}")

    def composed(self):
        """One settled search with all three answering, for SOURCES and CAPS."""
        if self.composition is None:
            query = "vmcompose"
            self.ask(query)
            tree = self.settled([f"{source} {query} 1" for source in ORDER],
                                "the three providers' results never all showed")
            self.frame("composed")
            self.composition = (buttons(tree["nodes"]), self.events())
            self.save("composed.json", {"buttons": self.composition[0], "events": self.composition[1]})
            self.leave()
        return self.composition

    def sources(self):
        shown, events = self.composed()
        problems = order_problems(shown, "vmcompose")
        answered = [e["role"] for e in picked(events, "answered", "vmcompose") if e["count"]]
        if answered != ["tail", "burst", "zlate"]:
            problems.append(f"the providers answered in the order {answered}, so the positions prove nothing")
        if problems:
            raise GateError("; ".join(problems))
        return ("the app row is first, then one section per provider: the one in sort-order, then the unlisted ones "
                "by desktop id, though they answered in the reverse order (search-gates/composed.json)")

    def caps(self):
        shown, events = self.composed()
        problems = cap_problems(shown, events, "vmcompose")
        if problems:
            raise GateError("; ".join(problems))
        return (f"{APP_TILES} of 8 matching apps show, and the first {PROVIDER_ROWS} rows of providers offering 4 "
                "and 5, every section keeping its place (search-gates/composed.json)")

    def dedup(self):
        query = "vmdedup"
        self.ask(query)
        tree = self.settled(wanted("Burst", query, 1), "the provider app's own result never showed")
        shown, events = buttons(tree["nodes"]), self.events()
        self.finish("dedup", {"buttons": shown, "events": events}, dedup_problems(shown, events, query))
        return ("an app that is also a provider keeps its tile and its section, and a second provider file for its "
                "desktop id is never searched (search-gates/dedup.json)")

    def slow(self):
        query = "vmstuck"
        others = ["Vmstuck Tile", *wanted("Burst", query, 2), *wanted("Tail", query, 2)]
        hung = wanted("Stuck", query, 2)
        self.ask(query)
        tree = self.showing(others, "the app and the other providers never showed beside a hanging one")
        problems = prompt_problems(self.events(), query, tree["time"], "stuck")
        events = self.await_events(lambda e: picked(e, "answered", query, "stuck"), 20,
                                   "the slow provider's own late answer never came")
        self.absent(hung, "the provider that answered after its timeout got a section")
        kept = [name for name, _ in buttons(self.dump("Search")["nodes"])]
        if not set(others) <= set(kept):
            problems.append(f"after the timeout only {kept} still show")
        # Still usable: the same overview clears and runs another search.
        self.qmp.keys("esc")
        self.wait(lambda v: v["scene"]["overview_open"] and not v["scene"]["overview_search"], 10,
                  "Escape did not clear the search with the overview open")
        self.qmp.type_text("vmdedup")
        self.showing(wanted("Burst", "vmdedup", 1), "the overview did not search again after a provider hung")
        self.finish("slow", {"shown": tree, "events": events}, problems)
        return (f"with one provider hanging, the app and two other providers show within {CALL_TIMEOUT_S} s; its "
                "answer after 10 s shows no section, and the same overview searches again (search-gates/slow.json)")

    def activate(self):
        query, problems, log = "vmopen", [], {}
        shown = [*wanted("Zlate", query, 3), *wanted("Tail", query, 2)]
        # Tail answers first and stays the default when zlate shows above it (#1759).
        steps = (("enter", None, ("activated", "tail", [f"{query}:1", [query]])),
                 ("row", f"Zlate {query} 2", ("activated", "zlate", [f"{query}:2", [query]])),
                 ("icon", ICONS["Zlate"], ("launched", "zlate", [[query]])))
        for step, target, (event, role, args) in steps:
            self.ask(query)
            tree = self.settled(shown, "the two providers' results never both showed")
            if target is None:
                self.qmp.keys("ret")
            else:
                self.qmp.click(*node_point(tree["nodes"], target, tree["scene"], "Search",
                                           roles=("push button",)))
            log[step] = self.await_events(lambda e: picked(e, "activated") or picked(e, "launched"), 15,
                                          f"{step}: no provider was activated")
            self.wait(lambda v: not v["scene"]["overview_open"], 10, f"{step}: the overview stayed open")
            problems += [f"{step}: {p}" for p in activation_problems(self.events(), event, role, args)]
        self.finish("activate", log, problems)
        return ("Enter activates the default, the first result of the first provider to answer; a click on another "
                "provider's second row activates that result there; a click on its app icon calls its LaunchSearch; "
                "each with the query's terms, closing the overview (search-gates/activate.json)")

    def cancel(self):
        old, new = "vmlate", "vmlatex"
        stale = [*wanted("Tail", old, 1), *wanted("Zlate", old, 2)]
        fresh = [*wanted("Tail", new, 1), *wanted("Zlate", new, 2)]
        self.ask(old)
        self.showing(stale[:1], "the first query's results never showed")
        self.qmp.keys("x")
        self.showing(fresh, "the newer query's results never showed")
        self.absent(stale, "the older query's results outlived it", samples=1)
        # Ask the older query again and replace it at once, well within its 4 s answer.
        self.qmp.keys("backspace")
        self.qmp.keys("x")
        events = self.await_events(
            lambda e: len(picked(e, "asked", new, "zlate")) == 2
            and len(picked(e, "answered", old, "zlate")) == len(picked(e, "asked", old, "zlate")) == 2, 20,
            "the older query was not asked again and answered late")
        self.showing(fresh, "the newer query's results never came back")
        self.absent(stale, "the older query's late answer showed")
        self.finish("cancel", {"events": events}, [] if raced(events, old, new, "zlate") else
                    ["the older query was answered before the newer one was asked, so nothing was cancelled"])
        return ("a newer query replaces the older one's results, and an answer to the older query that arrives after "
                "it never shows (search-gates/cancel.json)")

    def search_until(self, query, tile, judge, message):
        """Fresh searches until `judge` finds nothing wrong: the shell reloads
        its providers on its own time. Each is judged only once `tile` shows."""
        for _ in range(10):
            self.ask(query)
            self.showing([tile], f"{message}: the app's own tile never showed")
            time.sleep(1.5)
            shown, events = buttons(self.dump("Search")["nodes"]), self.events()
            problems = judge(shown, events, query)
            if not problems:
                return {"buttons": shown, "events": events}
        self.save(f"search-timeout-{len(self.log):03d}.json", {"buttons": shown, "events": events})
        raise GateError(f"{message}: {'; '.join(problems)}")

    def set_key(self, name, value):
        self.guest("gates-search", "set", self.key, name, value)

    def restore_key(self, name):
        self.guest("gates-search", "restore", self.key, name)

    def disable_external(self):
        query, tile, evidence = "vmdedup", ICONS["Burst"], {}
        try:
            evidence["before"] = self.search_until(query, tile, external_on_problems, "before the key changed")
            self.set_key("disable-external", "true")
            evidence["disabled"] = self.search_until(query, tile, external_off_problems, "with disable-external on")
            self.frame("disable-external")
            self.restore_key("disable-external")
            evidence["restored"] = self.search_until(query, tile, external_on_problems, "after the key was restored")
        finally:
            self.unwind(lambda: self.restore_key("disable-external"),
                        lambda: self.save("disable-external.json", evidence), self.leave)
        return ("disable-external, set live, leaves a fresh search the app's tile and no provider row, and no provider "
                "is asked; restored, the provider's row returns (search-gates/disable-external.json, .png)")

    def icon_until(self, label, rect, good, message):
        """Frames until the magenta inside the tile is `good`, the search still
        open with the tile where it was: a closed overview has none either."""
        deadline = time.monotonic() + REDRAW_SECONDS
        while True:
            seen = magenta(self.frame(f"icon-theme-{label}"), rect)
            if good(*seen):
                break
            if time.monotonic() >= deadline:
                raise GateError(f"{message}: the largest magenta square is {seen[0]} px, of {seen[1]} magenta pixels")
            time.sleep(0.3)
        now = tile_rect(self.dump("Search"), ICON_TILE)
        if now != rect:
            raise GateError(f"the tile moved from {rect} to {now} while its icon was measured")
        return {"square": seen[0], "pixels": seen[1]}

    def icon_theme_change(self):
        def absent(_side, total):
            return total < STRAY_PIXELS
        evidence = {}
        try:
            self.move(1200, 780)  # the pointer off the tile
            self.ask("vmicon")
            rect = evidence["tile"] = tile_rect(self.settled([ICON_TILE], "the fixture app's tile never showed"),
                                                ICON_TILE)
            evidence["before"] = self.icon_until("before", rect, absent, "magenta before icon-theme changed")
            self.set_key("icon-theme", self.icon_theme)
            evidence["fixture"] = self.icon_until("fixture", rect, lambda side, _total: side in ICON_SIDES,
                                                  "the tile did not take the fixture theme's icon")
            self.restore_key("icon-theme")
            evidence["restored"] = self.icon_until("restored", rect, absent, "the tile kept the fixture theme's icon")
        finally:
            self.unwind(lambda: self.restore_key("icon-theme"),
                        lambda: self.save("icon-theme.json", evidence), self.leave)
        return (f"icon-theme redraws an app tile of the open search live: a {evidence['fixture']['square']} px magenta "
                "square from the fixture theme, gone once the key is restored (search-gates/icon-theme.json, "
                "icon-theme-*.png)")

    def enabled(self):
        query, evidence = "vmoptin", {}
        try:
            evidence["before"] = self.search_until(query, OPT_IN_TILE, enabled_off_problems, "before the key changed")
            # The whole log, so no earlier search or retry had it on either.
            if picked(self.guest("gates-search", "read", self.key)["events"], "asked", role="optin"):
                raise GateError("the DefaultDisabled provider was asked before it was opted in")
            self.set_key("enabled", self.opt_in)
            evidence["enabled"] = self.search_until(query, OPT_IN_TILE, enabled_on_problems,
                                                    "with the provider in enabled")
            self.frame("enabled")
            self.restore_key("enabled")
            evidence["restored"] = self.search_until(query, OPT_IN_TILE, enabled_off_problems,
                                                     "after the key was restored")
        finally:
            self.unwind(lambda: self.restore_key("enabled"),
                        lambda: self.save("enabled.json", evidence), self.leave)
        return ("a DefaultDisabled provider is never asked until enabled, set live, names it: then it is asked and "
                "shows its rows; restored, neither, and another provider's row shows for the same query throughout "
                "(search-gates/enabled.json, .png)")

    def fail(self):
        query = "vmfail"
        others = [*wanted("Burst", query, 2), *wanted("Tail", query, 2)]
        failure = self.guest("gates-search", "drop", self.key)
        problems = [] if "org.freedesktop.DBus.Error.ServiceUnknown" in failure["error"] else [
            f"calling the dead provider failed with {failure['error']!r}, not an activation failure"]
        self.ask(query)
        tree = self.showing(others, "the other providers never showed beside a dead one")
        problems += prompt_problems(self.events(), query, tree["time"], "tail")
        time.sleep(CALL_TIMEOUT_S + 1)
        self.absent([*wanted("Dead", query, 2), "Vmsource Dead"], "the dead provider got a section")
        events = self.events()
        nothing = [e["count"] for e in picked(events, "answered", query, "empty")]
        if nothing != [0]:
            problems.append(f"the provider with no matches answered {nothing}, not once with nothing")
        if picked(events, "asked", query, "dead"):
            problems.append("the dead provider still answered")
        self.finish("fail", {"loaded": sorted(LOADED), "failed": failure, "no_matches": "empty", "events": events},
                    problems)
        return ("a provider the shell had loaded and searched, its bus name since gone, gets no section and holds up "
                f"no other; its call fails with ServiceUnknown while another answers with no matches "
                "(search-gates/fail.json)")


def run(qmp, agent, out, record, read_ppm):
    """Every gate; each records pass or fail on its own. Raises only when
    fixture cleanup is unconfirmed: the providers replace the image's own."""
    gates = SearchGates(qmp, agent, out, record, read_ppm)
    setup_error = cleanup_error = None
    try:
        gates.idle_desktop()
        started = gates.guest("gates-search", "start", gates.key, timeout=60)
        gates.icon_theme, gates.opt_in = started["icon_theme"], started["enabled"]
        gates.arm()
        for name, body in zip(GATES, (gates.sources, gates.caps, gates.dedup, gates.slow, gates.activate,
                                      gates.cancel, gates.disable_external, gates.icon_theme_change,
                                      gates.enabled, gates.fail)):
            gates.gate(name, body)
    except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
        setup_error = f"{type(error).__name__}: {error}"
    finally:
        gates.rest()
        try:
            if gates.guest("gates-stop", gates.key, timeout=60).get("confirmed") is not True:
                raise GateError("fixture cleanup unconfirmed")
        except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
            cleanup_error = f"{type(error).__name__}: {error}"
        gates.save("steps.json", gates.log)
    for name in GATES:
        if name not in gates.recorded:
            record(name, False, f"not reached: {setup_error or cleanup_error}"[:900])
    if cleanup_error:
        raise RuntimeError(f"search gate fixtures not retired: {cleanup_error}")
