"""The overview's search with the FlatPark builds of the office suite (#1756).

marlin-vm's report-only `suite-search` leg (scripts/tuna-vm-lane --profile
suite-search). vm_search_gates.py proves the shell's composition rules against
fixture providers; this journey asks what those cannot answer: whether Letters,
Tables and Decks, installed from FlatPark's signed remote, are started by the
search inside their own Flatpak sandboxes, answer in time and open the result.

  V-SUITE-SEARCH-INSTALL     all three come from the FlatPark remote with
                             signatures checked, and Flatpak exports each one's
                             provider .ini and D-Bus service file
  V-SUITE-SEARCH-LETTERS,    a document opened once in the app and quit is
  -TABLES, -DECKS            found by its title in the app's own section, and a
                             click on it opens that app with that document
  V-SUITE-SEARCH-ACTIVATION  the search started each provider: its bus name had
                             no owner before, and then a process of the app's
                             own Flatpak instance, run as its D-Bus service
  V-SUITE-SEARCH-IDLE        providers that only a search started exit on their
                             own, and the next search starts them again
  V-SUITE-SEARCH-COMPASS     J-SEARCH-COMPOSE-COMPASS: FlatPark's Compass adds
                             nothing until it is enabled, and is then one section
                             of at most 3 rows, with nothing from the clipboard,
                             the open windows or an AI

The apps are installed in the booted guest, then the session is logged out and
in, so it meets Flatpak's exports as it would a preinstalled image's: through
its own XDG_DATA_DIRS. Flatpak marks every provider it exports DefaultDisabled,
and the shell, as GNOME's, leaves such a provider off until its desktop id is in
org.gnome.desktop.search-providers `enabled`. So one search is observed with the
providers as installed (before-opt-in.json, no gate), and then they are switched
on as a user does in Settings > Search (enabled.json). Nothing starts a provider
but the search, nothing ends one, and the shell keeps its 5 s call timeout: a
cold start that misses it is a finding. Every key and click is a QMP input
event. Guest side: packaging/marlin/vm-lane/tuna-vm-suite-search. Observations
are pure functions, tested in scripts/tests/test_vm_suite_search.py.
"""
import re
import time

from vm_desktop_gates import GateError, Gates, HEIGHT, WIDTH, contains, inside
from vm_search_gates import PROVIDER_ROWS, SearchGates, buttons
from vm_shell_gates import FRAME_LAYERS, layer_rect

APPS = {"letters": "Letters", "tables": "Tables", "decks": "Decks"}
EXTENSIONS = {"letters": ".md", "tables": ".csv", "decks": ".pptx"}
INSTALL, ACTIVATION, IDLE = (f"V-SUITE-SEARCH-{name}" for name in ("INSTALL", "ACTIVATION", "IDLE"))
APP_GATES = {app: f"V-SUITE-SEARCH-{app.upper()}" for app in APPS}
COMPASS, COMPASS_NAME, COMPASS_GATE = "compass", "Compass", "V-SUITE-SEARCH-COMPASS"
GATES = (INSTALL, *APP_GATES.values(), ACTIVATION, IDLE, COMPASS_GATE)
# Words for Compass's own commands; one that it answers is enough. None is in its
# desktop entry, whose app tile would be a second button called Compass.
COMPASS_QUERIES = ("settings", "emoji", "shortcut")
# Compass labels an AI answer as generated (docs/design/compass-integration.md).
GENERATED_RE = re.compile(r"\bgenerated\b", re.I)
FLATPARK_URL = "https://dl.flatpark.org/"
# All downloads together, and one attempt; the first also brings the GNOME runtime.
DOWNLOAD_BUDGET_S, ATTEMPT_S = 900, 420
# The apps leave 20 s after their last window or search (suite-common IDLE_MS).
EXIT_WAIT_S = 90
# Longer than the shell's 5 s call timeout: no section can still come after it.
RESULT_WAIT_S = 15
# The shell reloads its providers when `enabled` changes, without a new login.
RELOAD_S = 3
FLATPAK_EXPORTS = "/var/lib/flatpak/exports/share"
NETWORK_RE = re.compile(r"resolve host|could ?n.t connect|failed to connect|connection|network|timed? ?out|"
                        r"\bcurl\b|\bSSL\b|\bTLS\b|HTTP|status [45]\d\d|unable to load summary|"
                        r"while (?:fetching|pulling|downloading)|no such ref|nothing matches|"
                        r"no remote refs found|not found in remote", re.I)


