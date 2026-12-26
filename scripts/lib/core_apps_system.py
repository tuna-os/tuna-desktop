"""Six native GUI operation journeys, with independent bounded guest readbacks.

The service helpers prepare inputs or inspect outcomes; they never replace the
Connections, Software, Disks, System Monitor, Logs or Baobab operation under test.
All selectors bind to the actual original app's freshly observed accessible tree.

Software requires the genuine org.gnome.gitg/stable Flathub catalogue, current
and retained historical signed commits and their runtime objects. DNS, HTTPS to
flathub.org/dl.flathub.org and repository-selected CDN/runtime endpoints must be
reachable within the existing bounded actions. An absent/pruned old deployment,
missing native Flatpak plugin or unavailable network is a failed prerequisite,
never an alternative repository, fabricated update or immutable-system install.
"""
from __future__ import annotations

import base64
import re
import shlex
import time

from vm_native_desktop import LegBudgetExhausted, PointerTargetGone


def _require(value, message):
    if not value:
        raise RuntimeError(message)


def _visible(tree):
    return [node for node in tree["nodes"] if node.get("showing")]


def _strings(tree):
    return "\n".join(str(node.get(key, "")) for node in _visible(tree) for key in ("name", "text"))


def _content_strings(tree):
    return "\n".join(str(node.get(key, "")) for node in _visible(tree)
                     if not node.get("editable") and node.get("role") not in ("entry", "password text")
                     for key in ("name", "text"))


def _matches(tree, names, roles=None):
    """Sensitive controls so named, only the focused dialog's when several match."""
    nodes = _visible(tree)
    matches = [n for n in nodes if n.get("name") in names
               and (roles is None or n.get("role") in roles) and n.get("sensitive", True)]
    if len(matches) > 1:
        focused = [n for n in nodes if n.get("focused")]
        dialogs = [n for n in nodes if n.get("role") in ("dialog", "alert") and any(
            f["path"][:len(n["path"])] == n["path"] for f in focused)]
        if dialogs:
            dialog = max(dialogs, key=lambda n: len(n["path"]))
            matches = [n for n in matches if n["path"][:len(dialog["path"])] == dialog["path"]]
    return matches


def _node(desktop, actor, names, roles=None):
    if isinstance(names, str):
        names = (names,)
    matches = _matches(desktop.tree(actor), names, roles)
    _require(len(matches) == 1, "expected one live native control " + repr(names) + "; found " + str(len(matches)))
    return matches[0]


def _click(desktop, actor, *names, roles=None):
    node = _node(desktop, actor, names, roles)
    desktop.click_path(actor, node["path"])
    return node


def _buttons_seen(tree):
    if tree is None:
        return "no tree was read"
    return "buttons on screen: " + (", ".join(
        f"{n['role']} {(n.get('name') or '')[:40]!r}" + ("" if n.get("sensitive", True) else " (insensitive)")
        for n in _visible(tree) if n.get("role") in ("push button", "button")) or "none")


def _click_settled(desktop, actor, label, *names, roles=None, unless=None, timeout=30):
    """Wait for exactly one such control, then press it once.

    Software's details page reloads after a transaction, so a control one
    read showed can be missing from the next: in run 51460800990 tree 00501
    holds Uninstall and tree 00502 only "Loading App Details". A click that
    sent no input because the page changed again (PointerTargetGone) is read
    again within the same bound; any other failure may follow a press and is
    never repeated. Returns None, pressing nothing, once `unless` holds.
    """
    deadline = time.monotonic() + timeout
    seen = refused = None

    def read():
        nonlocal seen
        if refused is not None and time.monotonic() >= deadline:
            raise TimeoutError("actual readiness absolute deadline expired: " + label)
        seen = desktop.tree(actor)
        return seen

    def settled(tree):
        return (unless is not None and unless(tree)) or len(_matches(tree, names, roles)) == 1

    while True:
        try:
            tree = desktop.await_state(label, read, settled, timeout=timeout)
        except LegBudgetExhausted:
            raise
        except TimeoutError as expired:
            failure = TimeoutError(
                f"{expired}; native control {names!r} found {0 if seen is None else len(_matches(seen, names, roles))}"
                + ("" if refused is None else f"; last click refused: {refused}") + "; " + _buttons_seen(seen))
            # The leg's failure report can then say what was on screen.
            failure.last_observation = seen
            raise failure from expired
        if unless is not None and unless(tree):
            return None
        node = _matches(tree, names, roles)[0]
        try:
            desktop.click_path(actor, node["path"])
            return node
        except PointerTargetGone as error:
            refused = error


def _remove_confirmation(desktop, actor, label):
    """Click Uninstall/Remove and wait for the removal confirmation dialog.

    The click can be consumed by the details page re-rendering once the
    install lands (run 48953847090 tree 00511 reads "Loading App Details"
    between the control read and the click), so when the confirmation does
    not appear the control is re-read fresh and clicked once more, unless
    the dialog came late: its own Uninstall would then be pressed. The
    confirmation itself is the effect; a longer blind timeout would only
    wait out a click that never landed.
    """
    def cancel_dialog(tree):
        return any(n.get("name") == "Cancel" and n.get("role") in ("push button", "button")
                   and n.get("sensitive", True) for n in _visible(tree))

    for attempt in range(2):
        _click_settled(desktop, actor, label + "-control", "Uninstall", "Remove",
                       roles=("push button", "button"), unless=cancel_dialog if attempt else None)
        try:
            desktop.await_state(label, lambda: desktop.tree(actor), cancel_dialog)
            return
        except TimeoutError:
            if attempt == 1:
                raise


def _click_described(desktop, actor, description):
    """Click the one live button described by `description`: a GTK 3 tooltip
    (gtkwidgetaccessible.c gtk_widget_accessible_get_description)."""
    matches = [n for n in _visible(desktop.tree(actor)) if n.get("description") == description
               and n.get("role") in ("push button", "button") and n.get("sensitive", True)]
    _require(len(matches) == 1, "expected one live native control described " + repr(description) + "; found " + str(len(matches)))
    desktop.click_path(actor, matches[0]["path"])
    return matches[0]


def _shown(desktop, actor, *names):
    return any(n.get("name") in names for n in _visible(desktop.tree(actor)))


def _await_text(desktop, actor, label, text, present=True, timeout=10):
    return desktop.await_state(label, lambda: desktop.tree(actor),
                               lambda tree: (text in _content_strings(tree)) == present, timeout=timeout)


def _focused_entry(desktop, actor):
    # Focus lands asynchronously: in System Monitor's crosscut the entry
    # is present, showing and editable while focus still sits on a panel
    # or nowhere, and this read's single instantaneous look aborted the
    # leg on exactly that snapshot (runs 47952004210 and 47967836065).
    # Poll like every other read in this harness; await_state retains
    # the last tree it saw, and the failure message is unchanged when
    # focus never settles on exactly one editable entry.
    def settled(tree):
        entries = [n for n in _visible(tree) if n.get("focused") and n.get("editable")
                   and n.get("role") != "password text"]
        return len(entries) == 1

    try:
        tree = desktop.await_state("focused-editable-entry", lambda: desktop.tree(actor), settled)
    except TimeoutError:
        raise RuntimeError("native keyboard action did not focus exactly one editable entry")
    entries = [n for n in _visible(tree) if n.get("focused") and n.get("editable")
               and n.get("role") != "password text"]
    return entries[0]


def _window_keyboard_focused(desktop, actor):
    # The harness's own keyboard-focus oracle: the compositor's
    # native_keyboard_windows carry actual_keyboard_focus per window.
    # Crosscut uses the same oracle for the post-unlock refocus await.
    # A desktop without the oracle offers no window-focus evidence.
    read = getattr(desktop, "state", None)
    if read is None:
        return False
    state = read()
    return any(row.get("window_id") == actor.get("window_id")
               and row.get("actual_keyboard_focus")
               for row in state.get("native_keyboard_windows") or ())


def _click_entry(desktop, actor, node):
    # The click that should focus the entry can be consumed without
    # landing focus: in System Monitor's scale125 crosscut the first
    # click after the display reconfigure left focus on a panel and
    # then nowhere, the entry kept its old text, and the closing
    # _focused_entry poll expired on a focus that was never going to
    # arrive (run 47981407963). Poll for the click's own effect and
    # click once more if it did not land, the discipline the web
    # leg's location switch already uses. Each poll waits the
    # smallest designed readiness budget: await_state refuses any
    # other value, and an ad-hoc 5 here aborted the system leg on its
    # first app before any click landed (run 48158274227).
    #
    # The entry's own AT-SPI focused flag is not the click's only
    # evidence. After a display-scale change the entry never reports
    # focused even though the click landed: the window carries
    # actual_keyboard_focus (run 48944140730, System Monitor
    # scale125) and the entry is the window's only editable control,
    # so the keyboard has exactly one place to go. The post-write
    # exact-text read below is what convicts a write that never
    # reached the entry; a click onto a panel leaves the entry's old
    # text and fails there, untyped text never appends blindly.
    def focused(tree):
        return (any(n.get("path") == node["path"] and n.get("focused") and n.get("editable")
                    for n in _visible(tree))
                or _window_keyboard_focused(desktop, actor))

    desktop.click_path(actor, node["path"])
    try:
        desktop.await_state("write-entry-focused", lambda: desktop.tree(actor), focused, timeout=10)
    except TimeoutError:
        desktop.click_path(actor, node["path"])
        try:
            desktop.await_state("write-entry-focused", lambda: desktop.tree(actor), focused, timeout=10)
        except TimeoutError:
            # Never type blind. Run 48211350771's crosscut write went
            # on from here with focus on a panel through both polls:
            # the ctrl+a reached no entry, the typed text appended to
            # the query the entry already held, and the exact-text
            # read convicted the consumer ("differs from requested
            # text") for a focus that had never landed, leaving the
            # entry corrupted for later phases. Focus is the write's
            # precondition; when it never settles, the failure is
            # the focus failure, in _focused_entry's own words.
            raise RuntimeError("native keyboard action did not focus exactly one editable entry")