# ---- observations (scripts/tests/test_vm_suite_search.py) ------------------

def app_id(app):
    return f"org.tunaos.{app}"


def file_name(app, title):
    return title + EXTENSIONS[app]


def titles_for(key):
    """One unique, letters-only document title per app, from the run's nonce."""
    letters = key.translate(str.maketrans("0123456789abcdef", "ghijklmnopqrstuv"))
    return {app: f"vm{letters[10 * n:10 * n + 10]}" for n, app in enumerate(APPS)}


def attempt_problem(what, tried):
    """Why an install step failed, saying when the network or a remote did."""
    if tried["status"] == 0:
        return None
    said = " ".join(tried["output"].split())[-300:]
    how = f"timed out after {tried['seconds']} s" if tried["timed_out"] else f"exited {tried['status']}"
    outside = tried["timed_out"] or NETWORK_RE.search(tried["output"])
    return (f"{'network or remote failure, not a product failure: ' if outside else ''}{what} {how}: {said}")


def from_flatpark(facts):
    return facts.get("origin") == "flatpark" and bool(facts.get("ref")) and bool(facts.get("commit"))


def install_problems(inventory, failures):
    """`failures` ({step: reason}) are the steps that never succeeded."""
    problems = list(failures.values())
    remote = inventory["remotes"].get("flatpark") or {}
    if not remote and "remotes" not in failures:
        problems.append("there is no flatpark remote")
    if remote and (remote.get("url") or "").rstrip("/") != FLATPARK_URL.rstrip("/"):
        problems.append(f"the flatpark remote is {remote.get('url')}, not {FLATPARK_URL}")
    if remote and remote.get("gpg-verify") != "true":
        problems.append(f"the flatpark remote has gpg-verify={remote.get('gpg-verify')}")
    for app in APPS:
        facts = inventory["apps"][app]
        if not from_flatpark(facts):
            if app not in failures and "remotes" not in failures:
                problems.append(f"{app_id(app)} is installed from {facts.get('origin')!r}, not the flatpark remote")
            continue
        problems += [f"{app_id(app)} exports no {what}" for key, what in
                     (("ini", "search provider .ini"), ("service", "D-Bus service file")) if not facts.get(key)]
    return problems


def section_of(shown, rect):
    """The app whose section a result row is in: a section is its app's icon,
    top-aligned, with the rows to its right."""
    icons = [(r[1], name) for name, r in shown if r[0] + r[2] <= rect[0] and r[1] <= rect[1] + rect[3] / 2]
    return max(icons)[1] if icons else None


def own_rows(shown, app, name):
    """The rows called `name` in `app`'s own section. Files may list the same
    document in its section too; that is not the suite's provider."""
    return [rect for label, rect in shown if label == name and section_of(shown, rect) == APPS[app]]


def compass_section(shown):
    """(how many Compass sections show, their rows' rectangles). A section's icon
    has its first row beside it; an app tile or a row of that name has none."""
    icons = [rect for name, rect in shown if name == COMPASS_NAME
             and section_of(shown, rect) != COMPASS_NAME
             and any(r[0] >= rect[0] + rect[2] and abs(r[1] - rect[1]) <= rect[3] / 2 for _, r in shown)]
    return len(icons), [rect for _, rect in shown if section_of(shown, rect) == COMPASS_NAME] if icons else []


def compass_seen(nodes):
    """Compass's sections, and all the text of each of their rows: its name and
    the labels inside it, such as its description."""
    sections, rects = compass_section(buttons(nodes))
    texts = []
    for rect in rects:
        inside_row = [n["name"] for n in nodes if n.get("toplevel") == "Search" and contains(rect, n["extents"])]
        texts.append(list(dict.fromkeys(inside_row)))
    return {"sections": sections, "rows": texts}


def compass_problems(seen, secret):
    """`secret` is what the open window's title and the clipboard hold."""
    problems = []
    if seen["sections"] != 1:
        problems.append(f"the search shows {seen['sections']} Compass sections, not one")
    if not 1 <= len(seen["rows"]) <= PROVIDER_ROWS:
        problems.append(f"Compass shows {len(seen['rows'])} rows, not 1 to {PROVIDER_ROWS}")
    private = [row for row in seen["rows"] if any(secret in text or GENERATED_RE.search(text) for text in row)]
    if private:
        problems.append(f"Compass shows private or generated results: {private}")
    return problems


def compass_install_problems(facts):
    if not from_flatpark(facts):
        return [f"{app_id(COMPASS)} is installed from {facts.get('origin')!r}, not the flatpark remote"]
    problems = [f"{app_id(COMPASS)} exports no {what}" for key, what in
                (("ini", "search provider .ini"), ("service", "D-Bus service file")) if not facts.get(key)]
    if facts.get("ini") and facts.get("default_disabled") is not True:
        problems.append(f"{app_id(COMPASS)}'s provider is not off by default")
    return problems


def opened(titles, app, name):
    """A window of the app titled after the document ("<file> — <App>")."""
    return any(title.startswith(name) and title.endswith(APPS[app]) for title in titles)


def running(provider):
    """(instance, start) of the app's service process, or None."""
    rows = [row for row in provider["processes"] if row["service"] and row["comm"] != "bwrap"]
    return (provider["sandbox"]["instance"], min(row["started"] for row in rows)) if rows else None


def not_started_facts(app, data_dirs, facts, enabled):
    """What decides whether the shell asks a provider at all, for a message."""
    def said(value):
        return {True: "yes", False: "no", None: "unknown"}[value]
    return (f" (shell's XDG_DATA_DIRS has Flatpak's exports: "
            f"{said(FLATPAK_EXPORTS in [path.rstrip('/') for path in data_dirs])}; "
            f"DefaultDisabled: {said(facts.get('default_disabled'))}; "
            f"in 'enabled': {said(f'{app_id(app)}.desktop' in enabled)})")


def start_problems(app, before, after, why=""):
    """The search between `before` and `after` started this provider by D-Bus
    activation, in the app's own sandbox. `why` follows "did not start"."""
    was, now = before["providers"][app], after["providers"][app]
    if was["owner"] is not None:
        return [f"{app_id(app)} already had an owner before the search"]
    if now["owner"] is None:
        return [f"the search did not start {app_id(app)}"
                + ("" if now["activatable"] else ", which the session bus cannot activate") + why]
    sandbox = now["sandbox"] or {}
    if sandbox.get("application") != app_id(app) or not sandbox.get("instance"):
        return [f"{app_id(app)} is owned by PID {now['pid']}, whose Flatpak application is "
                f"{sandbox.get('application')!r}"]
    service = running(now)
    if service is None:
        return [f"no process of {app_id(app)}'s Flatpak instance runs as its D-Bus service"]
    # /proc counts starts in clock ticks.
    if service[1] < before["now"] - 0.05:
        return [f"{app_id(app)}'s process started {before['now'] - service[1]:.1f} s before the search"]
    return []


# ---- the journey -----------------------------------------------------------