def _entry_with_text(desktop, actor, value, directory=False):
    # The write's own proof is the text in the entry, not the AT-SPI
    # focused flag: after a display-scale change System Monitor's
    # entry holds the typed text while never reporting focused (run
    # 48944140730), so _focused_entry convicts a write that landed.
    # Exactly one editable entry must hold exactly the written text;
    # anything else is the same failure the old read reported.
    # A directory path typed into Nautilus's location bar is completed
    # with a trailing slash (run 51950852837), so directory writes accept it.
    accepted = (value, value + "/") if directory else (value,)

    def matches(tree):
        entries = [n for n in _visible(tree) if n.get("editable")
                   and n.get("role") != "password text"]
        return len(entries) == 1 and entries[0].get("text") in accepted

    try:
        tree = desktop.await_state("write-entry-text", lambda: desktop.tree(actor), matches, timeout=10)
    except TimeoutError:
        raise RuntimeError("physical keyboard entry consumer differs from requested text")
    entries = [n for n in _visible(tree) if n.get("editable") and n.get("role") != "password text"]
    return entries[0]


def _editable_entries(tree):
    return [n for n in _visible(tree) if n.get("editable") and n.get("role") != "password text"]


def _entries_seen(expired):
    """What a timed-out entry wait last saw: text lengths, never the text."""
    tree = getattr(expired, "last_observation", None)
    if tree is None:
        return "no tree was read: " + str(expired)
    entries = _editable_entries(tree)
    focused = [f"{n.get('role')} {(n.get('name') or '')[:60]!r}" for n in tree["nodes"] if n.get("focused")]
    return (f"{len(entries)} visible editable entries, text lengths "
            f"{[len(n.get('text') or '') for n in entries]}; focused: " + (", ".join(focused) or "nothing"))


class _SearchBarStuck(RuntimeError):
    """One stage of reopening System Monitor's search bar did not settle."""

    def __init__(self, stage, observation, seen=""):
        super().__init__(stage + (": " + seen if seen else ""))
        self.stage, self.last_observation, self.seen = stage, observation, seen


def _toggle_search(desktop, actor, label, stage, toggle, settled):
    try:
        toggle()
        desktop.await_state(label, lambda: desktop.tree(actor), settled, timeout=10)
    except TimeoutError as error:
        raise _SearchBarStuck(stage + " wait expired", getattr(error, "last_observation", None),
                              _entries_seen(error)) from error


def _reopen_by_keyboard(desktop, actor, empty):
    """Close and reopen System Monitor's search bar: its Ctrl+F toggles the
    bar, and GTK clears the entry on close and focuses it on open."""
    def press():
        desktop.keys("ctrl", "f")
    _toggle_search(desktop, actor, "search-bar-closed", "Ctrl+F close", press,
                   lambda tree: not _editable_entries(tree))
    _toggle_search(desktop, actor, "search-bar-reopened-empty", "Ctrl+F reopen", press, empty)


def _reopen_by_pointer(desktop, actor, empty):
    """The same through the header bar's Search toggle, which needs no
    keyboard focus. A bar that is already closed takes one click."""
    def click():
        tree = desktop.tree(actor)
        toggles = [n for n in _visible(tree) if n.get("role") == "toggle button"
                   and n.get("name") == "Search" and n.get("sensitive")]
        if len(toggles) != 1:
            raise _SearchBarStuck(f"pointer found {len(toggles)} Search toggle buttons, expected one", tree)
        desktop.click_path(actor, toggles[0]["path"])
    if _editable_entries(desktop.tree(actor)):
        _toggle_search(desktop, actor, "search-bar-pointer-closed", "pointer close", click,
                       lambda tree: not _editable_entries(tree))
    _toggle_search(desktop, actor, "search-bar-pointer-reopened-empty", "pointer reopen", click, empty)


def _keyboard_facts(desktop, actor):
    """What the compositor says of the window's keyboard, for a failure only."""
    try:
        focus = "yes" if _window_keyboard_focused(desktop, actor) else "no"
    except Exception as error:
        focus = "unknown (" + type(error).__name__ + ")"
    scale = getattr(desktop, "scale", None)
    return ("compositor reports actual_keyboard_focus for this window: " + focus
            + ("" if scale is None else f"; display scale {scale:g}"))


def _clear_entry(desktop, actor, node, reopen_search=False):
    # Window focus, which _click_entry accepts, does not prove that the
    # entry takes Ctrl+A. System Monitor's search bar captures keys typed
    # anywhere in its window, so with the select-all lost the text would
    # append to the query already held; run 49951040899 read
    # "tcsel5467e424tcsel5467e424". That cause is inferred, so the entry
    # must read empty before anything is typed. In run 51315164782 it never
    # did, probably because the click gave the entry no keyboard focus.
    # `reopen_search` then reopens the search bar, once by keyboard and, as
    # Ctrl+F did not reach it either in run 51399409689, once by pointer; the
    # caller types without another click.
    def empty(tree):
        entries = _editable_entries(tree)
        return len(entries) == 1 and entries[0].get("text") == ""

    expired = None
    for attempt in range(2):
        if attempt:
            desktop.click_path(actor, node["path"])
        desktop.keys("ctrl", "a")
        desktop.keys("backspace")
        try:
            desktop.await_state("write-entry-cleared", lambda: desktop.tree(actor), empty, timeout=10)
            return
        except TimeoutError as error:
            expired = error
    message, seen = "native entry could not be cleared before typing: ", _entries_seen(expired)
    if reopen_search:
        stages = []
        for reopen in (_reopen_by_keyboard, _reopen_by_pointer):
            try:
                reopen(desktop, actor, empty)
                return
            except _SearchBarStuck as error:
                expired = error
                stages.append(error)
        # The leg report keeps 500 characters: each stage's name comes before
        # what that stage saw.
        message += ("the search bar did not close and reopen empty: " + ", ".join(error.stage for error in stages)
                    + "; " + _keyboard_facts(desktop, actor) + "; first ")
        seen += "".join("; then " + error.seen for error in stages if error.seen)
    failure = RuntimeError(message + seen)
    # The leg's failure report can then say what was on screen.
    failure.last_observation = getattr(expired, "last_observation", None)
    raise failure from expired


def _write_entry(desktop, actor, node, value, reopen_search=False, directory=False):
    _click_entry(desktop, actor, node)
    _clear_entry(desktop, actor, node, reopen_search)
    desktop.type_ascii(value)
    return _entry_with_text(desktop, actor, value, directory)


def _search(desktop, actor, query, reopen_search=False):
    # A search entry named only by its placeholder has the empty name, and
    # Ctrl+F toggles search bars closed in System Monitor (interface.cpp
    # on_activate_search) and Logs (gl-window.c win.search): an open bar's
    # entry is used as it stands, focused or not.
    entries = [n for n in _visible(desktop.tree(actor)) if n.get("editable")
               and n.get("role") not in ("password text", "spin button") and n.get("sensitive", True)]
    if entries:
        _require(len(entries) == 1, "native search entry is ambiguous")
        field = entries[0]
    else:
        desktop.keys("ctrl", "f")
        field = _focused_entry(desktop, actor)
    return _write_entry(desktop, actor, field, query, reopen_search)


def _ime_search(desktop, actor, query, reopen_search=False):
    field = _search(desktop, actor, query, reopen_search)
    result = desktop.ime(actor, field.get("name", ""), field_path=field["path"])
    restored = _write_entry(desktop, actor, _focused_entry(desktop, actor), query, reopen_search)
    return {"composition": result, "restored": restored}


def _copy_entry(desktop, actor, expected, directory=False):
    # directory=True accepts the path with one trailing slash, as
    # _entry_with_text does: Nautilus completes the location entry
    # asynchronously, so the entry may gain the slash between the write's
    # read and this copy. Source and clipboard are each checked against
    # the same accepted set rather than the state the write happened to see.
    accepted = (expected, expected + "/") if directory else (expected,)
    _require(_focused_entry(desktop, actor).get("text") in accepted, "clipboard source entry is not focused exact text")
    desktop.keys("ctrl", "a")
    desktop.keys("ctrl", "c")
    result = desktop.clipboard()
    _require(base64.b64decode(result["base64"]).decode() in accepted, "native clipboard does not contain selected app text")
    return result


def _select_table_row(desktop, actor, name):
    nodes = _visible(desktop.tree(actor))
    tables = [node for node in nodes if node.get("role") in ("table", "tree table", "tree")
              and any(child.get("name") == name and child["path"][:len(node["path"])] == node["path"]
                      for child in nodes)]
    _require(len(tables) == 1, "native result table is missing or ambiguous")
    path = tables[0]["path"]
    # Keyboard traversal selects without GtkColumnView's single-click activation.
    for _ in range(len(nodes) + 1):
        tree = desktop.tree(actor)
        if any(node.get("focused") and node["path"][:len(path)] == path for node in _visible(tree)):
            break
        desktop.keys("tab")
    else:
        raise RuntimeError("native keyboard traversal did not enter result table")
    desktop.keys("home")
    for _ in range(len(nodes) + 1):
        tree = desktop.tree(actor)
        visible = _visible(tree)
        if any(node.get("selected") and node["path"][:len(path)] == path
               and (node.get("name") == name or any(
                   child.get("name") == name and child["path"][:len(node["path"])] == node["path"]
                   for child in visible)) for node in visible):
            return tree
        desktop.keys("down")
    raise RuntimeError("native keyboard selection did not reach exact result row " + name)