class SuiteSearch(SearchGates):
    def __init__(self, qmp, agent, out, record, read_ppm):
        Gates.__init__(self, qmp, agent, out, record, read_ppm, name="suite-search")
        self.titles = titles_for(self.key)
        self.installed, self.unopened, self.found = [], {}, []
        self.starts = {}
        self.facts, self.data_dirs, self.enabled = {}, [], []
        self.compass_failure, self.compass_searches = None, []

    def document(self, app):
        return file_name(app, self.titles[app])

    # The three apps from FlatPark.
    def fetch(self, what, deadline, action, *args):
        """An install step with one retry: (its record, why it failed)."""
        tries = []
        for _ in range(2):
            left = int(min(ATTEMPT_S, deadline - time.monotonic()))
            if left < 10:
                break
            seconds = (left,) if action == "suite-install" else ()
            result = self.guest(action, *args, *seconds, timeout=left + 150)
            tries.append(result)
            steps = result.get("attempts", [result])
            problem = next(filter(None, (attempt_problem(what, step) for step in steps)), None)
            if problem is None:
                return tries, None
        if not tries:
            problem = (f"network or remote failure, not a product failure: {what} was not tried, the "
                       f"{DOWNLOAD_BUDGET_S} s for downloads were spent")
        return tries, problem

    def install(self):
        deadline, log, failures = time.monotonic() + DOWNLOAD_BUDGET_S, {}, {}
        log["remotes"], problem = self.fetch("adding the remotes", deadline, "suite-remotes")
        if problem:
            failures["remotes"] = problem
        for app in APPS if not problem else ():
            log[app], problem = self.fetch(f"installing {app_id(app)}", deadline, "suite-install", app)
            if problem:
                failures[app] = problem
        # Last, so that it takes no download time from the suite; its own gate
        # reports it.
        self.compass_failure = failures.get("remotes")
        if self.compass_failure is None:
            log[COMPASS], self.compass_failure = self.fetch(f"installing {app_id(COMPASS)}", deadline,
                                                            "suite-install", COMPASS)
        inventory = self.guest("suite-inventory", timeout=400)
        self.save("install.json", {"steps": log, "failures": failures, "compass_failure": self.compass_failure,
                                   "inventory": inventory})
        self.facts = inventory["apps"]
        self.installed = [app for app in APPS if from_flatpark(inventory["apps"][app])]
        problems = install_problems(inventory, failures)
        if problems:
            raise GateError("; ".join(problems))
        return ("Letters, Tables and Decks are installed from FlatPark's signed remote ("
                + ", ".join(f"{app} {inventory['apps'][app]['commit'][:12]}" for app in APPS)
                + "), each with its provider .ini and D-Bus service file in Flatpak's exports "
                  "(suite-search/install.json)")

    # What the session shows.
    def providers(self):
        return self.guest("suite-state", timeout=60)

    def unowned(self, app, timeout=EXIT_WAIT_S):
        """Seconds until nothing owned the app's name, or None. Only watches."""
        started = time.monotonic()
        while time.monotonic() - started < timeout:
            if self.providers()["providers"][app]["owner"] is None:
                return round(time.monotonic() - started, 1)
            time.sleep(1)
        return None

    def windows(self, app, scene=None):
        scene = scene or self.state()["scene"]
        return [w for w in scene.get("windows") or [] if w.get("app_id") == app_id(app)]

    def await_document(self, app, timeout, message):
        """The app has a window, and the document is what it is titled after."""
        name, titles, deadline = self.document(app), [], time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.windows(app):
                titles = self.guest("suite-titles", timeout=80)["titles"]
                if opened(titles, app, name):
                    return
            time.sleep(1)
        self.frame(f"{app}-not-open")
        raise GateError(f"{message}: {len(self.windows(app))} {APPS[app]} windows, window titles {titles}")

    def quit(self, app):
        """Alt+F4 until the app has no window; a dialog may take the first."""
        for _ in range(4):
            if not self.windows(app):
                return
            self.wait(lambda v: v["scene"].get("focused_app_id") == app_id(app) or not self.windows(app, v["scene"]),
                      10, f"{APPS[app]}'s window never had the focus")
            self.qmp.keys("alt", "f4")
            time.sleep(1.5)
        if self.windows(app):
            raise GateError(f"Alt+F4 did not close {APPS[app]}")

    def make_recent(self, app):
        """Open a new document once in the real app, and quit it."""
        self.guest("suite-document", app, self.titles[app])
        self.guest("suite-open", app, self.titles[app])
        self.await_document(app, 60, f"{APPS[app]} never opened its document")
        self.frame(f"{app}-first-open")
        self.quit(app)
        if self.unowned(app) is None:
            raise GateError(f"{app_id(app)} kept its bus name {EXIT_WAIT_S} s after its window closed; "
                            "it was left running")

    def prepare(self):
        """Every document before any search: a search starts all three
        providers, whichever app's document it is for."""
        for app in self.installed:
            try:
                self.make_recent(app)
            except Exception as error:  # noqa: BLE001 - that app's own gate reports it
                self.unopened[app] = f"{type(error).__name__}: {error}"
                self.rest()

    def observe_before_opt_in(self):
        """One search with the providers as installed. An observation only: it
        fails nothing, and `starts` never sees what it started."""
        app = next((app for app in self.installed if app not in self.unopened), self.installed[0])
        seen = {"query": self.titles[app], "before": None, "after": None, "started": None, "error": None}
        try:
            self.leave()
            self.open_overview()
            time.sleep(0.5)
            seen["before"] = self.providers()
            self.qmp.type_text(self.titles[app])
            seen["after"] = self.await_started()
            seen["started"] = [each for each in self.installed if seen["after"]["providers"][each]["owner"]
                               and not seen["before"]["providers"][each]["owner"]]
            self.frame("before-opt-in")
        except Exception as error:  # noqa: BLE001 - the gates report what still fails
            seen["error"] = f"{type(error).__name__}: {error}"
        self.save("before-opt-in.json", seen)
        self.rest()

    def opt_in(self):
        """Switch the installed apps' providers on, as Settings > Search does."""
        value = self.guest("suite-enable", *self.installed)
        self.enabled = value["after"]["enabled"]
        self.save("enabled.json", {"apps": self.installed, **value, "default_disabled": {
            app: self.facts[app].get("default_disabled") for app in self.installed}})
        time.sleep(RELOAD_S)

    def why(self, app):
        return not_started_facts(app, self.data_dirs, self.facts[app], self.enabled)

    def search(self, app, label):
        """Type the document's title in a fresh overview search. Returns the
        tree with the settled row, the row's rectangle and the providers
        before and after."""
        name = self.document(app)
        self.leave()
        self.open_overview()
        time.sleep(0.5)
        before = self.providers()
        self.qmp.type_text(self.titles[app])
        typed, failure, tree, rects = time.monotonic(), None, None, []
        previous = None
        while time.monotonic() - typed < RESULT_WAIT_S:
            tree = self.dump("Search")
            rects = own_rows(buttons(tree["nodes"]), app, name)
            if rects and rects == previous:
                break
            previous = rects
            time.sleep(0.3)
        else:
            failure = f"{len(rects)} rows called {name} settled in {APPS[app]}'s own section"
        self.frame(label)
        after = self.await_started()
        for each in self.installed:
            # The search that found a provider without an owner is the one
            # that can prove its start.
            if before["providers"][each]["owner"] is None and start_problems(each, *self.starts.get(
                    each, (before, before))):
                self.starts[each] = (before, after)
        self.save(f"{label}.json", {"query": self.titles[app], "buttons": buttons(tree["nodes"]), "before": before,
                                    "after": after, "failure": failure})
        if failure is None and len(rects) != 1:
            failure = f"{len(rects)} rows called {name} show in {APPS[app]}'s own section, not one"
        if failure:
            own = after["providers"][app]
            service = running(own) if own["owner"] else None
            raise GateError(
                f"{failure} within {RESULT_WAIT_S} s of typing its title; the provider "
                + ("was already running" if before["providers"][app]["owner"] else
                   f"started {service[1] - before['now']:.1f} s after the search began" if service else
                   "has no service process" + ("" if own["owner"] else self.why(app)))
                + f" (suite-search/{label}.json)")
        return tree, rects[0], before, after

    def await_started(self, timeout=10):
        """The providers once every installed app owns its name, or as they are."""
        deadline = time.monotonic() + timeout
        while True:
            value = self.providers()
            if all(value["providers"][app]["owner"] for app in self.installed) or time.monotonic() > deadline:
                return value
            time.sleep(0.5)

    # The gates.
    def journey(self, app):
        if app not in self.installed:
            raise GateError(f"{app_id(app)} was not installed from FlatPark; see {INSTALL}")
        if app in self.unopened:
            raise GateError(self.unopened[app])
        # An earlier app's search started this provider too: let it leave, so
        # this search meets a cold one. If it never does, IDLE reports it.
        cold = self.unowned(app) is not None
        tree, rect, *_ = self.search(app, f"{app}-search")
        layer = layer_rect(tree["scene"], FRAME_LAYERS["Search"])
        point = (layer[0] + rect[0] + rect[2] // 2, layer[1] + rect[1] + rect[3] // 2)
        if not inside(point, layer) or not inside(point, (0, 0, WIDTH, HEIGHT)):
            raise GateError(f"the result at {point} is outside the overview {layer} or the output")
        try:
            self.qmp.click(*point)
            self.wait(lambda v: not v["scene"]["overview_open"], 10, "activating the result left the overview open")
            self.await_document(app, 30, "activating the result did not open its document in its app")
            self.frame(f"{app}-activated")
        finally:
            self.close(app)
        self.found.append(app)
        return (f"{APPS[app]}'s own section shows the document by its title "
                f"({'its provider not running before' if cold else 'its provider still running from before'}); "
                f"a click opens it in {APPS[app]} and closes the overview (suite-search/{app}-search.json)")

    def close(self, app):
        """Best effort: the gate's own result is the record."""
        try:
            self.quit(app)
        except Exception:  # noqa: BLE001
            return

    def activation(self):
        problems = [] if self.starts else ["no search ran with a provider's bus name free"]
        for app in self.installed if self.starts else ():
            problems += (start_problems(app, *self.starts[app], self.why(app)) if app in self.starts else
                         [f"{app_id(app)} had an owner before every search"])
        if problems:
            raise GateError("; ".join(problems))
        return ("the search started " + ", ".join(
            f"{app_id(app)} (Flatpak instance {self.starts[app][1]['providers'][app]['sandbox']['instance']})"
            for app in self.installed)
            + ": each bus name was free before it, and then owned from the app's own sandbox, whose process runs "
              "as the D-Bus service (suite-search/*-search.json)")

    def idle(self):
        if not self.found:
            raise GateError("no provider returned a result that a second search could repeat")
        log, problems = {}, []
        for app in self.found:
            if self.unowned(app) is None:
                raise GateError(f"{app_id(app)} was still running {EXIT_WAIT_S} s after the last window closed and "
                                "the last search ended; it was left running")
        # One search, nothing activated: it alone starts every provider.
        *_, first = self.search(self.found[0], "idle-first")
        self.leave()
        for app in self.found:
            if first["providers"][app]["owner"] is None:
                problems.append(f"the first search did not start {app_id(app)}{self.why(app)}")
                continue
            log[app] = {"exited_after": self.unowned(app)}
            if log[app]["exited_after"] is None:
                problems.append(f"{app_id(app)} was still running {EXIT_WAIT_S} s after a search alone started it; "
                                "it was left running")
        for app in [a for a in log if log[a]["exited_after"] is not None]:
            try:
                *_, again = self.search(app, f"idle-second-{app}")
            except GateError as error:
                problems.append(f"the second search: {error}")
                continue
            # A bus gives every connection a new unique name.
            log[app]["first"], log[app]["second"] = (v["providers"][app]["owner"] for v in (first, again))
            if log[app]["second"] in (None, log[app]["first"]):
                problems.append(f"the second search did not start {app_id(app)} again")
        self.finish("idle", log, problems)
        return ("providers only a search started exited on their own ("
                + ", ".join(f"{app} after {row['exited_after']} s" for app, row in log.items())
                + "), and a second search started them again and returned the results (suite-search/idle.json)")

    # Compass (J-SEARCH-COMPOSE-COMPASS).
    def compass_search(self, query, enabled):
        """Search, and what Compass's section shows once it settles, or after
        RESULT_WAIT_S without one."""
        self.leave()
        self.open_overview()
        time.sleep(0.5)
        self.qmp.type_text(query)
        started, previous = time.monotonic(), None
        while time.monotonic() - started < RESULT_WAIT_S:
            tree = self.dump("Search")
            seen = compass_seen(tree["nodes"])
            if seen["sections"] and seen == previous:
                break
            previous = seen
            time.sleep(0.3)
        label = f"compass-{len(self.compass_searches)}-{'on' if enabled else 'off'}"
        self.frame(label)
        self.compass_searches.append({"query": query, "enabled": enabled, "frame": label, **seen,
                                      "buttons": buttons(tree["nodes"])})
        if not tree["scene"]["overview_search"]:
            raise GateError(f"the overview was not searching for {query!r}")
        return seen

    def copy(self, app):
        """Put the title in the clipboard from the search entry, and paste it
        into a new search: the document it finds proves what was copied."""
        self.leave()
        self.open_overview()
        time.sleep(0.5)
        self.qmp.type_text(self.titles[app])
        self.qmp.keys("ctrl", "a")
        self.qmp.keys("ctrl", "c")
        time.sleep(0.5)
        self.leave()
        self.open_overview()
        time.sleep(0.5)
        self.qmp.keys("ctrl", "v")
        self.see(lambda nodes: self.document(app) in [name for name, _ in buttons(nodes)],
                 "the clipboard never held the document's title: pasted in the search, it found no document",
                 "Search", timeout=RESULT_WAIT_S)
        self.leave()

    def compass(self):
        if self.compass_failure:
            raise GateError(self.compass_failure)
        problems = compass_install_problems(self.facts[COMPASS])
        if problems:
            raise GateError("; ".join(problems))
        app = next((app for app in self.installed if app not in self.unopened), None)
        if app is None:
            raise GateError("no suite app opened a document, so no window has a title to look for")
        evidence = {"searches": self.compass_searches, "enabled": None, "answered": None, "provider": None}
        try:
            return self.compass_journey(app, evidence)
        finally:
            self.save("compass.json", evidence)
            self.rest()
            self.close(app)

    def compass_journey(self, app, evidence):
        secret = self.titles[app]
        for query in COMPASS_QUERIES:
            if self.compass_search(query, False)["sections"]:
                raise GateError(f"a search for {query!r} shows Compass before it was enabled")
        # A window with the title, and the title in the clipboard.
        self.leave()
        self.guest("suite-open", app, secret)
        self.await_document(app, 60, f"{APPS[app]} never opened its document again")
        self.copy(app)
        # Compass asks for the window list once a search starts it, and the
        # shell's prompt is modal: Super opens nothing under it. Allow it, so
        # Compass can list windows and still must show none.
        evidence["windows_grant"] = self.guest("suite-allow-windows")
        evidence["enabled"] = value = self.guest("suite-enable", COMPASS)
        self.enabled = value["after"]["enabled"]
        if f"{app_id(COMPASS)}.desktop" in value["before"]["enabled"]:
            raise GateError("Compass was in 'enabled' before the journey added it")
        time.sleep(RELOAD_S)
        # Twice: the first search may only start Compass.
        for query in COMPASS_QUERIES * 2:
            seen = self.compass_search(query, True)
            if seen["sections"]:
                evidence["answered"] = query
                break
        else:
            raise GateError(f"enabled, Compass answered none of {COMPASS_QUERIES}, each searched twice"
                            + self.why(COMPASS))
        evidence["provider"] = provider = self.providers()["providers"][COMPASS]
        problems = compass_problems(seen, secret)
        owner = (provider["sandbox"] or {}).get("application")
        if owner != app_id(COMPASS):
            problems.append(f"Compass's provider is owned by the Flatpak application {owner!r}")
        # No command has this title. A section could only hold the window, the
        # clipboard, the file or an AI's answer to any text.
        found = self.compass_search(secret, True)
        if found["sections"]:
            problems.append("Compass answered the title of an open window, which the clipboard holds too, "
                            f"with {found['rows']}")
        if problems:
            raise GateError("; ".join(problems))
        return (f"Compass showed nothing for {', '.join(COMPASS_QUERIES)} until it was enabled; then "
                f"{evidence['answered']!r} shows one Compass section with {len(seen['rows'])} rows, none private or "
                f"generated, and the title of an open window, also in the clipboard, shows none "
                "(suite-search/compass.json)")


def run(qmp, agent, out, record, read_ppm, log_in_again):
    """Every V-SUITE-SEARCH-* assertion, each recorded on its own; one that is
    never reached is recorded as failed. `log_in_again` ends the session and
    starts a new one."""
    gates, error = SuiteSearch(qmp, agent, out, record, read_ppm), None
    try:
        gates.gate(INSTALL, gates.install)
        if not gates.installed:
            raise GateError(f"no suite app was installed; see {INSTALL}")
        log_in_again()
        session = gates.guest("suite-session", timeout=60)
        gates.save("session.json", session)
        gates.data_dirs = session["data_dirs"]
        gates.idle_desktop()
        gates.prepare()
        gates.observe_before_opt_in()
        gates.opt_in()
        for app, name in APP_GATES.items():
            gates.gate(name, gates.journey, app)
        gates.gate(ACTIVATION, gates.activation)
        gates.gate(IDLE, gates.idle)
        # Last: it leaves Compass running and enabled.
        gates.gate(COMPASS_GATE, gates.compass)
    except Exception as failure:  # noqa: BLE001 - the unreached gates carry it
        error = f"{type(failure).__name__}: {failure}"
    finally:
        gates.rest()
        gates.save("steps.json", gates.log)
        for name in GATES:
            if name not in gates.recorded:
                record(name, False, f"not reached: {error}"[:900])