def _record(desktop, actor, operation, evidence):
    evidence["native_interfaces"] = desktop.guest("system", "interfaces", app_id=actor["id"])
    extras = {}
    if "ime" not in evidence:
        applicability = evidence.get("ime_applicability")
        _require(isinstance(applicability, dict) and applicability.get("status") == "not-applicable"
                 and applicability.get("original_interface") and applicability.get("reason"),
                 "system app lacks actual original-frontend IME evidence or verified specific interface applicability")
        extras["ime_applicability"] = applicability
    if actor["id"] == "org.gnome.baobab":
        evidence["portal_applicability"] = "Actual native folder picker grant/cancel and original caller restoration exercised; picker-owned IME is interoperability only, not original-app composition"
    elif actor["id"] == "org.gnome.DiskUtility":
        evidence["portal_applicability"] = "Native destructive-format confirmation granted/cancelled; real Files clipboard consumer transfers data without a portal grant API"
    else:
        evidence["portal_applicability"] = "Principal operation uses native application/session services, not a portal grant; installed desktop MIME declarations and applicable actual handler consumption retained"
    return desktop.result(actor, operation, evidence, **extras)


def _deny_shortcut_inhibit(desktop, actor, name, reenter):
    """Answer the shell's shortcuts-inhibit prompt for `actor` with Deny.

    gtk-vnc grabs the keyboard when the pointer enters its display, and
    GTK 3's Wayland keyboard grab asks the compositor to inhibit its
    shortcuts. Like GNOME 51's InhibitShortcutsDialog, the shell first asks
    in an overlay that holds the keyboard until answered (run 46166901130:
    the typed command never reached the remote session). Deny keeps the
    desktop's shortcuts (the cross-cut locks with Super+L) while the
    display keeps ordinary keyboard focus. The shell stores the verdict, so
    later grabs are answered without a prompt.

    Only a pointer entering the display once its connection is initialized
    grabs; an earlier entry is ignored. While no prompt shows, `reenter`
    moves the pointer out and back in every few seconds, never across a
    prompt already up.
    """
    entered = [time.monotonic()]

    def asked(tree):
        if any(n.get("name") == "Deny" and n.get("sensitive") for n in _visible(tree)):
            return True
        if time.monotonic() - entered[-1] >= 3:
            reenter()
            entered.append(time.monotonic())
        return False
    # The shell's accessibility read can fail while the prompt maps (run
    # 46173659269: shell-actor exited 1), so it is retried within the wait.
    prompt = desktop.await_state("shortcut-inhibit-consent", lambda: desktop.tree(desktop.shell_actor()),
                                 asked, timeout=30)
    shell = prompt["actor"]
    _require("Allow " + name + " to inhibit shortcuts?" in _strings(prompt),
             "shortcut inhibit consent belongs to a different app")
    denies = [n for n in _visible(prompt) if n.get("name") == "Deny" and n.get("sensitive")
              and n.get("role") in ("push button", "button")]
    _require(len(denies) == 1, "expected one live native control 'Deny'; found " + str(len(denies)))
    desktop.press_observed(shell, prompt, denies[0])
    answered = desktop.await_state("shortcut-inhibit-denied", desktop.state,
        lambda state: not any(row["namespace"] == "tuna-shortcut-consent" for row in state["layers"])
        and (state.get("native_keyboard_focus") or {}).get("client_pid") == actor["pid"])
    return {"prompt": prompt, "answer": "Deny", "after": answered}


def _connections(desktop):
    endpoint = desktop.guest("system", "remote-prepare")
    actor = desktop.start("org.gnome.Connections", "Connections")
    evidence = {"endpoint": endpoint}
    if _shown(desktop, actor, "No Thanks"):
        # The welcome is a transient dialog over the main window; the
        # journey continues in the window it was transient for.
        actor = desktop.dismiss_transient(
            actor, lambda: _click(desktop, actor, "No Thanks", roles=("push button", "button")))
    if _shown(desktop, actor, "Continue"):
        _click(desktop, actor, "Continue", roles=("push button", "button"))
    _click(desktop, actor, "New", "New Connection", "Add Connection", roles=("push button", "button", "toggle button"))
    entry = _focused_entry(desktop, actor)
    evidence["ime"] = desktop.ime(actor, entry.get("name", ""), field_path=entry["path"])
    _write_entry(desktop, actor, _focused_entry(desktop, actor), endpoint["uri"])
    evidence["uri_clipboard"] = _copy_entry(desktop, actor, endpoint["uri"])
    desktop.keys("esc")
    _require(desktop.guest("system", "remote-read")["result"] is None, "cancelled connection editor produced remote output")
    evidence["native_vnc_handler"] = desktop.open_default(endpoint["descriptor"])
    desktop.select(actor)
    # Connections is DBusActivatable, so the default handler reaches it as
    # Application.open(): add_connection_from_file() imports the descriptor
    # as an unsaved tile and connects nothing (application.vala). That
    # import sets no protocol, so the tile reads the scheme-less
    # Uri.join() "//127.0.0.1:5991" (run 46155322618), and it is never
    # written to the connections database.
    evidence["imported_descriptor"] = _await_text(desktop, actor, "connections-imported-descriptor",
                                                  endpoint["uri"].removeprefix("vnc:"))
    # The persisted endpoint is the one the New Connection editor's Connect
    # adds (Database.add_connection); its tile reads that exact URI.
    _click(desktop, actor, "New", "New Connection", "Add Connection", roles=("push button", "button", "toggle button"))
    _write_entry(desktop, actor, _focused_entry(desktop, actor), endpoint["uri"])
    _click(desktop, actor, "Connect", roles=("push button", "button"))

    def password(current, value):
        # The credential prompt is Connections' own modal DialogsWindow, a
        # separate toplevel transient for the main window.
        dialog = desktop.transient(current, "connections-auth-dialog")
        tree = desktop.await_state("connections-password", lambda: desktop.tree(dialog),
            lambda data: any(n.get("role") == "password text" for n in _visible(data)))
        matches = [n for n in _visible(tree) if n.get("role") == "password text"]
        _require(len(matches) == 1, "remote password field missing/ambiguous")
        desktop.click_path(dialog, matches[0]["path"])
        desktop.keys("ctrl", "a")
        desktop.type_ascii(value)
        _click(desktop, dialog, "Sign In", "Authenticate", "Connect", roles=("push button", "button"))
        desktop.await_state("connections-auth-dialog-closed", desktop.state,
                            lambda state: not any(row["id"] == dialog["window_id"] for row in state["windows"]))

    def reopen(current):
        saved = _await_text(desktop, current, "connections-saved-endpoint", endpoint["uri"])
        names = [n for n in _visible(saved) if n.get("name") == endpoint["uri"] and n.get("role") == "label"]
        _require(len(names) == 1, "saved native endpoint is missing or ambiguous")
        desktop.click_path(current, names[0]["path"])
        ready = desktop.await_state("connections-auth-or-rfb",
            lambda: {"state": desktop.state(), "tree": desktop.tree(current)},
            lambda data: any(row["parent_window_id"] == current["window_id"] and row["app_id"] == current["id"]
                             for row in data["state"]["windows"])
            or any(n.get("role") == "drawing area" for n in _visible(data["tree"])))
        if not any(n.get("role") == "drawing area" for n in _visible(ready["tree"])):
            password(current, endpoint["password"])
        return saved

    def enter_display(current):
        """Move the pointer from the header bar into the connected display.

        gtk-vnc grabs the keyboard, the grab that asks to inhibit
        shortcuts, only when the pointer enters its initialized display
        (vncdisplay.c enter_event). The pointer still rested where the
        saved-endpoint tile was when the display mapped under it (run
        46182010858: (722, 540) throughout), so it never entered it and no
        prompt came. A user's pointer arriving over the display enters it.
        """
        tree = desktop.await_state("connections-real-rfb-display", lambda: desktop.tree(current),
            lambda data: any(n.get("role") == "drawing area" for n in _visible(data)))
        areas = [n for n in _visible(tree) if n.get("role") == "drawing area"]
        _require(len(areas) == 1, "real native RFB canvas is missing/ambiguous")
        top = areas[0]["bounds"][1]
        header = [n for n in _visible(tree) if n.get("role") == "label" and n.get("bounds")
                  and n["bounds"][2] > 0 and n["bounds"][3] > 0 and n["bounds"][1] + n["bounds"][3] <= top]
        _require(bool(header), "no header label above the real RFB canvas")
        desktop.cross_into(current, tree, header[0], areas[0])
        return areas[0]

    def remote_focus(current):
        """Give the connected display keyboard focus, as a keyboard user does.

        gtk-vnc 1.6.0 takes button presses only in a capture-phase gesture
        (vncdisplay.c, ad32410 "Add support for extended mouse buttons"),
        while Connections lays an above-child GtkEventBox over the display
        and re-emits its events with gtk_widget_event() (display-view.ui,
        display-view.vala on_event_box_event), which runs only target- and
        bubble-phase controllers (GTK 3 gtkwidget.c
        _gtk_widget_run_controllers). A click never reaches the display, so
        it never takes focus (send_buttons → gtk_widget_grab_focus) and the
        typed keys stayed with the window (run 46216224335: 486 key events
        delivered to Connections, none reached the remote xterm). Tab walks
        the window's focus chain into the display; pointer motion still
        reaches it (motion_notify_event), so the remote pointer rests where
        the display was entered, over the remote xterm.
        """
        enter_display(current)
        for _ in range(20):
            tree = desktop.tree(current)
            if any(n.get("role") == "drawing area" and n.get("focused") for n in _visible(tree)):
                return tree
            desktop.keys("tab")
        raise RuntimeError("Tab never moved keyboard focus into the connected display")

    password(actor, "NotThePassword")
    evidence["wrong_auth"] = desktop.await_state("connections-wrong-password", lambda: desktop.tree(actor),
        lambda tree: "authentication failed" in _strings(tree).lower())
    denied = desktop.guest("system", "remote-read")
    _require(denied["result"] is None, "wrong-auth control unexpectedly executed remote command")
    evidence["wrong_auth_backend"] = denied
    reopen(actor)
    # Entering the display asks for the grab; no click yet, since the
    # prompt may already cover the display (run 46210964336: it mapped as
    # the credential dialog closed over the pointer) and a press there
    # would land on the shell's prompt, not on the remote desktop.
    enter_display(actor)
    evidence["shortcut_consent"] = _deny_shortcut_inhibit(desktop, actor, "Connections",
                                                          reenter=lambda: enter_display(actor))
    # With the prompt answered, the display takes keyboard focus (the
    # stored verdict answers its next grab).
    evidence["display_focus"] = remote_focus(actor)
    command = "printf '%s\\n' " + shlex.quote(endpoint["token"]) + " > " + shlex.quote(endpoint["output"]) + "; cat " + shlex.quote(endpoint["output"])
    desktop.type_ascii(command)
    desktop.keys("ret")
    try:
        typed = desktop.await_state("connections-remote-command", lambda: desktop.guest("system", "remote-read"),
                                     lambda state: state["result"] == endpoint["token"] + "\n")
    except TimeoutError:
        # What the display showed is the remote session's own account of
        # where the typed command went.
        desktop.observe("connections-remote-command-timeout", actor)
        raise
    evidence["typed_command"] = {"command": command, "readback": typed, "frame": desktop.observe("connections-remote-output", actor)}
    # Local → remote: the URI copied from Connections' own entry above is
    # the local clipboard, and Connections forwards it to the server
    # (vnc-connection.vala on_owner_change_cb → display.client_cut_text).
    # Remote → local is not claimed: gtk-vnc 1.6.0 negotiates the extended
    # clipboard and, with clipboard sync off by default, discards inbound
    # text (vncdisplay.c on_clipboard_text_received), while Connections 51
    # listens only to vnc-server-cut-text; GNOME itself does not deliver it.
    local_source = desktop.clipboard()
    _require(base64.b64decode(local_source["base64"]).decode() == endpoint["uri"],
             "local clipboard no longer holds the URI copied from Connections")
    remote_clip = desktop.await_state("connections-local-to-remote-clipboard", lambda: desktop.guest("system", "remote-read"),
        lambda state: state["clipboard_status"]["returncode"] == 0 and state["clipboard"] == endpoint["uri"])
    evidence["clipboard"] = {"local_source": local_source, "remote": remote_clip}
    _click(desktop, actor, "Disconnect", roles=("push button", "button"))
    evidence["disconnected_ui"] = _await_text(desktop, actor, "connections-disconnected-saved-endpoint", "127.0.0.1")
    evidence["disconnected_backend"] = desktop.await_state("connections-native-disconnect", lambda: desktop.guest("system", "remote-read"),
        lambda state: not state["established"])
    evidence["endpoint_stop"] = desktop.guest("system", "remote-stop")
    revived = desktop.guest("system", "remote-prepare")
    _require(revived["xvnc"]["start_ticks"] != endpoint["xvnc"]["start_ticks"], "endpoint restart did not change real packaged server process")
    evidence["restarted_endpoint"] = revived
    reopen(actor)
    last_result = typed["result"]
    def probe(current, phase):
        nonlocal last_result
        unchanged = desktop.guest("system", "remote-read")
        _require(unchanged["result"] == last_result,
                 "remote consumer payload changed between actual scale/lock/restart observations")
        desktop.select(current)
        remote_focus(current)
        token = endpoint["token"] + "_" + phase
        command = "printf '%s\\n' " + shlex.quote(token) + " > " + shlex.quote(endpoint["output"])
        desktop.type_ascii(command)
        desktop.keys("ret")
        state = desktop.await_state("connections-" + phase, lambda: desktop.guest("system", "remote-read"),
                                     lambda data: data["result"] == token + "\n")
        _require(bool(state["established"]), "remote operation has no actual RFB TCP connection")
        last_result = state["result"]
        return {"unchanged_before_operation": unchanged, "consumer": state,
                "frame": desktop.observe("connections-" + phase, current)}
    def restart_probe(current, phase):
        return {"saved_endpoint": reopen(current), "operation": probe(current, phase)}
    desktop.crosscut(actor, probe, restart_probe=restart_probe)
    return _record(desktop, actor, "packaged-xvnc-remote-command-auth-disconnect-restart", evidence)


def _software(desktop):
    # The guest owns the one supported fixture (system.py
    # _flatpak_configuration): genuine org.gnome.gitg/stable from Flathub.
    args = {"app_id": "org.gnome.gitg", "branch": "stable"}
    remote = desktop.guest("system", "flatpak-remote-prepare", **args)
    catalog = desktop.guest("system", "flatpak-catalog-prepare", **args)
    fixture = desktop.guest("system", "flatpak-history-prepare", **args)
    actor = desktop.start("org.gnome.Software", "Software")
    evidence = {"remote": fixture, "remote_preparation": remote, "catalog_preparation": catalog,
                "scope": "ordinary-UID1000-supported-user-Flathub"}
    if _shown(desktop, actor, "Let's Go Shopping", "Let’s Go Shopping"):
        _click(desktop, actor, "Let's Go Shopping", "Let’s Go Shopping", roles=("push button", "button"))
    evidence["ime"] = _ime_search(desktop, actor, args["app_id"])
    evidence["search_clipboard"] = _copy_entry(desktop, actor, args["app_id"])
    _await_text(desktop, actor, "software-real-appstream-result", "gitg", timeout=30)
    # The image configures its own .flatpakref default (Marlin: Bazaar), so
    # the session's default is recorded as honouring that configuration and
    # the file is opened in Software, the app under test, through Software's
    # own .flatpakref entry (system.py _flatpakref_open).
    default = desktop.guest("desktop", "default-handler", path=fixture["flatpakref"])
    opened = desktop.guest("system", "flatpakref-open", **args)
    _require(default["default_handler"] == opened["xdg_mime_default"] == opened["configured_default"]["desktop_id"],
             "session .flatpakref default handler differs from the image's configured default")
    evidence["flatpakref_default_handler"] = {"gio": default, "xdg_mime": opened["xdg_mime_default"],
                                              "configured": opened["configured_default"],
                                              "claim": "session honours the image's configured default; Software is not asserted as default"}
    evidence["software_flatpakref_open"] = opened
    desktop.select(actor)
    # The details page appears once Software has resolved the ref against
    # its remote: a temporary-installation transaction aborted when ready,
    # then the remote ref fetched (gs-flatpak.c gs_flatpak_file_to_app_ref),
    # both network round trips.
    _await_text(desktop, actor, "software-user-install-detail", "Install", timeout=30)
    # Software's source selector must explicitly select the user installation.
    # The origin selector is a GtkMenuButton (gs-details-page.ui
    # origin_button): a button holding a same-named toggle, which is the
    # one with an accessible action.
    _click(desktop, actor, "Flathub", "Flatpak", roles=("toggle button",))
    source_tree = desktop.tree(actor)
    user_rows = []
    for node in _visible(source_tree):
        if node.get("role") != "list item":
            continue
        subtree = {"nodes": [n for n in _visible(source_tree) if n["path"][:len(node["path"])] == node["path"]]}
        labels = _content_strings(subtree)
        if "Flathub" in labels and any(n.get("name") == "User" for n in subtree["nodes"]):
            user_rows.append(node)
    _require(len(user_rows) == 1, "native Software must expose exactly one real user Flathub source")
    evidence["native_user_source"] = source_tree
    desktop.click_path(actor, user_rows[0]["path"])
    absent = desktop.guest("system", "flatpak-read", **args)
    _require(not absent["installed"], "cancelled detail browsing installed the app")
    _click(desktop, actor, "Install", roles=("push button", "button"))
    # The details page swaps Install for its Cancel progress button while the
    # transaction runs (gs-details-page.c gs_details_page_refresh_progress:
    # INSTALLING/DOWNLOADING or a pending install job). Its completion is the
    # deployed exact commit; the user install of gitg pulls the GNOME 50
    # runtime, its locale and the GL/codecs extensions from Flathub (421 MB),
    # which took 31 s in run 46258341658.
    evidence["install_progress"] = desktop.await_state("software-native-ui-install-progress", lambda: desktop.tree(actor),
        lambda tree: any(n.get("name") == "Cancel" and n.get("role") in ("push button", "button") for n in _visible(tree)),
        timeout=30)
    installed = desktop.await_state("software-native-ui-install", lambda: desktop.guest("system", "flatpak-read", **args),
        lambda state: state["installed"] and state["commit"] == fixture["current_commit"], timeout=180)
    _require(installed["verified_signatures"] and installed["runtime_commit"], "native install lacks trusted exact app/runtime identities")
    evidence["installed"] = installed
    # Native remove confirmation is exercised negatively before actual update.
    # The details page re-renders once the install lands (run 46268981841
    # read it empty right then) and shows Uninstall for an installed app
    # (gs-details-page.c gs_details_page_refresh_buttons: button_remove).
    def control(*names):
        return lambda tree: any(n.get("name") in names and n.get("role") in ("push button", "button")
                                and n.get("sensitive", True) for n in _visible(tree))
    desktop.await_state("software-installed-uninstall-control", lambda: desktop.tree(actor),
                        control("Uninstall", "Remove"), timeout=30)
    _remove_confirmation(desktop, actor, "software-remove-confirmation")
    _click(desktop, actor, "Cancel", roles=("push button", "button"))
    cancelled = desktop.guest("system", "flatpak-read", **args)
    _require(cancelled["installed"] and cancelled["commit"] == installed["commit"], "cancelled Software removal changed installed state")
    evidence["cancel_remove"] = cancelled
    preparation = desktop.guest("system", "flatpak-old-baseline", commit=fixture["previous_commit"], **args)
    baseline = desktop.guest("system", "flatpak-read", **args)
    _require(baseline["installed"] and baseline["commit"] == fixture["previous_commit"],
             "supported user Flatpak historical update precondition was not installed")
    evidence["explicit_update_precondition_not_gui_proof"] = {"preparation": preparation, "readback": baseline}
    desktop.keys("alt", "left")
    def page_tabs(tree):
        return {n.get("name") for n in _visible(tree) if n.get("role") == "page tab"}
    tabs = page_tabs(desktop.await_state("software-overview-tabs", lambda: desktop.tree(actor),
                                         lambda tree: {"Explore", "Installed"} <= page_tabs(tree)))
    policy = desktop.guest("system", "software-update-policy")
    evidence["update_policy"] = policy
    deployed = baseline
    journey = "user-flathub-native-install-remove-update-disallowed-by-image"
    if not policy["allow_updates"]:
        # The image disables Software's update path (Marlin ships
        # org.gnome.software allow-updates=false, dconf-locked): GsShell binds
        # the Updates page's visibility to the loader's allow-updates
        # (gs-shell.c gs_shell_setup), so Software offers no update even for
        # the outdated gitg; updates belong to the image's own updater.
        _require("Updates" not in tabs, "Software shows its Updates page although the image disallows updates")
        evidence["update_disallowed_by_image"] = {"page_tabs": sorted(tabs), "frame": desktop.observe("software-no-updates-page", actor),
                                                  "outdated": desktop.guest("system", "flatpak-read", **args)}
        _require(evidence["update_disallowed_by_image"]["outdated"]["commit"] == fixture["previous_commit"],
                 "Software changed the outdated app although the image disallows updates")
    else:
        _click(desktop, actor, "Updates", roles=("page tab",))
        # Ctrl+R is the supported native refresh, not a helper-performed update.
        desktop.keys("ctrl", "r")
        _await_text(desktop, actor, "software-real-update-available", "gitg", timeout=30)
        # The online section lists gitg's row with its own "Update" button
        # (gs-app-row.c refresh, UPDATABLE_LIVE with show-update) beside the
        # section's "Update All" (gs-updates-section.c _update_buttons, ONLINE
        # kind). The row's button updates exactly that app
        # (_app_row_button_clicked_cb → gs_page_update_app); Update All would
        # update every online-updatable app the image happens to carry.
        updates = desktop.tree(actor)
        shown = _visible(updates)
        row_buttons = []
        for row in shown:
            if row.get("role") != "list item":
                continue
            subtree = [n for n in shown if n["path"][:len(row["path"])] == row["path"]]
            if "gitg" in _content_strings({"nodes": subtree}):
                row_buttons += [n for n in subtree if n.get("name") == "Update" and n.get("sensitive", True)
                                and n.get("role") in ("push button", "button")]
        _require(len(row_buttons) == 1, "Software's updates page must show exactly one Update button on gitg's row")
        evidence["update_control"] = {"tree": updates, "row_button": row_buttons[0]}
        desktop.click_path(actor, row_buttons[0]["path"])
        deployed = desktop.await_state("software-native-ui-update", lambda: desktop.guest("system", "flatpak-read", **args),
            lambda state: state["installed"] and state["commit"] == fixture["current_commit"], timeout=30)
        _require(deployed["permissions_sha256"] == installed["permissions_sha256"] and deployed["runtime"] == installed["runtime"],
                 "updated app permissions/runtime differ from genuine current install")
        evidence["updated"] = deployed
        journey = "user-flathub-native-install-update-remove"
    def probe(current, phase):
        desktop.select(current)
        _search(desktop, current, args["app_id"])
        frame = _await_text(desktop, current, "software-search-" + phase, "gitg", timeout=30)
        state = desktop.guest("system", "flatpak-read", **args)
        _require(state["installed"] and state["commit"] == deployed["commit"] and state["permissions_sha256"] == deployed["permissions_sha256"], "Software persistence/readback changed exact installed content")
        return {"search": frame, "installed": state, "frame": desktop.observe("software-" + phase, current)}
    def restart_probe(current, phase):
        data = probe(current, phase)
        _click(desktop, current, "gitg", roles=("label",))
        _await_text(desktop, current, "software-remove-after-restart", "Uninstall")
        _remove_confirmation(desktop, current, "software-remove-after-restart-confirmation")
        _click_settled(desktop, current, "software-remove-confirmed", "Uninstall", "Remove",
                       roles=("push button", "button"))
        removed = desktop.await_state("software-native-ui-remove", lambda: desktop.guest("system", "flatpak-read", **args),
                                       lambda state: not state["installed"], timeout=30)
        data["native_remove"] = removed
        return data
    desktop.crosscut(actor, probe, restart_probe=restart_probe)
    return _record(desktop, actor, journey, evidence)


# GTK 3 combo menus, in model order without separators (gtkcombobox.c moves
# across selectable menu items only): the Format Disk dialog's partitioning
# ids (gduformatdiskdialog.c populate_partitioning_combobox) and the create
# partition page's size units (create-partition-page.ui size_unit_combobox).
_PARTITIONING = ("dos", "gpt", "empty")
_SIZE_UNITS = ("bytes", "kB", "MB", "GB", "TB", "PB", "KiB", "MiB", "GiB", "TiB", "PiB")

# Arrow keys stepping the Disks volume grid: left to its first element, then
# right to its last, which passes every top-level element on the way.
_GRID_WALK = ("left",) * 4 + ("right",) * 4
# Seconds a key may leave the grid's name unchanged (it was at an end)
# before the next key goes.
_GRID_SETTLE = 1.5


def _combo_keys(order, current, wanted):
    """Keys moving a popped-up GTK 3 combo menu from `current` to `wanted` and activating it.

    The menu opens with the active item selected (gtkcombobox.c
    gtk_combo_box_menu_popup: gtk_menu_shell_select_item), Up/Down step
    across selectable items and Return activates one.
    """
    _require(current in order and wanted in order, "GTK combo choice outside its known model: " + repr((current, wanted)))
    steps = order.index(wanted) - order.index(current)
    return ("down" if steps > 0 else "up",) * abs(steps) + ("ret",)


def _choose_combo(desktop, actor, order, wanted, label):
    """Pick `wanted` in the one combo of `actor` named by an `order` entry, by pointer and keyboard.

    A GTK 3 combo box is named by the first string column of its active row
    (gtkcomboboxaccessible.c gtk_combo_box_accessible_get_name), so it is
    found by its current value and the choice is read back from its name. A
    press opens its menu (gtk_combo_box_menu_button_press) and the release
    that follows within MENU_SHELL_TIMEOUT leaves it open
    (gtkmenushell.c gtk_menu_shell_button_release); its items are reached by
    keyboard, the popup's own surface placing them outside window extents.
    """
    combos = [n for n in _visible(desktop.tree(actor)) if n.get("role") == "combo box" and n.get("name") in order]
    _require(len(combos) == 1, "GTK combo holding one of " + repr(order) + " is missing or ambiguous")
    combo = combos[0]
    depth = len(combo["path"])
    desktop.click_path(actor, combo["path"])
    # The popup menu is the combo's accessible child
    # (gtk_combo_box_accessible_ref_child) and a popup of the window.
    desktop.await_state(label + "-menu", lambda: {"tree": desktop.tree(actor), "state": desktop.state()},
        lambda data: any(n.get("role") == "menu" and len(n["path"]) > depth and n["path"][:depth] == combo["path"]
                         for n in _visible(data["tree"]))
        or any(row["id"] == actor["window_id"] and row.get("popups") for row in data["state"]["windows"]))
    for key in _combo_keys(order, combo["name"], wanted):
        desktop.keys(key)
    return desktop.await_state(label, lambda: desktop.tree(actor),
        lambda tree: any(n["path"] == combo["path"] and n.get("role") == "combo box" and n.get("name") == wanted
                         for n in _visible(tree)))


def _topmost(nodes):
    """The one node drawn above all others in `nodes`."""
    placed = sorted((n for n in nodes if n.get("bounds")), key=lambda n: n["bounds"][1])
    _require(len(placed) == len(nodes) and placed and (len(placed) == 1 or placed[0]["bounds"][1] < placed[1]["bounds"][1]),
             "topmost native control is missing, unplaced or ambiguous")
    return placed[0]


def _volume_grid(tree):
    """The Disks volume map's accessible.

    GduVolumeGrid draws its elements itself; its only accessible is a
    childless panel named "Volumes Grid" (gduvolumegrid.c
    gdu_volume_grid_constructed), renamed to the selected element's text
    on every selection (gdu_volume_grid_set_accessible_name_for_grid_element):
    "<label>\\nPartition 1\\n134 MB Ext4" for a filesystem
    (grid_element_set_details_for_device), "Free Space\\n<size>" for
    unallocated space (grid_element_set_details).
    """
    grids = [n for n in _visible(tree) if n.get("role") == "panel" and n.get("name")
             and not any(len(c["path"]) > len(n["path"]) and c["path"][:len(n["path"])] == n["path"]
                         for c in tree["nodes"])]
    _require(len(grids) == 1, "Disks volume grid is missing or ambiguous")
    return grids[0]


def _ext4_radio(tree):
    """The one Ext4 filesystem radio on the Format Volume page."""
    types = [n for n in _visible(tree)
             if "ext4" in (n.get("name") or "").lower() and n.get("role") == "radio button"]
    _require(len(types) == 1, "native Ext4 filesystem choice is missing or ambiguous")
    return types[0]


def _grid_walker(first_line, press):
    """A tree predicate stepping the focused volume grid until `first_line` heads its name.

    Left/Right select the neighbouring element and rename the grid
    (gduvolumegrid.c gdu_volume_grid_key_press_event); at an end they change
    nothing. A key goes once the previous one renamed the grid, or left it
    unchanged for _GRID_SETTLE seconds, so no element is stepped over unseen.
    """
    keys = list(_GRID_WALK)
    last = {"name": None, "at": None}

    def reached(tree):
        grid = _volume_grid(tree)
        name = grid["name"]
        if name.split("\n")[0] == first_line:
            return True
        now = time.monotonic()
        if not grid.get("focused") or not (last["at"] is None or name != last["name"]
                                           or now - last["at"] >= _GRID_SETTLE):
            return False
        _require(bool(keys), "Disks volume grid holds no element headed " + repr(first_line))
        press(keys.pop(0))
        last.update(name=name, at=now)
        return False
    return reached


def _disks(desktop):
    fixture = desktop.guest("system", "disk-prepare")
    actor = desktop.start("org.gnome.DiskUtility", "Disks")
    evidence = {"fixture": fixture}

    def select_disposable(current):
        # A drive row reads "<description>\n<vendor model>" (gdudevicetreemodel.c
        # update_drive), a removable drive's description "<size> Drive"
        # (udisks udisksobjectinfo.c): no /dev path, so the size picks it.
        size = int(fixture["before"]["disk"]["size"])
        rows = [n for n in _visible(desktop.tree(current)) if n.get("role") in ("table cell", "list item")
                and _display_size_matches(n.get("name", ""), size)]
        _require(len(rows) == 1, "native Disks cannot uniquely select the disposable device")
        desktop.click_path(current, rows[0]["path"])
        # The drive pane shows the selected drive's serial (gduwindow.c
        # update_device_page_for_drive: devtab-drive-serial-number-value-label).
        return _await_text(desktop, current, "disks-selected-serial", fixture["before"]["serial"])

    def select_volume(current, first_line):
        # A press selects the element under the pointer and focuses the grid
        # (gdu_volume_grid_button_press_event); arrow keys walk from there.
        desktop.click_at(current, _volume_grid(desktop.tree(current))["path"], 0.05, 0.5)
        desktop.await_state("disks-volume-grid-focused", lambda: desktop.tree(current),
                            lambda tree: bool(_volume_grid(tree).get("focused")))
        return desktop.await_state("disks-volume-" + first_line.lower().replace(" ", "-"), lambda: desktop.tree(current),
                                   _grid_walker(first_line, desktop.keys), timeout=30)

    def windows_over(current):
        return [row for row in desktop.state()["windows"]
                if row["parent_window_id"] == current["window_id"] and row["app_id"] == current["id"]]

    def gone(window, label):
        desktop.await_state(label, desktop.state,
                            lambda state: not any(row["id"] == window["window_id"] for row in state["windows"]))

    def format_dialog():
        # Ctrl+D is win.format-disk's accelerator (gduapplication.c
        # gdu_application_startup); Drive Options is an icon-only menu button
        # (disks.ui drive-menu-button: view-more-symbolic), which
        # gtkimageaccessible.c name_from_icon_name leaves unnamed. The dialog
        # is its own toplevel transient for the window
        # (gduformatdiskdialog.c gdu_format_disk_dialog_show).
        desktop.select(actor)
        desktop.keys("ctrl", "d")
        dialog = desktop.transient(actor, "disks-format-disk-dialog")
        _await_text(desktop, dialog, "disks-format-disk-partitioning", "Partitioning")
        # Removable drives under 2 TB default to MBR
        # (populate_partitioning_combobox), so GPT is chosen in the menu.
        evidence.setdefault("gpt_choices", []).append(
            _choose_combo(desktop, dialog, _PARTITIONING, "gpt", "disks-format-disk-gpt"))
        return dialog

    def confirm_format(dialog, answer):
        # at-spi2-core names ATSPI_ROLE_PUSH_BUTTON "button" (the tree's
        # Cancel and Format… in run 46302219572); older ones "push button".
        _click(desktop, dialog, "Format…", roles=("push button", "button"))
        # format_disk_dialog_response_cb hides the dialog, then asks through
        # a GtkMessageDialog transient for the main window
        # (gduutils.c gdu_utils_show_confirmation).
        gone(dialog, "disks-format-disk-dialog-hidden")
        confirm = desktop.transient(actor, "disks-format-confirmation")
        _await_text(desktop, confirm, "disks-format-confirmation-question", "Are you sure you want to format the disk?")
        _click(desktop, confirm, answer, roles=("push button", "button"))
        gone(confirm, "disks-format-confirmation-answered")

    def filesystem(state):
        matches = [n for n in state["filesystems"] if n.get("fstype") == "ext4" and n.get("label") == fixture["label"]]
        if len(matches) != 1:
            return None
        fs = matches[0]
        _require(64 * 1024 ** 2 <= int(fs["size"]) <= 224 * 1024 ** 2, "native partition size did not reserve independent negative block region")
        _require(int(fs["start"]) * 512 + int(fs["size"]) <= state["negative_block_offset"], "native partition overlaps unselected negative block control")
        _require(state["unallocated_mib_sha256"] == fixture["before"]["unallocated_mib_sha256"], "native operation changed unallocated block control")
        return fs

    # Mount, Unmount and Create Partition act on the grid's selected volume
    # from the icon-only volume toolbar (disks.ui 46.1 toolbutton-mount,
    # toolbutton-unmount, toolbutton-partition-create). Each holds its
    # GtkImage as a child, not as its image property, which is all
    # gtkbuttonaccessible.c gtk_button_accessible_get_name reads, so they are
    # unnamed (run 46309595052); their tooltips describe them.
    def mount(current):
        select_volume(current, fixture["label"])
        _click_described(desktop, current, "Mount selected partition")
        state = desktop.await_state("disks-native-mount", lambda: desktop.guest("system", "disk-read"),
                                    lambda data: bool(data["mounted"]))
        _await_text(desktop, current, "disks-native-mounted-path", state["mounted"][0])
        return state

    def unmount(current):
        select_volume(current, fixture["label"])
        _click_described(desktop, current, "Unmount selected partition")
        return desktop.await_state("disks-native-unmount", lambda: desktop.guest("system", "disk-read"), lambda state: not state["mounted"])

    def payload_matches(state, raw=False):
        return any(p["sha256"] == fixture["payload_sha256"] and p["negative_sha256"] == fixture["negative_sha256"]
                   for p in state["raw_payloads" if raw else "payloads"])

    evidence["selected_device"] = select_disposable(actor)
    evidence["actual_active_allow_inactive_deny_policy"] = desktop.guest("system", "disk-policy", actor=actor)
    confirm_format(format_dialog(), "Cancel")
    # A cancelled confirmation destroys the Format Disk dialog too
    # (format_disk_dialog_response_cb), so nothing of Disks stays open over it.
    _require(not windows_over(actor), "cancelled destructive confirmation left a Disks dialog open")
    denied = desktop.guest("system", "disk-read")
    _require(denied["device_sha256"] == fixture["before"]["device_sha256"] and not denied["mounted"], "cancelled destructive confirmation changed disposable storage")
    evidence["cancelled_destructive_consent"] = denied
    confirm_format(format_dialog(), "Format")
    evidence["native_gpt_format"] = desktop.await_state("disks-native-gpt-format", lambda: desktop.guest("system", "disk-read"),
        lambda state: state["disk"].get("pttype") == "gpt" and state["device_sha256"] != fixture["before"]["device_sha256"])
    select_volume(actor, "Free Space")
    _click_described(desktop, actor, "Create partition in unallocated space")
    create = desktop.transient(actor, "disks-create-partition-dialog")
    desktop.await_state("disks-create-partition-page", lambda: desktop.tree(create),
                        lambda tree: any(n.get("role") == "spin button" for n in _visible(tree)))
    # The size unit is a GtkComboBoxText named by its active text, MB for
    # any 10 MB..10 GB space (gduutils.c gdu_utils_get_default_unit); the
    # partition size is a mnemonic-labelled spin, unnamed, above the Free
    # Space Following spin (create-partition-page.ui).
    evidence["size_unit"] = _choose_combo(desktop, create, _SIZE_UNITS, "MB", "disks-partition-size-unit")
    size = _topmost([n for n in _visible(desktop.tree(create)) if n.get("role") == "spin button"])
    desktop.click_path(create, size["path"])
    desktop.keys("ctrl", "a")
    desktop.type_ascii("128")
    desktop.keys("tab")
    desktop.await_state("disks-partition-size-128", lambda: desktop.tree(create),
        lambda tree: any(n["path"] == size["path"] and re.fullmatch(r"128(?:[.,]0*)?", n.get("text") or "")
                         for n in tree["nodes"]))
    _click(desktop, create, "Next", roles=("push button", "button"))
    # The Format Volume page's name entry is mnemonic-labelled, unnamed
    # (create-filesystem-page.ui name_entry), and the page's only text field.
    def name_entries(tree):
        return [n for n in _visible(tree) if n.get("editable") and n.get("role") in ("text", "entry")]
    page = desktop.await_state("disks-format-volume-page", lambda: desktop.tree(create),
                               lambda tree: len(name_entries(tree)) == 1)
    name = name_entries(page)[0]
    evidence["ime"] = desktop.ime(create, name.get("name", ""), field_path=name["path"])
    # The page defaults to FAT, whose volume label caps at 11 characters:
    # typing the 14-character fixture label first truncates it, so Ext4
    # (16) is chosen before the name is entered (runs 46353596886,
    # 46384884068 kept only the label's first 11 characters).
    radio = _ext4_radio(desktop.tree(create))
    desktop.click_path(create, radio["path"])
    desktop.await_state("disks-ext4-chosen", lambda: desktop.tree(create),
        lambda tree: any(n["path"] == radio["path"] and n.get("checked") for n in tree["nodes"]))
    renamed = desktop.tree(create)
    _require(len(name_entries(renamed)) == 1, "native Format Volume name entry is missing or ambiguous")
    _write_entry(desktop, create, name_entries(renamed)[0], fixture["label"])
    evidence["volume_label_clipboard"] = _copy_entry(desktop, create, fixture["label"])
    _click(desktop, create, "Create", roles=("push button", "button"))
    formatted = desktop.await_state("disks-native-ext4-create", lambda: desktop.guest("system", "disk-read"), lambda state: filesystem(state) is not None, timeout=30)
    fs_identity = filesystem(formatted)
    _require(bool(fs_identity.get("uuid")), "native formatted filesystem lacks actual persistent UUID")
    evidence["native_ext4"] = formatted
    mounted = mount(actor)
    _require(len(mounted["mounted"]) == 1, "disposable fixture mounted at ambiguous destinations")
    destination = mounted["mounted"][0]
    files = desktop.start("org.gnome.Nautilus", "Files")
    desktop.enter_location(files, fixture["source"], label="disks-files-source-location")
    _await_text(desktop, files, "disks-files-source", "qualification.txt")
    _await_text(desktop, files, "disks-files-negative-source", "negative.bin")
    desktop.keys("ctrl", "a")
    desktop.keys("ctrl", "c")
    copied = desktop.clipboard(mime="text/uri-list")
    uris = {line.strip() for line in base64.b64decode(copied["base64"]).decode().splitlines() if line.strip() and not line.startswith("#")}
    _require(uris == {"file://" + fixture["source"] + "/qualification.txt", "file://" + fixture["source"] + "/negative.bin"}, "native Files clipboard did not select exact owned disk payload controls")
    desktop.enter_location(files, destination, label="disks-files-destination-location")
    _await_text(desktop, files, "disks-files-mounted-destination", fixture["label"])
    desktop.keys("ctrl", "v")
    data = desktop.await_state("disks-native-files-payload-copy", lambda: desktop.guest("system", "disk-read"), payload_matches)
    evidence["native_files_consumer"] = {"actor": files, "clipboard": copied, "readback": data, "frame": desktop.observe("disks-files-payload", files)}
    desktop.close(files)
    desktop.select(actor)
    evidence["unmounted"] = unmount(actor)
    _require(payload_matches(evidence["unmounted"], raw=True), "unmounted ext4 raw payload does not match actual GUI-copied bytes")

    def probe(current, phase):
        desktop.select(current)
        _await_text(desktop, current, "disks-filesystem-label-" + phase, fixture["label"])
        desktop.keys("tab")
        focus = desktop.tree(current)
        _require(any(n.get("focused") for n in _visible(focus)), "Disks native keyboard navigation has no focused control")
        state = desktop.guest("system", "disk-read")
        observed = filesystem(state)
        _require(observed is not None and observed["uuid"] == fs_identity["uuid"] and not state["mounted"], "native filesystem UUID/mount persistence changed")
        _require(payload_matches(state, raw=True), "persisted filesystem content differs from actual native data operation")
        return {"device": state, "focus": focus, "frame": desktop.observe("disks-" + phase, current)}

    def restart_probe(current, phase):
        selected = select_disposable(current)
        # The restarted grid selects its first element; the label shows once
        # the filesystem is the selected volume.
        select_volume(current, fixture["label"])
        data = probe(current, phase)
        data["selected_serial"] = selected
        mount(current)
        data["persistent_payload"] = desktop.await_state("disks-persistent-remount", lambda: desktop.guest("system", "disk-read"), payload_matches)
        data["final_unmounted"] = unmount(current)
        return data
    desktop.crosscut(actor, probe, restart_probe=restart_probe)
    return _record(desktop, actor, "serial-isolated-removable-native-format-data-mount-unmount", evidence)


# Distance below the column headers at which a pointer press lands in the
# first process row; any rendered row (icon and text cell) is taller.
_FIRST_ROW_OFFSET = 6


def _first_process_row(tree):
    """The process table and the point fractions of its first row, under "Name".

    gnome-system-monitor 51.1 lists processes in a GtkTreeView (proctable.cpp
    proctable_new: gsm_tree_view_new), and GTK 4's GtkTreeView exposes no row
    or cell accessibles (gtk/deprecated/gtktreeview.c), so a process row
    cannot be named. Its column headers are real GtkButton children of the
    view (gtktreeviewcolumn.c _gtk_tree_view_column_set_tree_view), each
    allocated at the view's top with the header height
    (_gtk_tree_view_column_allocate), and row 0 starts right below that
    height (gtktreeview.c gtk_tree_view_convert_widget_to_bin_window_coords).
    """
    by_path = {tuple(node["path"]): node for node in tree["nodes"]}
    headers = {}
    for node in _visible(tree):
        if node.get("name") != "Name":
            continue
        for depth in range(len(node["path"]), 0, -1):
            owner = by_path.get(tuple(node["path"][:depth]))
            if owner is not None and owner.get("role") in ("push button", "button"):
                headers[tuple(owner["path"])] = owner
                break
    _require(len(headers) == 1, "System Monitor process table Name column header missing or ambiguous")
    header = next(iter(headers.values()))
    view = by_path.get(tuple(header["path"][:-1]))
    _require(view is not None and view.get("showing") and view.get("bounds") and header.get("bounds"),
             "System Monitor process table has no observable extents")
    hx, hy, hw, hh = header["bounds"]
    vx, vy, vw, vh = view["bounds"]
    left, right = max(hx, vx), min(hx + hw, vx + vw)
    y = hy + hh + _FIRST_ROW_OFFSET
    _require(left < right and vy <= hy and y < vy + vh, "System Monitor process table shows no row area under its headers")
    return view, ((left + right) / 2 - vx) / vw, (y - vy) / vh


def _monitor(desktop):
    fixture = desktop.guest("system", "process-prepare")
    selected, negative = fixture["selected"], fixture["unselected"]
    _require(selected is not None and selected["nice"] == negative["nice"] == 0, "controlled process baseline invalid")
    actor = desktop.start("org.gnome.SystemMonitor", "System Monitor")
    def table_shown(tree):
        try:
            return _first_process_row(tree) is not None
        except RuntimeError:
            return False
    def processes_page(current):
        # Alt+2 is the app's own accel for win.show-page('processes')
        # (application.cpp); the page is up once its table header shows.
        desktop.keys("alt", "2")
        return desktop.await_state("monitor-processes-page", lambda: desktop.tree(current), table_shown)
    processes_page(actor)
    evidence = {"processes": fixture, "ime": _ime_search(desktop, actor, selected["comm"], reopen_search=True)}
    evidence["search_clipboard"] = _copy_entry(desktop, actor, selected["comm"])
    def select_process(current):
        # Rows have no accessibles (_first_process_row), so the search leaves
        # the selected comm's row first and a real click selects it. The old
        # "negative row hidden" read has no row to read; the End
        # confirmation heading (end_dialog) and the guest effect reads
        # prove that the GUI acted on the selected process alone.
        processes_page(current)
        _search(desktop, current, selected["comm"], reopen_search=True)
        view, fx, fy = _first_process_row(desktop.tree(current))
        desktop.click_at(current, view["path"], fx, fy)
        # A selection reveals the End Process action bar (interface.cpp
        # update_sensitivity: proc_actionbar_revealer).
        return desktop.await_state("monitor-selected-real-process", lambda: desktop.tree(current),
            lambda tree: any(n.get("name") == "End Process…" and n.get("role") in ("push button", "button")
                             and n.get("sensitive") for n in _visible(tree)))
    def context_menu(current, item):
        # Shift+F10 opens nothing: the process popover pops up only on a
        # secondary press over a row (proctable.cpp cb_tree_button_pressed).
        view, fx, fy = _first_process_row(desktop.tree(current))
        desktop.click_at(current, view["path"], fx, fy, button="right")
        desktop.await_state("monitor-process-context-menu", lambda: desktop.tree(current),
            lambda tree: any(n.get("name") == item and n.get("role") == "menu item" for n in _visible(tree)))
        _click(desktop, current, item, roles=("menu item",))
    def end_dialog(current):
        context_menu(current, "End…")
        # A single selection names its process in the heading, more than one
        # is counted (procdialogs.cpp procdialog_create_kill_dialog).
        heading = "End " + selected["comm"] + "?"
        dialog = _await_text(desktop, current, "monitor-end-selected-process-confirmation", heading)
        _require(negative["comm"] not in _content_strings(dialog), "End confirmation includes unselected negative process")
        return heading, dialog
    evidence["selection"] = select_process(actor)
    context_menu(actor, "Change Priority")
    # The submenu slides in (gtkpopovermenu.c: SLIDE_LEFT_RIGHT stack); the
    # main page's "End…" is unmapped, so absent, once the slide is done.
    desktop.await_state("monitor-priority-submenu", lambda: desktop.tree(actor),
        lambda tree: any(n.get("name") == "Very Low" for n in _visible(tree))
        and not any(n.get("name") == "End…" for n in _visible(tree)))
    _click(desktop, actor, "Very Low", roles=("menu item", "radio menu item"))
    low = desktop.await_state("monitor-native-priority-change", lambda: desktop.guest("system", "process-read"),
        lambda state: state["selected"] is not None and state["selected"]["nice"] == 19)
    _require(low["unselected"]["nice"] == 0 and low["unselected"]["start_ticks"] == negative["start_ticks"], "selected GUI priority operation affected unselected control")
    evidence["priority"] = low
    select_process(actor)
    heading, evidence["cancel_confirmation"] = end_dialog(actor)
    _click(desktop, actor, "Cancel", roles=("push button", "button"))
    _await_text(desktop, actor, "monitor-end-cancelled", heading, present=False)
    cancelled = desktop.guest("system", "process-read")
    _require(cancelled["selected"] is not None and cancelled["selected"]["start_ticks"] == selected["start_ticks"], "cancelled End Process terminated selected process")
    evidence["cancel_end"] = cancelled
    def probe(current, phase):
        desktop.select(current)
        tree = select_process(current)
        state = desktop.guest("system", "process-read")
        _require(state["selected"] is not None and state["selected"]["nice"] == 19 and state["selected"]["start_ticks"] == selected["start_ticks"], "controlled selected process lost native priority state")
        _require(state["unselected"]["start_ticks"] == negative["start_ticks"] and state["unselected"]["nice"] == 0, "negative process changed")
        return {"gui": tree, "processes": state, "frame": desktop.observe("monitor-" + phase, current)}
    def restart_probe(current, phase):
        data = probe(current, phase)
        _, data["end_confirmation"] = end_dialog(current)
        _click(desktop, current, "End", roles=("push button", "button"))
        final = desktop.await_state("monitor-native-end-process", lambda: desktop.guest("system", "process-read"), lambda state: state["selected"] is None)
        _require(final["unselected"]["start_ticks"] == negative["start_ticks"], "native process termination affected unselected control")
        data["end_process"] = final
        return data
    desktop.crosscut(actor, probe, restart_probe=restart_probe)
    return _record(desktop, actor, "selected-real-process-priority-cancel-end", evidence)


def _logs(desktop):
    fixture = desktop.guest("system", "journal-prepare")
    actor = desktop.start("org.gnome.Logs", "Logs")
    _click(desktop, actor, "All")
    evidence = {"producer": fixture, "ime": _ime_search(desktop, actor, fixture["token"])}
    evidence["search_clipboard"] = _copy_entry(desktop, actor, fixture["token"])
    positive = _await_text(desktop, actor, "logs-positive-producer-payload", fixture["token"] + " producer-payload")
    payload_nodes = [n for n in _visible(positive) if fixture["token"] + " producer-payload" in n.get("name", "")]
    lists = [n for n in _visible(positive) if n.get("role") == "list" and any(
        node["path"][:len(n["path"])] == n["path"] and len(node["path"]) > len(n["path"]) for node in payload_nodes)]
    _require(len(lists) == 1, "cannot identify native producer event list independently of search entry")
    list_path = lists[0]["path"]
    _search(desktop, actor, fixture["absent"])
    def empty_events(tree):
        nodes = _visible(tree)
        _require(any(n["path"] == list_path and n.get("role") == "list" for n in nodes), "native journal event list disappeared")
        return not any(n["path"][:len(list_path)] == list_path and n.get("role") == "list item" for n in nodes)
    evidence["missing_tag"] = desktop.await_state("logs-missing-tag-empty-native-event-list", lambda: desktop.tree(actor), empty_events)
    negative_state = desktop.guest("system", "journal-read")
    _require(negative_state["entries"] == fixture["entries"], "GUI missing-tag search changed actual producer journal")
    _search(desktop, actor, "UNSELECTED_" + fixture["token"])
    evidence["negative_tag_consumer"] = _await_text(desktop, actor, "logs-negative-producer-control", "UNSELECTED_" + fixture["token"])
    _require(fixture["token"] + " producer-payload" not in _content_strings(evidence["negative_tag_consumer"]), "negative producer search included selected positive payload")
    def probe(current, phase):
        desktop.select(current)
        _click(desktop, current, "All")
        # One word: Logs 50 reads "a b" as journal field a holding b
        # (gl-journal-model.c tokenize_search_string). "producer-payload" is
        # in the selected message only; the token is in both producers'.
        _search(desktop, current, "producer-payload")
        tree = _await_text(desktop, current, "logs-consumer-" + phase, fixture["token"] + " producer-payload")
        # Inspect the actual producer entry; negative producer must not satisfy it.
        rows = [n for n in _visible(tree) if n.get("name") == fixture["token"] + " producer-payload" and n.get("role") == "label"]
        _require(len(rows) == 1, "producer journal search result is missing or ambiguous")
        desktop.click_path(current, rows[0]["path"])
        messages = [entry for entry in fixture["entries"] if entry.get("MESSAGE") == fixture["token"] + " producer-payload"]
        _require(len(messages) == 1 and messages[0].get("_COMM"), "original journal producer identity is ambiguous")
        detail = _await_text(desktop, current, "logs-inspection-" + phase, messages[0]["_COMM"])
        _require(fixture["token"] + " producer-payload" in _content_strings(detail)
                 and all(label in _content_strings(detail) for label in ("Sender", "Message", "Priority")),
                 "Logs did not inspect the actual selected producer message and native detail fields")
        _require("UNSELECTED_" + fixture["token"] not in _content_strings(detail),
                 "negative producer leaked into selected entry inspection")
        state = desktop.guest("system", "journal-read")
        frame = desktop.observe("logs-" + phase, current)
        desktop.keys("esc")
        return {"journal": state, "detail": detail, "frame": frame}
    desktop.crosscut(actor, probe, restart_probe=probe)
    return _record(desktop, actor, "journal-producer-native-search-entry-inspection", evidence)


def _display_size_matches(text, expected):
    for amount, unit in re.findall(r"([0-9]+(?:[.,][0-9]+)?)\s*(bytes|B|kB|KB|MB|GB|KiB|MiB|GiB)\b", text):
        scales = {"bytes": 1, "B": 1, "kB": 1000, "KB": 1000, "MB": 1000 ** 2, "GB": 1000 ** 3,
                  "KiB": 1024, "MiB": 1024 ** 2, "GiB": 1024 ** 3}
        decimals = len(amount.split(".")[-1]) if "." in amount else (len(amount.split(",")[-1]) if "," in amount else 0)
        quantum = scales[unit] * 10 ** -decimals
        if abs(float(amount.replace(",", ".")) * scales[unit] - expected) <= quantum / 2:
            return True
    return False


def _baobab(desktop):
    fixture = desktop.guest("system", "tree-prepare")
    actor = desktop.start("org.gnome.baobab", "Disk Usage Analyzer")
    evidence = {"fixture": fixture}
    # Baobab's Ctrl+O is its real folder chooser, with a cancelled first grant.
    evidence["folder_consent"] = desktop.open_file(actor, fixture["scanned"]["path"], cancel_first=True)
    def inspected(current, phase):
        tree = desktop.await_state("baobab-scan-" + phase, lambda: desktop.tree(current),
            lambda data: "scanned" in _strings(data) and _display_size_matches(_strings(data), fixture["scanned"]["recursive_allocated_bytes"]), timeout=30)
        _require("unscanned" not in _strings(tree), "Baobab scanned outside selected owned tree")
        _require("nested" in _strings(tree), "Baobab omitted known recursive child")
        state = desktop.guest("system", "tree-read")
        _require(state["scanned"] == fixture["scanned"] and state["unscanned"] == fixture["unscanned"], "scan changed owned payload or unscanned negative bytes")
        return {"tree": tree, "filesystem": state, "frame": desktop.observe("baobab-" + phase, current)}
    evidence["scan"] = inspected(actor, "initial")
    evidence["native_selected_nested_row"] = _select_table_row(desktop, actor, "nested")
    # Baobab opens the row menu on the `Menu` keysym (baobab-main-window.ui).
    # That is QMP `compose` (KEY_COMPOSE); QMP `menu` is KEY_MENU, which XKB
    # reads as XF86MenuKB. The popover maps after the key, so wait for it.
    desktop.keys("compose")
    _click_settled(desktop, actor, "baobab-row-context-menu", "Copy Path to Clipboard", roles=("menu item",))
    evidence["native_scan_path_clipboard"] = desktop.clipboard()
    _require(base64.b64decode(evidence["native_scan_path_clipboard"]["base64"]).decode()
             == fixture["scanned"]["path"] + "/nested", "Baobab selected recursive scan row did not export exact real clipboard path")
    # The editable location belongs to the separately owned portal consumer.
    # It is interoperability evidence, NEVER original Baobab frontend IME credit.
    desktop.keys("ctrl", "o")
    picker = desktop.file_picker(actor)
    _require(picker["pid"] != actor["pid"] and picker["id"] != actor["id"], "portal picker is not a separately owned native consumer")
    desktop.keys("ctrl", "l")
    entry = _focused_entry(desktop, picker)
    evidence["portal_ime"] = {"actor": picker, "caller": actor,
                            "composition": desktop.ime(picker, entry.get("name", ""), field_path=entry["path"])}
    _write_entry(desktop, picker, _focused_entry(desktop, picker), fixture["scanned"]["path"], directory=True)
    evidence["path_clipboard"] = _copy_entry(desktop, picker, fixture["scanned"]["path"], directory=True)
    _click(desktop, picker, "Close", roles=("push button", "button"))
    evidence["ime_cancel_preserved_scan"] = inspected(actor, "after-ime-cancel")
    original_interface = desktop.tree(actor)
    _require(not any(n.get("editable") and n.get("showing") for n in original_interface["nodes"]),
             "Baobab exposes an original editable field; original-app IME must be exercised")
    evidence["ime_applicability"] = {
        "status": "not-applicable", "original_frontend": actor, "original_interface": original_interface,
        "reason": "Baobab's original scan window exposes the recursive size tree, chart and navigation/scan controls, not an editor/search/entry. Its editable location control is in the separately owned native file-picker PID; that composition is retained only as portal_ime, not original-frontend IME.",
    }
    evidence["directory_default_handler_control"] = desktop.open_default(fixture["unscanned"]["path"])
    desktop.select(actor)
    evidence["handler_preserved_scan"] = inspected(actor, "after-directory-handler")
    def probe(current, phase):
        desktop.select(current)
        desktop.keys("tab")
        focus = desktop.tree(current)
        _require(any(n.get("focused") for n in _visible(focus)), "Baobab native keyboard navigation has no focus")
        data = inspected(current, phase)
        data["keyboard_focus"] = focus
        return data
    def restart_probe(current, phase):
        # Scan chart is intentionally transient. Recent location must persist and
        # reopening it must independently reconstruct the same recursive totals.
        recent = _await_text(desktop, current, "baobab-persisted-recent-location", fixture["scanned"]["path"])
        _require("nested" not in _strings(recent), "Baobab restart unexpectedly reused stale scan chart")
        rows = [n for n in _visible(recent) if n.get("name") == fixture["scanned"]["path"] and n.get("role") == "label"]
        _require(len(rows) == 1, "Baobab persisted recent location is not uniquely actionable")
        desktop.click_path(current, rows[0]["path"])
        return {"persisted_recent": recent, "rescanned": probe(current, phase)}
    desktop.crosscut(actor, probe, restart_probe=restart_probe)
    return _record(desktop, actor, "owned-recursive-tree-native-scan-negative-and-rescan", evidence)


def run(desktop):
    results = []
    try:
        for journey in (_connections, _software, _disks, _monitor, _logs, _baobab):
            results.append(journey(desktop))
        return results
    finally:
        desktop.guest("system", "cleanup")
