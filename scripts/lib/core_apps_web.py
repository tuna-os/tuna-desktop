"""Actual native Maps, Weather, Web, Characters, Clocks, Tour and Help.

All product operations are ordinary original-user input through Desktop. Guest
reads independently inspect installed content, real service owners and resulting
payloads. External provider failure is fatal, never a canned-content fallback.
"""
from __future__ import annotations

import base64
import itertools
from pathlib import Path
import re
import subprocess
import sys
import time

from vm_native_desktop import LegBudgetExhausted


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def nodes(observation):
    value = observation.get("nodes")
    require(isinstance(value, list), "incomplete owner-bound accessibility observation")
    showing = [node for node in value if node.get("showing")]
    frames = [node for node in showing if node.get("role") in ("frame", "dialog", "window") and node.get("bounds")]
    visible = []
    for node in showing:
        rectangle = node.get("bounds")
        ancestors = [frame for frame in frames if node.get("path", [])[:len(frame["path"])] == frame["path"]]
        if rectangle and ancestors:
            frame = max(ancestors, key=lambda item: len(item["path"]))
            x, y, width, height = rectangle
            _, _, frame_width, frame_height = frame["bounds"]
            # Offscreen carousel pages and clipped search results may remain
            # mapped in AT-SPI; they are not actual rendered principal content.
            if width <= 0 or height <= 0 or not (0 <= x + width / 2 < frame_width and 0 <= y + height / 2 < frame_height):
                continue
        visible.append(node)
    return visible


def words(observation, include_entries=False):
    result = []
    for node in nodes(observation):
        if node.get("role") == "password text" or (not include_entries and node.get("role") in ("entry", "search box")):
            continue
        for key in ("name", "text"):
            value = node.get(key)
            if isinstance(value, str) and value and value not in result:
                result.append(value)
    return "\n".join(result)


def content(desktop, actor, label, *phrases, timeout=10):
    return desktop.await_state(label, lambda: desktop.observe(label, actor),
                               lambda row: all(" ".join(phrase.split()) in " ".join(words(row).split()) for phrase in phrases), timeout=timeout)


def unique(observation, predicate, description):
    matches = [node for node in nodes(observation) if predicate(node)]
    if len(matches) != 1:
        # A container and the leaf widget inside it can share one name and
        # role. The leaf is the actionable one: a GtkMenuButton is a button
        # holding a same-named toggle button, and only that toggle has an
        # accessible action (run 46173659269: the outer press was rejected).
        # Genuinely distinct duplicates still fail below.
        paths = [list(node.get("path", [])) for node in matches]
        keeps = [node for node, path in zip(matches, paths)
                 if not any(other != path and other[:len(path)] == path for other in paths)]
        if len(keeps) == 1:
            return keeps[0]
    require(len(matches) == 1, f"expected unique actual {description}, observed {len(matches)}")
    return matches[0]


def control(desktop, actor, names, roles=None):
    tree = desktop.tree(actor)
    if isinstance(names, str):
        names = (names,)
    if roles is None:
        roles = ("push button", "button", "toggle button", "page tab", "menu item", "check menu item",
                 "radio menu item", "link", "list item", "row", "check box", "switch")
    return unique(tree, lambda n: n.get("name") in names and n.get("sensitive") and
                  (roles is None or n.get("role") in roles), "/".join(names))


def press(desktop, actor, names, roles=None):
    node = control(desktop, actor, names, roles)
    return desktop.press(actor, node["name"], role=node["role"])


def alarm_dialog_button(desktop, actor, name):
    """Press the New Alarm dialog's Cancel/Add headerbar button.

    Clocks 51's recreated New Alarm dialog exposes its headerbar buttons
    with empty accessible names and no label children (runs 48944140730
    and 48953847090: the dialog, title New Alarm, spin buttons and Name
    entry holding typed text, shows nameless buttons at [174,55,85,34]
    and [618,55,64,34] across many trees), while upstream
    alarm-setup-dialog.ui defines _Cancel then _Add in that order. The
    named button is used when the dialog exposes it; otherwise the buttons
    are identified by size and left/right order inside the dialog subtree:
    the 85x34 button on the left is Cancel, the 64x34 button on the right
    is Add. The press goes by path, since a nameless button is not
    uniquely addressable by name.
    """
    require(name in ("Cancel", "Add"), "New Alarm dialog offers only Cancel and Add")
    tree = desktop.tree(actor)
    dialogs = [node for node in nodes(tree) if node.get("role") == "dialog" and node.get("name") == "New Alarm"]
    require(len(dialogs) == 1, f"expected one actual New Alarm dialog, observed {len(dialogs)}")
    dialog = dialogs[0]
    subtree = [node for node in nodes(tree) if node["path"][:len(dialog["path"])] == dialog["path"]]
    buttons = [node for node in subtree if node.get("role") in ("push button", "button") and node.get("sensitive")]
    named = [node for node in buttons if node.get("name") == name]
    if named:
        require(len(named) == 1, f"expected one actual New Alarm {name} button, observed {len(named)}")
        desktop.click_path(actor, named[0]["path"])
        return
    nameless = [node for node in buttons if not node.get("name")]
    by_size = {}
    for node in nameless:
        bounds = node.get("bounds")
        if bounds and (bounds[2], bounds[3]) in ((85, 34), (64, 34)):
            by_size.setdefault((bounds[2], bounds[3]), []).append(node)
    cancel = by_size.get((85, 34), [])
    add = by_size.get((64, 34), [])
    require(len(cancel) == 1 and len(add) == 1,
            "expected one 85x34 Cancel and one 64x34 Add in the New Alarm dialog, observed "
            + repr([node.get("bounds") for node in nameless]))
    require(cancel[0]["bounds"][0] < add[0]["bounds"][0], "New Alarm dialog Cancel is not left of Add")
    desktop.click_path(actor, (cancel if name == "Cancel" else add)[0]["path"])


def _alarm_row_summary(observation, name):
    """The alarm row on one line: why a label holding `name` was not counted
    as visible, the row's and its window's bounds, then its nodes, labels first.
    Nameless and non-showing nodes count: whether the title is one of them is
    the question.

    The switch and the Delete button share an inner box; the title and time
    labels sit in a sibling box (Clocks 51.0 alarm-row.ui), so the row is the
    list item around both.
    """
    tree = (observation or {}).get("nodes", [])
    switches, deletes = ([node["path"] for node in tree if node.get("name") == name]
                         for name in ("Enable Alarm", "Delete"))
    shared = [[a for a, b in itertools.takewhile(lambda pair: pair[0] == pair[1], zip(switch, delete))]
              for switch in switches for delete in deletes]
    if not shared:
        return "not found"
    controls = max(shared, key=len)
    above = [node for node in tree if node["path"] == controls[:len(node["path"])]]
    items = [node for node in above if node.get("role") in ("list item", "row")]
    row = max(items, key=lambda node: len(node["path"]))["path"] if items else controls[:-1] or controls
    members = sorted((node for node in tree if node["path"][:len(row)] == row),
                     key=lambda node: node.get("role") != "label")

    def bounds(node):
        return "[" + ",".join(map(str, node["bounds"])) + "]" if node and node.get("bounds") else "no-bounds"
    window = max((node for node in above if node.get("role") in ("frame", "dialog", "window")),
                 key=lambda node: len(node["path"]), default=None)
    visible = nodes(observation)
    summary = "" if items else "no list item found, using the parent of the controls' box; "
    for node in members:
        if node.get("role") == "label" and any(name in str(node.get(key) or "") for key in ("name", "text")) \
                and not any(node is other for other in visible):
            summary += "the label with the expected name is in the row but filtered out: {} {}; ".format(
                "outside the window" if node.get("showing") else "not showing", bounds(node))
    summary += "row {}, {} {}; ".format(bounds(next((node for node in above if node["path"] == row), None)),
                                        window.get("role") if window else "window", bounds(window))
    return summary + ", ".join('{} "{}" {} {} {}'.format(
        node.get("role"), (node.get("name") or "")[:40], "text" if node.get("text") else "no-text",
        "shown" if node.get("showing") else "hidden",
        bounds(node)) for node in members)


def _alarm_after_remap(desktop, actor, name):
    """Whether `name` is reported once the Alarms page is unmapped and mapped
    again. It only describes a failure that stands either way.

    Run 51628235206 drew the name and time (01946-clocks-real-alarm-config.png)
    while their labels were absent from the tree
    (01947-failed-clocks-real-alarm-config.json). This tells a stale
    accessibility subtree from labels GTK never reports.
    """
    try:
        press(desktop, actor, "World", ("page tab",))
        press(desktop, actor, "Alarms", ("page tab",))
        try:
            content(desktop, actor, "clocks-real-alarm-config-remapped", name)
        except TimeoutError as expired:
            # Only a wait that read the page and ran out judges the name; a
            # spent leg or a read that never came back cut it off.
            if isinstance(expired, LegBudgetExhausted) or getattr(expired, "last_observation", None) is None:
                raise
            return "name still not reported"
    except Exception as error:
        return "not tried (" + type(error).__name__ + ")"
    return "name reported"


def _alarm_after_restart(desktop, actor, name):
    """Whether a restarted Clocks, which builds the alarm row at startup,
    reports `name`, and the restarted actor.

    Run 51756905775 drew the name and time, also after remapping the page, with
    neither label in the tree, while timer and world-clock rows reported theirs.
    """
    try:
        actor = desktop.restart(actor, "Clocks")
        press(desktop, actor, "Alarms", ("page tab",))
        try:
            content(desktop, actor, "clocks-real-alarm-config-restarted", name)
        except TimeoutError as expired:
            if isinstance(expired, LegBudgetExhausted) or getattr(expired, "last_observation", None) is None:
                raise
            return "name still not reported", actor
    except Exception as error:
        return "not tried (" + type(error).__name__ + ")", actor
    return "name reported", actor


def _ocr_frame(path, bounds):
    """Host OCR of the app window in a captured VM frame."""
    from PIL import Image
    x, y, width, height = bounds
    crop = Path(path).with_suffix(".ocr.png")
    with Image.open(path) as image:
        image.crop((x, y, x + width, y + height)).resize((width * 3, height * 3)).save(crop)
    return subprocess.run(["tesseract", str(crop), "stdout", "-l", "eng", "--psm", "11"],
                          capture_output=True, text=True, check=True, timeout=30).stdout


def _alarm_drawn(desktop, actor, name):
    """Whether the window draws the alarm's title. OCR cannot be trusted with
    the run nonce, so this reads the name's fixed part; no other alarm exists."""
    try:
        frame = desktop.observe("clocks-real-alarm-config-drawn", actor)
        read = _ocr_frame(frame["frame_path"], frame["frame_bounds"])
    except Exception:
        return False
    fixed, plain = (re.sub(r"[^a-z]", "", value.lower()) for value in (name.rsplit("-", 1)[0], read))
    return fixed in plain


def _unnamed_alarm_row(observation, name):
    """Clocks shows one alarm row, and no node anywhere in its tree holds the
    name: not merely filtered out as hidden or off the window."""
    tree = (observation or {}).get("nodes", [])
    return (all(sum(node.get("name") == control for node in nodes(observation or {"nodes": []})) == 1
                for control in ("Enable Alarm", "Delete"))
            and not any(name in str(node.get(key) or "") for node in tree for key in ("name", "text")))


def alarm_config_content(desktop, actor, name, hour, minute):
    """Wait for the new alarm's visible name. Returns the actor and how the
    name was established.

    Run 51857517359: the saved alarm's row drew its name, but Clocks reported
    no accessible name for it until Clocks restarted. The harness clears the
    AT-SPI cache and reads Clocks' own tree, so the gap is inside the Clocks
    process (Clocks or its GTK), not in Tuna Desktop. Only that case passes
    another way, and only with all of: the exact alarm persisted, one row with
    no such name anywhere in the tree, the title drawn right after Add, and
    the restarted Clocks reporting the name. Anything else stays a failure that
    says what was found. The persisted alarm never stands in for the visible
    name.
    """
    label = "clocks-real-alarm-config"
    try:
        content(desktop, actor, label, name)
        return actor, {"accessible_name": "after-add"}
    except TimeoutError as expired:
        observation = getattr(expired, "last_observation", None)
        try:
            alarms = desktop.guest("web", "state", app=actor["id"])["values"]["alarms"]
            persisted = any((alarm.get("name"), alarm.get("hour"), alarm.get("minute")) == (name, hour, minute)
                            for alarm in alarms)
            row = _alarm_row_summary(observation, name)
            # Read the screen before the diagnostics below redraw the page.
            eligible = persisted and not isinstance(expired, LegBudgetExhausted) and _unnamed_alarm_row(observation, name)
            drawn = eligible and _alarm_drawn(desktop, actor, name)
            remapped = _alarm_after_remap(desktop, actor, name)
            restarted = ""
            if remapped == "name still not reported":
                restarted, actor = _alarm_after_restart(desktop, actor, name)
                if drawn and restarted == "name reported":
                    return actor, {"accessible_name": "only-after-restart", "drawn_after_add": True,
                                   "cause": "Clocks process (Clocks or GTK) omits the new row's labels from AT-SPI",
                                   "alarm_row_before_restart": row}
                restarted = f"; after restarting Clocks: {restarted}"
            detail = (f"; alarm persisted: {'yes' if persisted else 'no'}"
                      f"; name drawn: {'yes' if drawn else 'no' if eligible else 'not checked'}"
                      f"; after remapping the Alarms page: {remapped}{restarted}"
                      f"; alarm row: {row}")
        except Exception:
            detail = None
        if detail is None:
            raise
        failure = TimeoutError(str(expired) + detail)
        failure.last_observation = observation
        raise failure from expired


def labelled_row(desktop, actor, label):
    """The unique sensitive list row whose own content shows `label`.

    Characters 51's sidebar rows are nameless list items holding their
    category label (run 46133891606: "Recently Used" is a label child of
    an unnamed list item), so the row is found through the label it draws.
    The selected category's title repeats the same label in the content
    header, outside any row (run 46166901130, after restart), so only
    labels inside a row count.
    """
    shown = nodes(desktop.tree(actor))
    texts = [n for n in shown if n.get("name") == label and n.get("role") == "label"]
    rows = [n for n in shown if n.get("role") in ("list item", "row") and n.get("sensitive")
            and any(text["path"][:len(n["path"])] == n["path"] for text in texts)]
    require(len(rows) == 1, f"expected one actual row holding {label}, observed {len(rows)}")
    return rows[0]


EDITABLE_ROLES = ("text", "entry", "search box", "spin button")


def field(desktop, actor, name=None, roles=EDITABLE_ROLES):
    return unique(desktop.tree(actor), lambda n: n.get("role") in roles
                  and n.get("editable") and n.get("text") is not None and n.get("sensitive")
                  and (name is None or n.get("name") == name), "editable " + str(name))


def replace_field(desktop, actor, value, name=None, roles=EDITABLE_ROLES):
    node = field(desktop, actor, name, roles)
    # Click only a field that does not hold focus yet, and type only once it
    # does. A guest clipboard read maps wl-clipboard's own toplevel to take
    # keyboard focus (no data-control protocol, as in GNOME). In run
    # 44850865831 Epiphany's text input left and returned four times
    # (windows 2 and 3 unmapped), the trees still showed the entry focused,
    # and the next click on it ended its focus ("text field left", never
    # re-entered), so ctrl+a and backspace never reached it.
    if not node.get("focused"):
        desktop.click_path(actor, node["path"])
    desktop.await_state("actual-keyboard-field-focused", lambda: desktop.tree(actor),
                        lambda row: any(n.get("path") == node["path"] and n.get("focused")
                                        for n in nodes(row)))
    desktop.keys("ctrl", "a")
    if value:
        desktop.type_ascii(value)
    else:
        desktop.keys("backspace")
    return desktop.await_state("actual-keyboard-field", lambda: desktop.tree(actor),
                               lambda row: any(n.get("path") == node["path"] and n.get("focused") and n.get("text") == value
                                               for n in nodes(row)))


FOCUS_TRACE_RE = re.compile(r"tuna-compositor: focus trace:.*|tuna-ibus-bridge: text field.*")
CONSOLE_CONTROL_RE = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")


def _focus_trace(serial, offset, limit=40):
    """The last `limit` focus lines the guest logged after byte `offset`, or
    why there are none. Never raises: it only explains a focus failure."""
    try:
        with open(serial, "rb") as stream:
            stream.seek(offset)
            text = CONSOLE_CONTROL_RE.sub("", stream.read().decode("utf-8", "replace"))
    except OSError as error:
        return f"{serial.name} could not be read ({type(error).__name__}), so who dropped focus is unknown"
    lines = [found.group().rstrip() for found in map(FOCUS_TRACE_RE.search, text.splitlines()) if found]
    if not lines:
        return f"{serial.name} has no focus trace or text field line since the click"
    return f"last {len(lines[-limit:])} focus lines in {serial.name} since the click:\n" + "\n".join(lines[-limit:])


def click_focused_field(desktop, actor, name):
    """Click the entry that already holds focus once; it must stay focused.

    #1288: in run 44850865831 this click, after a guest clipboard read,
    ended Epiphany's text-input focus for good. Fresh trees are read for two
    seconds because the loss may show late, and nothing here clicks again or
    otherwise restores focus.
    """
    node = field(desktop, actor, name)
    require(node.get("focused"), f"{name} does not hold focus before the #1288 click: the click was not tested")
    # The lane writes serial.log beside Desktop's own output directory.
    serial = Path(desktop.out).parent / "serial.log"
    try:
        offset = serial.stat().st_size
    except OSError:
        offset = 0
    desktop.click_path(actor, node["path"])
    clicked = time.monotonic()
    reads = 0
    while reads < 3 or time.monotonic() - clicked <= 2:
        # Any readable tree is taken as it is: await_state only retries a
        # read that failed, never one that shows the entry unfocused.
        tree = desktop.await_state("web-clicked-focused-field", lambda: desktop.tree(actor), lambda row: True)
        reads += 1
        entry = next((n for n in nodes(tree) if n.get("path") == node["path"]), None)
        if entry is None or not entry.get("focused"):
            elapsed = time.monotonic() - clicked
            time.sleep(1)  # let the guest's journal reach the serial log
            message = (f"#1288: {name} lost focus after a click while focused "
                       f"({'unfocused' if entry else 'no longer in the tree'} at read {reads}, {elapsed:.1f} s); "
                       + _focus_trace(serial, offset))
            # The lane cuts a leg's cause to 500 characters, so the whole
            # trace goes to the job log here.
            print(message, file=sys.stderr, flush=True)
            raise RuntimeError(message)
        time.sleep(0.25)
    return {"path": node["path"], "focused_reads": reads}


def clipboard_text(desktop, expected):
    receipt = desktop.clipboard()
    value = base64.b64decode(receipt["base64"], validate=True)
    require(value == expected.encode("utf-8"), "actual native clipboard does not contain exact unchanged Unicode bytes")
    return receipt


def _navigate(desktop, actor, url):
    """Load exactly `url` from Epiphany's address bar.

    Epiphany 51 completes a typed address inline from history: it inserts
    the common prefix of the matching suggestions after the caret and
    selects the inserted part (ephy-location-entry.c calc_and_set_prefix).
    After the form submission the endpoint URL completed to its
    .../submitted?payload=你好 history entry and Enter loaded that page
    instead (run 46173659269, web-before-crosscut). Delete removes the
    selected completion and, being a deletion, stops further inline
    completion; Enter goes only once the focused entry holds `url` itself.
    """
    desktop.select(actor)
    desktop.keys("ctrl", "l")
    desktop.type_ascii(url)
    sent = []

    def typed(row):
        entries = [n for n in nodes(row) if n.get("focused") and n.get("editable")
                   and isinstance(n.get("text"), str) and n["text"].startswith(url)]
        if any(n["text"] == url for n in entries):
            return True
        if entries and (not sent or time.monotonic() - sent[-1] >= 1):
            desktop.keys("delete")
            sent.append(time.monotonic())
        return False
    desktop.await_state("web-address-typed", lambda: desktop.tree(actor), typed)
    desktop.keys("ret")


def _browser(desktop, fixture, endpoint):
    actor = desktop.start("org.gnome.Epiphany", "Web")
    evidence = {"endpoint": endpoint}
    url, marker = endpoint["url"], fixture["marker"]
    _navigate(desktop, actor, url)
    evidence["loaded"] = content(desktop, actor, "web-real-http-content", "Browser content " + marker, "Stored payload: unset", timeout=30)
    empty_before = [row for row in desktop.guest("web", "endpoint")["requests"]
                    if row["path"] == "/" + desktop.nonce + "/submitted"]
    press(desktop, actor, "Submit actual payload")
    evidence["required_field_negative"] = content(desktop, actor, "web-required-field-no-submit", "Browser content " + marker)
    after_invalid = desktop.guest("web", "endpoint")["requests"]
    evidence["invalid_form_independent_requests"] = {"before": empty_before, "after": after_invalid}
    require([row for row in after_invalid if row["path"] == "/" + desktop.nonce + "/submitted"] == empty_before,
            "invalid empty required form unexpectedly reached the ordinary HTTP consumer")
    replace_field(desktop, actor, "cobalt-" + desktop.nonce, "Qualification payload")
    desktop.keys("ctrl", "a")
    desktop.keys("ctrl", "c")
    evidence["keyboard_copy"] = clipboard_text(desktop, "cobalt-" + desktop.nonce)
    evidence["focused_field_click"] = click_focused_field(desktop, actor, "Qualification payload")
    replace_field(desktop, actor, "", "Qualification payload")
    desktop.keys("ctrl", "v")
    desktop.await_state("web-actual-paste", lambda: desktop.tree(actor),
                        lambda row: any(n.get("text") == "cobalt-" + desktop.nonce for n in nodes(row)))
    payload_field = field(desktop, actor, "Qualification payload")
    evidence["ime"] = desktop.ime(actor, payload_field["name"], field_path=payload_field["path"])
    evidence["ime_clipboard_before_paste"] = clipboard_text(desktop, "你好")
    replace_field(desktop, actor, "", "Qualification payload")
    desktop.keys("ctrl", "v")
    desktop.await_state("web-real-ime-output-form-consumer", lambda: desktop.tree(actor),
                        lambda row: any(n.get("text") == "你好" and n.get("focused") for n in nodes(row)))
    ime_value = field(desktop, actor, "Qualification payload")["text"]
    require(ime_value == "你好", "Web native form did not consume exact real IME clipboard output")
    desktop.keys("ctrl", "a")
    desktop.keys("ctrl", "c")
    evidence["ime_clipboard"] = clipboard_text(desktop, ime_value)
    press(desktop, actor, "Submit actual payload")
    evidence["form"] = content(desktop, actor, "web-actual-form-consumer", "Submitted " + marker, "Received exact payload: " + ime_value)
    requests = desktop.guest("web", "endpoint")["requests"]
    submitted = [r for r in requests if r["path"] == "/" + desktop.nonce + "/submitted"]
    require(len(submitted) == 1 and submitted[0]["query"] == {"payload": [ime_value]}, "server readback differs from actually committed form bytes")
    require("AppleWebKit" in submitted[0]["user_agent"], "form request did not come from the real WebKit consumer")
    press(desktop, actor, "Return to content", ("link",))
    content(desktop, actor, "web-localstorage-real-readback", "Stored payload: " + ime_value)
    press(desktop, actor, "Second real page", ("link",))
    evidence["navigation"] = content(desktop, actor, "web-real-link-navigation", "Second page " + marker, "silver meadow 6427")
    desktop.keys("alt", "left")
    content(desktop, actor, "web-real-history-back", "Browser content " + marker, "Stored payload: " + ime_value)
    _navigate(desktop, actor, url + "missing")
    evidence["network_negative"] = content(desktop, actor, "web-real-http-404", "404", "No qualification content at this path", timeout=30)
    desktop.keys("alt", "left")
    content(desktop, actor, "web-http-negative-recovery", "Browser content " + marker)
    evidence["open_file"] = desktop.open_file(actor, fixture["local_file"], cancel_first=True)
    content(desktop, actor, "web-native-file-content", "Local file " + marker, "cobalt orchard 7391")
    evidence["default_handler"] = desktop.open_default(fixture["default_file"])
    desktop.select(actor)
    content(desktop, actor, "web-actual-default-handler", "Default file " + marker, "amber harbor 5283")
    _navigate(desktop, actor, url)
    content(desktop, actor, "web-before-crosscut", "Stored payload: " + ime_value)

    def probe(current, stage):
        row = content(desktop, current, "web-" + stage, "Browser content " + marker, "Stored payload: " + ime_value,
                      "Cookie readback: tuna_native=" + desktop.nonce, timeout=30)
        state = desktop.guest("web", "state", app="org.gnome.Epiphany")
        require(any("/submitted?" in h["url"] and h["visits"] > 0 for h in state["history"]), "actual browser history did not persist form navigation")
        return {"rendered_content": row, "independent_history": state}

    def restarted(current, stage):
        _navigate(desktop, current, url)
        return probe(current, stage)

    evidence["crosscut"] = desktop.crosscut(actor, probe, restart_probe=restarted, ime_field="Qualification payload")
    return desktop.result(actor, "real-http-form-navigation-file-default-handler-cookie-localstorage", evidence,
                          installed_signed_release_qualified=False)


def _select_snowman(desktop, actor, label):
    tree = desktop.tree(actor)
    # CharactersView is a custom Gtk.Widget, not fictitious accessible glyphs.
    leaves = [n for n in nodes(tree) if n.get("role") in ("drawing area", "unknown", "panel", "filler")
              and len(n.get("bounds", [])) == 4 and n["bounds"][2] >= 250 and n["bounds"][3] >= 150
              and not any(other.get("path", [])[:len(n["path"])] == n["path"] and len(other.get("path", [])) > len(n["path"])
                          for other in nodes(tree))]
    require(len(leaves) == 1, "cannot uniquely locate actual upstream Characters glyph canvas")
    canvas = leaves[0]
    width, height = canvas["bounds"][2:]
    columns = int(width // 100)
    first_x = (width - columns * 100) / 2 + 50
    desktop.click_at(actor, canvas["path"], first_x / width, min(50 / height, 0.5))
    return content(desktop, actor, label, "Snowman", "U+2603")


def _close_character(desktop, actor, label):
    """Escape the open character dialog until it is gone.

    Copy Character raises a 2 s "Character copied to clipboard" toast in
    the dialog's AdwToastOverlay, which binds Escape to dismiss that toast
    (adw-toast-overlay.c), so an Escape inside its lifetime only dismisses
    the toast. One Escape left Snowman open and the scale125 stage found
    its backdrop as a second canvas (run 46155322618). Escape again only
    while the dialog still shows, a second after the previous one, so the
    close animation never draws an extra key.
    """
    sent = []
    def closed(row):
        if not any(n.get("role") == "dialog" for n in nodes(row)):
            return True
        if not sent or time.monotonic() - sent[-1] >= 1:
            desktop.keys("esc")
            sent.append(time.monotonic())
        return False
    return desktop.await_state(label, lambda: desktop.tree(actor), closed)


def _characters(desktop):
    actor = desktop.start("org.gnome.Characters", "Characters")
    evidence = {}
    prior = desktop.clipboard()
    desktop.keys("ctrl", "f")
    replace_field(desktop, actor, "tuna-no-unicode-result-" + desktop.nonce)
    # Characters 51 renders its empty-search status page as "No Results" /
    # "Try a different search", with no trailing period (run 46102176916).
    evidence["negative"] = content(desktop, actor, "characters-negative-search", "No Results", "Try a different search")
    require(desktop.clipboard()["base64"] == prior["base64"], "negative Characters search changed actual clipboard")
    search = field(desktop, actor)
    evidence["ime"] = desktop.ime(actor, search["name"], field_path=search["path"])
    replace_field(desktop, actor, "snowman")
    desktop.await_state("characters-real-search-ready", lambda: desktop.tree(actor),
                        lambda row: "Loading…" not in words(row) and "No Results" not in words(row))
    evidence["selection"] = _select_snowman(desktop, actor, "characters-selected-codepoint")
    press(desktop, actor, "Copy Character")
    evidence["copy"] = clipboard_text(desktop, "☃")
    _close_character(desktop, actor, "characters-dialog-closed")
    recent = labelled_row(desktop, actor, "Recently Used")
    desktop.click_path(actor, recent["path"])
    state = desktop.guest("web", "state", app=actor["id"])
    require("☃" in state["values"]["recent-characters"], "actual Unicode selection did not persist Recent Characters")
    evidence["stored"] = state
    # Actual readback through recent selection, including after process restart.
    def probe(current, stage):
        row = desktop.observe("characters-" + stage, current)
        saved = desktop.guest("web", "state", app=current["id"])
        require(saved["values"]["recent-characters"][0] == "☃", "actual first recent codepoint differs")
        dialog = _select_snowman(desktop, current, "characters-recent-consumer-" + stage)
        press(desktop, current, "Copy Character")
        copied = clipboard_text(desktop, "☃")
        _close_character(desktop, current, "characters-recent-dialog-closed-" + stage)
        return {"recent_ui": row, "rendered_exact_codepoint": dialog, "recent_exact_unicode": saved, "clipboard": copied}
    def restarted(current, stage):
        recent = labelled_row(desktop, current, "Recently Used")
        desktop.click_path(current, recent["path"])
        return probe(current, stage)
    evidence["crosscut"] = desktop.crosscut(actor, probe, restart_probe=restarted)
    return desktop.result(actor, "unicode-search-select-exact-copy-negative-and-recent-persistence", evidence,
                          installed_signed_release_qualified=False)


def settings_panel(desktop, title, actor=None, result_names=None):
    """Open a real Settings result using its observed Search button, not Ctrl+F."""
    actor = actor or desktop.start("org.gnome.Settings", "Settings")
    require(actor["id"] == "org.gnome.Settings", "Settings search requires its original native actor")
    # The header's search is a toggle button; GNOME 51's sidebar also
    # holds a "Search" panel row, a plain button (run 46118838058).
    search = control(desktop, actor, ("Search", "Search Settings"), ("toggle button",))
    desktop.click_path(actor, search["path"])
    focused = desktop.await_state("settings-native-search-focused", lambda: desktop.tree(actor),
        lambda row: any(n.get("focused") and n.get("sensitive") and
                       n.get("role") in ("text", "entry", "search box") for n in nodes(row)))
    entry = unique(focused, lambda n: n.get("focused") and n.get("sensitive") and
                   n.get("role") in ("text", "entry", "search box"), "focused native Settings search entry")
    desktop.keys("ctrl", "a")
    desktop.type_ascii(title)
    desktop.await_state("settings-physical-search-query", lambda: desktop.tree(actor),
        lambda row: any(n.get("path") == entry["path"] and n.get("focused") and n.get("text") == title for n in nodes(row)))
    names = tuple(result_names) if result_names is not None else (title,)
    roles = ("list item", "row", "push button", "button")
    results = desktop.await_state("settings-native-search-results", lambda: desktop.tree(actor),
        lambda row: any(n.get("name") in names and n.get("role") in roles and n.get("sensitive") for n in nodes(row)))
    candidate = unique(results, lambda n: n.get("name") in names and n.get("role") in roles and n.get("sensitive"),
                       "actual Settings search result " + title)
    desktop.click_path(actor, candidate["path"])
    return actor


_LOCATION_MASTER = ("Automatic Device Location", "Location Services")


def _switches(observation, titles):
    """Sensitive switches named by, or drawn inside a node named by, `titles`.

    An AdwSwitchRow is itself a named switch holding its GtkSwitch slider,
    one control: only the innermost of nested matches counts.
    """
    named = [n for n in nodes(observation) if n.get("name") in titles]
    found = [node for node in nodes(observation)
             if node.get("role") in ("switch", "toggle button", "check box") and node.get("sensitive") and
             (node.get("name") in titles or any(node.get("path", [])[:len(row["path"])] == row["path"] for row in named))]
    paths = [list(node.get("path", [])) for node in found]
    return [node for node, path in zip(found, paths)
            if not any(other != path and other[:len(path)] == path for other in paths)]


def _location_settings(desktop):
    # GNOME 51 keeps Location as a page of Privacy & Security: searching
    # "Location" offers that panel, never a Location result (run
    # 46182010858), and the panel's Location row opens the page.
    actor = settings_panel(desktop, "Location", result_names=("Privacy & Security",))
    roles = ("button", "list item", "row")
    panel = desktop.await_state("privacy-location-row", lambda: desktop.tree(actor),
        lambda row: any(n.get("name") == "Location" and n.get("role") in roles and n.get("sensitive") for n in nodes(row)))
    row = unique(panel, lambda n: n.get("name") == "Location" and n.get("role") in roles and n.get("sensitive"),
                 "Privacy & Security Location row")
    desktop.click_path(actor, row["path"])
    desktop.await_state("actual-location-policy-page", lambda: desktop.tree(actor),
                        lambda row: len(_switches(row, _LOCATION_MASTER)) == 1)
    return actor


def _switch(desktop, settings, title, enabled):
    observation = desktop.tree(settings)
    titles = (title,) if isinstance(title, str) else title
    candidates = _switches(observation, titles)
    require(len(candidates) == 1, "actual Location policy switch is missing or ambiguous: " + str(titles))
    node = candidates[0]
    require(isinstance(node.get("checked"), bool), "Location switch lacks actual checked state")
    last_click = None
    if node["checked"] != enabled:
        desktop.click_path(settings, node["path"])
        last_click = time.monotonic()
    # Re-resolve the switch on every poll instead of pinning the clicked
    # path: the page re-renders after the click (run 46384884068 showed
    # one switch at click time and two at timeout), so a pinned path can
    # watch a stale duplicate forever.
    # A press can also be consumed before it reaches the switch: run
    # 47952004210's compositor trace shows the press arriving at the
    # switch with the window switcher's popup grab still held, so no
    # seat grab was taken and Settings never saw the press (every
    # delivered press in that run shows the grab clear and a seat grab
    # on release). If the switch still shows the old state well past a
    # delivered click's effect, click the re-resolved switch again
    # inside the same budget; settling still requires the switch itself
    # to show the wanted state, and _master cross-checks the guest
    # setting independently.
    def settled(row):
        nonlocal last_click
        found = _switches(row, titles)
        if len(found) == 1 and found[0].get("checked") == enabled:
            return True
        if (last_click is not None and len(found) == 1
                and isinstance(found[0].get("checked"), bool)
                and time.monotonic() - last_click >= 2):
            desktop.click_path(settings, found[0]["path"])
            last_click = time.monotonic()
        return False
    return desktop.await_state("location-policy-ui-change", lambda: desktop.tree(settings), settled)


def _master(desktop, settings, enabled, app):
    desktop.select(settings)
    try:
        result = _switch(desktop, settings, _LOCATION_MASTER, enabled)
    except TimeoutError:
        # Name the actual states: the guest setting tells whether the click
        # took effect, the UI summary tells what the tree showed instead.
        actual = desktop.guest("web", "state", app=app)
        switches = [(n.get("path"), n.get("checked")) for n in _switches(desktop.tree(settings), _LOCATION_MASTER)]
        raise RuntimeError("location switch did not settle: gsettings enabled=%r, switches=%r, wanted %r"
                           % (actual.get("location_master"), switches, enabled))
    actual = desktop.guest("web", "state", app=app)
    require(actual["location_master"] is enabled, "actual location master readback differs from Settings UI")
    return {"ui": result, "independent": actual}


def _native_authorization(desktop, actor):
    """GeoClue's own authorization of an unsandboxed app: no agent, no prompt.

    GeoClue asks the agent (the shell's AuthorizeApp prompt) only about a
    sandboxed client: one whose cgroup names no flatpak app is a system
    app and starts on the agent's MaxAccuracyLevel alone (geoclue
    gclue-service-client.c handle_post_agent_check_auth, system_app from
    gclue-client-info.c get_xdg_id). Native Maps and Weather are never
    prompted and never get a permission store row, as on GNOME (runs
    46196257385, 46210964336: Maps located, no prompt, no row).
    """
    state = desktop.state()
    require(not any(row["namespace"] == "tuna-location-consent" for row in state["layers"]),
            "a location prompt opened for a native app GeoClue authorizes itself")
    permission = desktop.guest("web", "state", app=actor["id"])
    require(actor["id"] not in permission["location_permissions"],
            "native app gained a location permission row it was never asked for")
    return {"desktop": state, "permission": permission}


def _same_actor(observed, actor):
    return observed is not None and observed.get("available", True) and all(
        observed.get(key) == actor[key] for key in ("pid", "uid", "start_ticks", "exe_sha256"))


# geoclue gclue-location-source.c: degrees of latitude per kilometre.
_GEOCLUE_LATITUDE_IN_KM = .00899928005759539236


def _fix_for(row, actor):
    fixes = [client for client in row["clients"] if _same_actor(client["actor"], actor) and
             (client["properties"].get("DesktopId") == actor["id"] or
              client.get("desktop_id_set", {}).get("requested") == actor["id"]) and
             client["properties"].get("Active") and "location" in client and "start_reply" in client]
    if len(fixes) != 1:
        return False
    fix = fixes[0]["location"]
    # A client below exact accuracy gets the static source's scrambled
    # copy (gclue_static_source_get_singleton: scramble-location for any
    # level but EXACT): GeoClue moves the latitude by up to 3 km, leaves the
    # longitude, and widens Accuracy by that range
    # (gclue_location_source_set_location). Run 46285973263: Weather, at
    # RequestedAccuracyLevel 4 (city), got latitude 40.70844 with Accuracy
    # 3001.83, where exact Maps got the fixture itself with 1.83. So the
    # fix keeps the fixture's longitude and lies within its own reported
    # accuracy of the fixture's latitude.
    latitude, longitude, accuracy = fix.get("Latitude"), fix.get("Longitude"), fix.get("Accuracy", 0)
    if latitude is None or longitude is None or accuracy <= 0:
        return False
    offset_m = abs(latitude - 40.6893129) / _GEOCLUE_LATITUDE_IN_KM * 1000
    return abs(longitude + 74.0445531) < 1e-6 and offset_m <= accuracy


def _active_fix(desktop, actor):
    row = desktop.await_state("real-geoclue-client-fix", lambda: desktop.guest("web", "location"),
                              lambda value: _fix_for(value, actor), timeout=30)
    require(row["service"]["available"] and "geoclue" in row["service"]["package"].lower(), "wrong real geolocation service owner")
    return row


def _not_active(desktop, actor, distinction):
    denied_names = ("org.freedesktop.DBus.Error.AccessDenied", "org.freedesktop.GeoClue2.Error.NotAuthorized")
    def observed_negative(value):
        if any(_same_actor(client["actor"], actor) and client["properties"].get("Active") for client in value["clients"]):
            return False
        errors = [event for event in value["consumer_errors"] if _same_actor(event.get("consumer"), actor)]
        if distinction == "unavailable-service":
            return not value["service"]["available"] and any(event["error_name"] not in denied_names for event in errors)
        return value["service"]["available"] and any(event["error_name"] in denied_names for event in errors)
    row = desktop.await_state("geoclue-" + distinction, lambda: desktop.guest("web", "location"), observed_negative)
    require(row["service"]["available"] is (distinction != "unavailable-service"), "GeoClue denied/unavailable distinctions were conflated")
    return row


def _policy_paths(desktop, actor, search_name, settings, principal):
    app = actor["id"]
    evidence = {"positive": _active_fix(desktop, actor), "authorization": _native_authorization(desktop, actor)}
    saved = desktop.guest("web", "state", app=app)
    # Settings' Location page lists a per-app switch only for apps in the
    # store's location table (gnome-control-center cc-location-page.c);
    # GeoClue never asks about a native app, so none exists for it and
    # only the master switch governs it.
    desktop.select(settings)
    listing = desktop.tree(settings)
    require(not _switches(listing, (search_name,)), "Settings offers a per-app location switch for native " + app)
    evidence["no_per_app_switch"] = listing
    try:
        evidence["master_off"] = _master(desktop, settings, False, app)
        actor = desktop.restart(actor, search_name)
        evidence["master_denial"] = _not_active(desktop, actor, "master-disabled")
        evidence["master_principal"] = principal(actor, "master-disabled")
        evidence["master_on"] = _master(desktop, settings, True, app)
        actor = desktop.restart(actor, search_name)
        evidence["master_recovery"] = _active_fix(desktop, actor)
        evidence["outage"] = desktop.guest("web", "location-stop")
        try:
            actor = desktop.restart(actor, search_name)
            evidence["unavailable"] = _not_active(desktop, actor, "unavailable-service")
            evidence["unavailable_principal"] = principal(actor, "unavailable-service")
        finally:
            evidence["service_restoration"] = desktop.guest("web", "location-restore")
        actor = desktop.restart(actor, search_name)
        evidence["restart_recovery"] = _active_fix(desktop, actor)
        evidence["recovered_principal"] = principal(actor, "recovered")
    finally:
        _master(desktop, settings, saved["location_master"], app)
    return actor, evidence


def _rows_holding(observation, title, *details):
    """Sensitive list rows drawing a label exactly `title` plus labels holding each of `details`.

    GNOME list rows are often nameless list items whose labels are children,
    and real-world searches return many same-titled places, so the row is
    told apart by what it draws rather than by its own name.
    """
    shown = nodes(observation)
    labels = [n for n in shown if n.get("role") == "label"]
    def inside(label, row):
        return label["path"][:len(row["path"])] == row["path"]
    def text(label):
        return label.get("text") or label.get("name") or ""
    rows = [n for n in shown if n.get("role") in ("list item", "row") and n.get("sensitive")
            and any(inside(label, n) and text(label) == title for label in labels)
            and all(any(inside(label, n) and detail in text(label) for label in labels) for detail in details)]
    return [row for row in rows if not any(other is not row and other["path"][:len(row["path"])] == row["path"] for other in rows)]


def _eiffel_tower_rows(observation):
    # The geocoder returns about a dozen places titled "Eiffel Tower"
    # (Paris, Virginia, Billund, Beijing...); only one is in Paris.
    return _rows_holding(observation, "Eiffel Tower", "Paris")


def _place_view(desktop, actor, label):
    """Wait for Maps' place view of the chosen result to finish loading.

    The view shows a spinner instead of its title and buttons until
    Overpass answers for the OSM object (placeView.js: loading until
    populatePlace → _onOverpass → _populate), so Share Location exists
    only then (run 46216224335: pressed while the spinner showed, and the
    search entry's own "Eiffel Tower" passed for the place content). Maps
    waits on the public Overpass server for as long as its query allows,
    180 s (overpass.js [timeout:180]; no client timeout), and a failed
    answer still populates the view (_onOverpass ignores success). Run
    46251591807 still showed the spinner at 30 s; the server took 33-51 s
    for this same query in the hour after. Once populated the place is stored
    (placeStore.addPlace), so a later view of it within a week loads
    without Overpass.
    """
    return desktop.await_state(label, lambda: desktop.observe(label, actor),
        lambda row: any(n.get("name") in ("Share Location", "Share location") and n.get("sensitive")
                        for n in nodes(row)) and "Eiffel Tower" in words(row), timeout=180)


def _share_summary(share):
    """Maps' share summary for the place its view shows.

    The summary is the place's title, details and coordinates
    (sendToDialog.js _getSummary: formatter.title, details,
    coordinatesDescription). The title is the place's name, which once
    Overpass has filled the OSM tags is chosen from them for the session
    language (place.js name → osmNames.getNameForLanguageAndCountry), so
    it is the native "Tour Eiffel" without an English locale, not the
    geocoder's "Eiffel Tower" (run 46258341658). It is bound by its
    coordinates and by the same title in the place view behind the dialog.
    """
    def text(node):
        return node.get("text") or node.get("name") or ""

    def located(node):
        lines = text(node).split("\n")
        found = re.fullmatch(r"(-?\d+\.\d+), (-?\d+\.\d+)", lines[-1])
        return (node.get("role") == "label" and len(lines) >= 2 and found is not None
                and abs(float(found[1]) - 48.85837) < .01 and abs(float(found[2]) - 2.29448) < .01)

    summary = unique(share, located, "rendered geographic share summary")
    title = text(summary).split("\n")[0]
    dialogs = [n for n in nodes(share) if n.get("role") == "dialog" and summary["path"][:len(n["path"])] == n["path"]]
    require(len(dialogs) == 1, "Maps share summary is not inside one share dialog")
    require(any(n.get("role") == "label" and text(n) == title and n["path"][:len(dialogs[0]["path"])] != dialogs[0]["path"]
                for n in nodes(share)), "Maps share summary names a place other than the shown place view")
    return summary


def _maps(desktop, settings, endpoint):
    actor = desktop.start("org.gnome.Maps", "Maps")
    evidence = {"named_location_source": "official-geoclue-static-NewYork-not-physical-GPS"}
    evidence["fix"] = _active_fix(desktop, actor)
    evidence["authorization"] = _native_authorization(desktop, actor)
    press(desktop, actor, "Current Location")
    desktop.keys("ctrl", "f")
    search = field(desktop, actor)
    evidence["ime"] = desktop.ime(actor, search["name"], field_path=search["path"])
    replace_field(desktop, actor, "Eiffel Tower")
    results = desktop.await_state("maps-real-geocoding-results", lambda: desktop.tree(actor),
                                  lambda row: bool(_eiffel_tower_rows(row)), timeout=30)
    result = unique(results, lambda n: n in _eiffel_tower_rows(results), "network geocoded Eiffel Tower result")
    desktop.click_path(actor, result["path"])
    evidence["search"] = _place_view(desktop, actor, "maps-real-geographic-content")
    old_clipboard = desktop.clipboard()
    press(desktop, actor, ("Share Location", "Share location"))
    share = desktop.observe("maps-real-share-content", actor)
    summary = _share_summary(share)
    # GTK 4.24 also exposes the markup anchor as a link child of this label;
    # the label's own text is the rendered URI.
    link = unique(share, lambda n: n.get("role") == "label" and
                  (n.get("text") or n.get("name") or "").startswith("https://openstreetmap.org/"), "actual OSM geographic URI")
    expected_copy = (summary.get("text") or summary["name"]) + "\n" + (link.get("text") or link["name"])
    press(desktop, actor, "Cancel")
    require(desktop.clipboard()["base64"] == old_clipboard["base64"], "cancelled Maps sharing changed clipboard")
    press(desktop, actor, ("Share Location", "Share location"))
    press(desktop, actor, "Copy")
    evidence["geographic_clipboard"] = clipboard_text(desktop, expected_copy)
    press(desktop, actor, "Current Location")
    evidence["handler_before"] = desktop.await_state("maps-current-location-before-uri-handler",
        lambda: desktop.guest("web", "state", app=actor["id"]),
        lambda row: abs(row["values"]["last-viewed-location"][0] - 40.6893129) < .01, timeout=30)
    browser = desktop.start("org.gnome.Epiphany", "Web")
    _navigate(desktop, browser, endpoint["url"])
    content(desktop, browser, "maps-uri-handler-source", "Browser content TUNA-WEB-" + desktop.nonce)
    press(desktop, browser, "Open geographic handler", ("link",))
    content(desktop, browser, "maps-external-handler-consent", "Open in External App?")
    press(desktop, browser, "Open Link")
    desktop.select(actor)
    evidence["handler_after"] = desktop.await_state("maps-native-geo-uri-consumer",
        lambda: desktop.guest("web", "state", app=actor["id"]),
        lambda row: abs(row["values"]["last-viewed-location"][0] - 48.85837) < .01 and abs(row["values"]["last-viewed-location"][1] - 2.29448) < .01, timeout=30)
    desktop.close(browser)
    desktop.select(actor)
    evidence["network_tiles"] = desktop.guest("web", "map-tiles")
    zoom_before = desktop.guest("web", "state", app=actor["id"])["values"]["zoom-level"]
    # The place view sits at the viewport's maximum zoom: Maps' vector
    # source caps it at 18 (libshumate shumate-vector-renderer.c: maxzoom =
    # MAX (maxzoom, 18) over Maps' maxzoom-14 tiles, applied by
    # shumate_viewport_set_reference_map_source), and there Maps disables
    # its zoom-in action (mainWindow.js _updateZoomButtonsSensitivity), so
    # Ctrl+= is a no-op. Ctrl+minus steps out one whole level
    # (mapView.js zoomOut from an integral zoom), Ctrl+= back in; Maps
    # stores each settled zoom (mapView.js _storeLocation).
    at_max = desktop.tree(actor)
    zoom_in = unique(at_max, lambda n: n.get("name") == "Zoom In" and n.get("role") in ("button", "push button"),
                     "Maps zoom-in control")
    require(not zoom_in["sensitive"], "Maps place view is not at its maximum zoom")
    desktop.keys("ctrl", "minus")
    zoomed_out = desktop.await_state("maps-real-keyboard-zoom-out-persisted", lambda: desktop.guest("web", "state", app=actor["id"]),
                                     lambda row: row["values"]["zoom-level"] == zoom_before - 1)
    desktop.keys("ctrl", "equal")
    evidence["keyboard_zoom"] = {"at_max": zoom_in, "zoomed_out": zoomed_out,
                                 "frame": desktop.observe("maps-actual-keyboard-zoom", actor)}
    persisted = desktop.await_state("maps-real-keyboard-zoom-persisted", lambda: desktop.guest("web", "state", app=actor["id"]),
                                   lambda row: row["values"]["zoom-level"] == zoom_before)
    coords = persisted["values"]["last-viewed-location"]
    require(len(coords) == 2 and abs(coords[0] - 48.85837) < .1 and abs(coords[1] - 2.29448) < .1, "Maps actual UI search did not persist real geographic coordinates")
    evidence["persistence"] = persisted

    def principal(current, stage):
        if stage in ("master-disabled", "unavailable-service"):
            desktop.select(current)
            tree = desktop.tree(current)
            action = unique(tree, lambda n: n.get("name") == "Current Location" and
                            n.get("role") in ("button", "push button"), "real current-location negative control")
            if action["sensitive"]:
                desktop.press(current, action["name"], role=action["role"])
                expected = "Failed to connect to location service" if stage == "unavailable-service" else "Turn on location services"
                negative = content(desktop, current, "maps-" + stage, expected)
            else:
                negative = {"disabled_actual_action": action,
                            "scene": desktop.observe("maps-disabled-current-location-" + stage, current)}
        else:
            negative = None
        state = desktop.guest("web", "state", app=current["id"])
        observed = state["values"]["last-viewed-location"]
        require(len(observed) == 2 and all(abs(a - b) < 1e-5 for a, b in zip(observed, coords)), "location failure unexpectedly mutated searched Maps viewport")
        return {"ui": desktop.observe("maps-content-" + stage, current), "negative_ui": negative, "actual_coordinates": state}

    actor, evidence["location_paths"] = _policy_paths(desktop, actor, "Maps", settings, principal)

    def probe(current, stage):
        desktop.select(current)
        principal_state = principal(current, stage)
        press(desktop, current, "Main Menu")
        press(desktop, current, "Export as Image…")
        press(desktop, current, "Export")
        destination = desktop.fixture + "/web/map-" + stage + ".png"
        chosen = desktop.portal(current, interface="FileChooser", response="accept", path=destination, save=True)
        exported = desktop.await_state("maps-actual-exported-image-" + stage,
            lambda: desktop.guest("web", "map-image", stage=stage), lambda row: row.get("ready"), timeout=30)
        return {"principal": principal_state, "export_picker": chosen, "real_rendered_map": exported,
                "service": _active_fix(desktop, current)}

    evidence["crosscut"] = desktop.crosscut(actor, probe)
    return desktop.result(actor, "real-network-map-search-render-export-geoclue-policy-and-recovery", evidence,
                          installed_signed_release_qualified=False, physical_geolocation_qualified=False)


def _weather_places(desktop, actor):
    """Weather's places menu button: welcome-page label, else "<City>, <Country>".

    The city view relabels its places button with the shown location
    (city.ts update: getNameAndCountry joined by ", "). The button's
    accessible name is computed from its whole subtree, though, so it
    is exactly that label only while the popover is closed and its
    entry empty: with the popover open the name grows the subtree's
    other named content (run 48211350771: the unmatched query left in
    the entry added its clear icon, "Paris, France Clear Entry", and
    the positive search died here on observed 0 before any search was
    issued). Match the shown city as the name's first segment.
    """
    shown = ("Paris, France", "New York, United States")

    def places(node):
        if not node.get("sensitive") or node.get("role") not in ("push button", "button", "toggle button"):
            return False
        name = node.get("name") or ""
        return name == "Search for a city or country" or any(
            name == city or name.startswith(city + " ") for city in shown)

    return unique(desktop.tree(actor), places,
                  "/".join(("Search for a city or country",) + shown))


def _weather_search_entry(desktop, actor):
    """The places popover's search entry, opening the popover only if shut.

    The places control is a toggle, so a click opens a shut popover and
    closes an open one; which state the popover is in must be read, not
    assumed. Esc does not dismiss this popover: run 48244928597's
    closing negative-phase observation shows the entry still mapped,
    focused and holding the rejected query, and the flow's unconditional
    re-click then closed the popover (the next tree: the entry gone,
    the button back to its closed name), leaving the positive search's
    first read with no editable at all. An open popover's entry is used
    as it stands, the discipline the system leg's search follows.
    """
    def present(row):
        return [n for n in nodes(row) if n.get("role") in EDITABLE_ROLES and n.get("editable")
                and n.get("text") is not None and n.get("sensitive")]

    matches = present(desktop.tree(actor))
    if len(matches) > 1:
        return field(desktop, actor)
    if matches:
        return matches[0]
    city_button = _weather_places(desktop, actor)
    desktop.click_path(actor, city_button["path"])
    opened = desktop.await_state("weather-places-search-entry", lambda: desktop.tree(actor),
                                 lambda row: len(present(row)) == 1)
    return present(opened)[0]


def _weather_values(observation):
    text = words(observation)
    return [float(value.replace("−", "-")) for value in re.findall(r"([−-]?\d+(?:\.\d+)?)\s*°", text)]


FORECAST_ATTEMPTS = 3
FORECAST_RETRY_SECONDS = 20
# Where the two services are asked about each city the Weather journey shows.
FORECAST_PLACES = {"New York": {"station": "KNYC", "latitude": 40.7789, "longitude": -73.9692},
                   "Paris": {"station": "LFPB", "latitude": 48.8566, "longitude": 2.3522}}


def _stops_the_leg(desktop, error):
    """A spent leg or an unretired guest child is never diagnosed past."""
    return isinstance(error, LegBudgetExhausted) or getattr(desktop, "_uncertain", None) is not None


def _forecast_probe(desktop, place):
    """Both services asked directly; a probe that fails is itself the record."""
    try:
        return desktop.guest("web", "forecast-services", **place)
    except Exception as error:
        if _stops_the_leg(desktop, error):
            raise
        return {"probe_error": f"{type(error).__name__}: {error}"[:200]}


def _weather_cause(probes):
    """Name the cause from one probe per failure. Any probe that found both
    services answering makes it ours, whatever the other probes found."""
    errors = []
    for attempt, probe in enumerate(probes, 1):
        rows = {"probe": {"ok": False, "error": probe["probe_error"]}} if "probe_error" in probe else probe
        errors += [f"attempt {attempt}: {name}: {row['error']}" for name, row in rows.items() if not row["ok"]]
    known = [probe for probe in probes if "probe_error" not in probe]
    if any(all(row["ok"] for row in probe.values()) for probe in known):
        cause = "weather-product-failure: both services answered a direct request"
    elif not known:
        cause = "weather-cause-unknown: the services could not be asked"
    elif all(any(not row["ok"] and row["status"] is not None for row in probe.values()) for probe in known):
        cause = "external-weather-outage: a service did not answer with data"
    else:
        cause = ("weather-services-not-reachable-from-guest: no HTTP answer, so an outage and broken "
                 "guest networking look the same")
    return "; ".join([cause] + errors)


def _forecast_reading(desktop):
    """The independent forecast, retried a fixed number of times. Each failed
    attempt keeps libgweather's own messages and asks both services directly,
    so an outside outage reads differently from a product failure."""
    failed = []
    for attempt in range(FORECAST_ATTEMPTS):
        if attempt:
            time.sleep(FORECAST_RETRY_SECONDS)
        try:
            value = desktop.guest("web", "forecast", location="New York")
        except Exception as error:
            if _stops_the_leg(desktop, error):
                raise
            value = {"available": False, "reason": f"read failed: {type(error).__name__}: {error}"[:200],
                     "provider_messages": [], **FORECAST_PLACES["New York"]}
        if value.get("available", True):
            value["earlier_attempts"] = failed
            return value
        value["services"] = _forecast_probe(desktop, {key: value[key] for key in ("station", "latitude", "longitude")})
        failed.append(value)
    messages = dict.fromkeys(message for row in failed for message in row["provider_messages"])
    reasons = dict.fromkeys(row["reason"] for row in failed)
    require(False, f"{_weather_cause([row['services'] for row in failed])}; libgweather failed {len(failed)} times "
                   f"({'; '.join(reasons)[:400]}): " + (" | ".join(messages)[:400] or "no message"))


def _forecast_after_retry(desktop, actor):
    """The reading, and a Weather that did not fetch during a failed attempt."""
    value = _forecast_reading(desktop)
    if value["earlier_attempts"]:
        # Weather may have fetched during the same outage; a restart refetches.
        actor = desktop.restart(actor, "Weather")
    return actor, value


def _city_view_loading(observation):
    """gnome-weather 50.0 names the city only on the loaded page. Until every
    provider request has finished, the city view holds a spinner under its
    Hourly/Daily header, so a stalled service leaves no city name on screen."""
    return {"Hourly", "Daily"} <= set(words(observation).split("\n")) and not _weather_values(observation)


def _weather_wait(desktop, label, actor, place, ready):
    """Wait for Weather to show live data for `place`. An expiry with the
    place on screen but not its data, or with the city view still loading,
    also says whether the services answer."""
    try:
        return desktop.await_state(label, lambda: desktop.observe(label, actor), ready, timeout=30)
    except TimeoutError as expired:
        observation = getattr(expired, "last_observation", None)
        if _stops_the_leg(desktop, expired) or observation is None:
            raise
        loading = _city_view_loading(observation)
        # A loaded page or another screen without the place: what failed is
        # not the weather data.
        if not loading and place not in words(observation):
            raise
        cause = _weather_cause([_forecast_probe(desktop, FORECAST_PLACES[place])])
        state = "Weather's city view was still loading; " if loading else ""
        expired.args = (f"{expired}; {state}{cause}",)
        raise


def _weather(desktop, settings):
    actor = desktop.start("org.gnome.Weather", "Weather")
    evidence = {"named_location_source": "official-geoclue-static-NewYork-not-physical-GPS"}
    evidence["fix"] = _active_fix(desktop, actor)
    evidence["authorization"] = _native_authorization(desktop, actor)
    maps = desktop.start("org.gnome.Maps", "Maps")
    desktop.keys("ctrl", "f")
    replace_field(desktop, maps, "Eiffel Tower")
    places = desktop.await_state("weather-handoff-real-map-place", lambda: desktop.tree(maps),
                                 lambda row: bool(_eiffel_tower_rows(row)), timeout=30)
    # Maps lists the stored places matching the query before the
    # geocoder's (placeEntry.js updateResults), and the Maps journey
    # stored the Paris Eiffel Tower it viewed (placeStore.addPlace): the
    # geocoder lists it again below, with other Paris "Eiffel Tower"s
    # (run 46295257436: three rows). The first is the stored place.
    place = _eiffel_tower_rows(places)[0]
    desktop.click_path(maps, place["path"])
    _place_view(desktop, maps, "weather-handoff-place-view")
    press(desktop, maps, ("Share Location", "Share location"))
    # Maps' share dialog row is a nameless ListBoxRow drawing this label
    # (send-to-dialog.blp weatherRow).
    desktop.await_state("weather-real-geographic-handoff-control", lambda: desktop.tree(maps),
                        lambda row: bool(_rows_holding(row, "Add Paris to Weather")))
    target = labelled_row(desktop, maps, "Add Paris to Weather")
    desktop.click_path(maps, target["path"])
    # Weather shows the location in its running instance's window. The
    # shipped Arch gnome-weather 50.0-2 applies
    # 0003-Raise-existing-window-instead-of-opening-new-one-on-.patch
    # (GNOME MR 194): application.js onShowLocation takes
    # `this.mainWindow ?? this.createWindow()` and presents it. Maps hands
    # its launch token over (sendToDialog.js _activateRow -> utils.js
    # activateAction desktop-startup-id), so the original window activates
    # and stays Weather's only one (run 46302219572: window 52 focused).
    evidence["show_location_window"] = desktop.await_state("weather-show-location-activated", desktop.state,
        lambda value: value["focused"] == actor["window_id"]
        and [row["id"] for row in value["windows"] if row["app_id"] == actor["id"]] == [actor["window_id"]])
    evidence["geographic_handler"] = _weather_wait(desktop, "weather-actual-location-action-consumer", actor, "Paris",
        lambda row: "Paris" in words(row) and bool(_weather_values(row)))
    desktop.close(maps)
    desktop.select(actor)
    # Current-location startup may already select New York; the actual city
    # popover remains the application-supported search and IME surface.
    search = _weather_search_entry(desktop, actor)
    evidence["ime"] = desktop.ime(actor, search["name"], field_path=search["path"])
    replace_field(desktop, actor, "tuna-no-real-city-" + desktop.nonce)
    negative_state = desktop.guest("web", "state", app=actor["id"])
    desktop.keys("ret")
    evidence["unmatched_search_ui"] = desktop.observe("weather-unmatched-city-not-accepted", actor)
    require(desktop.guest("web", "state", app=actor["id"])["settings"]["locations"] == negative_state["settings"]["locations"],
            "actual Weather accepted an unknown city query into saved locations")
    desktop.keys("esc")
    require(desktop.guest("web", "state", app=actor["id"])["settings"]["locations"] == negative_state["settings"]["locations"], "unmatched Weather city search changed actual saved cities")
    evidence["negative_search"] = desktop.observe("weather-no-fabricated-city", actor)
    # The popover may still be open after Esc; reopening is state-checked
    # (_weather_search_entry), never a blind click on the toggle.
    _weather_search_entry(desktop, actor)
    replace_field(desktop, actor, "New York")
    desktop.keys("ctrl", "a")
    desktop.keys("ctrl", "c")
    evidence["city_search_clipboard"] = clipboard_text(desktop, "New York")
    # The popover's search rows are nameless list items drawing the city
    # and country labels (entry.ts LocationRow).
    result = desktop.await_state("weather-installed-real-city-index", lambda: desktop.tree(actor),
                                 lambda row: bool(_rows_holding(row, "New York", "United States")), timeout=30)
    city = unique(result, lambda n: n in _rows_holding(result, "New York", "United States"), "real indexed New York city")
    desktop.click_path(actor, city["path"])
    _weather_wait(desktop, "weather-real-provider-content", actor, "New York",
                  lambda row: "New York" in " ".join(words(row).split()))
    actor, evidence["provider"] = _forecast_after_retry(desktop, actor)
    provider = evidence["provider"]
    require("New York" in provider["location"], "actual saved weather location differs from chosen city")
    press(desktop, actor, "Main Menu")
    press(desktop, actor, "Celsius")
    desktop.keys("esc")
    press(desktop, actor, "Daily")
    evidence["forecast_ui"] = _weather_wait(desktop, "weather-dated-actual-forecast", actor, "New York",
        lambda row: bool(_weather_values(row)) and "Forecast not Available" not in words(row))
    forecast_temperatures = [x["celsius"] for x in provider["forecast"]]
    require(any(abs(actual - expected) <= 2 for actual in _weather_values(evidence["forecast_ui"]) for expected in forecast_temperatures), "actual rendered forecast differs from independent real provider values")
    rendered_forecast = " ".join(words(evidence["forecast_ui"]).split())
    require(any(" ".join(item["local_date"].split()) in rendered_forecast for item in provider["forecast"] if item["unix"] > provider["observed_unix"]),
            "actual Weather forecast does not render any independently dated future provider content")
    saved = desktop.guest("web", "state", app=actor["id"])

    def principal(current, stage):
        press(desktop, current, "Daily")
        row = _weather_wait(desktop, "weather-content-" + stage, current, "New York",
            lambda value: "New York" in words(value) and bool(_weather_values(value)) and "Forecast not Available" not in words(value))
        require(any(abs(actual - expected) <= 2 for actual in _weather_values(row) for expected in forecast_temperatures), "Weather lost actual network forecast content")
        require(any(" ".join(item["local_date"].split()) in " ".join(words(row).split()) for item in provider["forecast"] if item["unix"] > provider["observed_unix"]),
                "Weather principal lost independently dated future forecast content")
        actual = desktop.guest("web", "state", app=current["id"])
        require(actual["settings"]["locations"] == saved["settings"]["locations"], "Weather policy transition changed real saved-city payload")
        # Weather intentionally has no error toast for GeoClue errors: its
        # currentLocationController logs the error, leaves manual cities usable.
        # Independent real client/service state above distinguishes deny/outage.
        service = None if stage in ("master-disabled", "unavailable-service") else _active_fix(desktop, current)
        return {"rendered_manual_forecast": row, "saved_city_readback": actual, "actual_native_location_callback": service,
                "location_error_semantics": "manual-saved-city forecast remains usable; no invented GeoClue-error UI"}

    actor, evidence["location_paths"] = _policy_paths(desktop, actor, "Weather", settings, principal)
    evidence["crosscut"] = desktop.crosscut(actor, principal)
    return desktop.result(actor, "real-network-numerical-dated-forecast-city-search-geoclue-policy-recovery", evidence,
                          installed_signed_release_qualified=False, physical_geolocation_qualified=False)


def _elapsed(observation):
    parts = []
    for node in nodes(observation):
        if node.get("role") not in ("label", "static", "text"):
            continue
        text = node.get("text") or node.get("name") or ""
        parts.append(re.sub(r"[\s\u200e\u200f\u2066-\u2069]", "", text))
    combined = "".join(parts)
    matches = re.findall(r"(?<!\d)(\d{2})[∶:](\d{2})[∶:](\d{2})(?:\.(\d))?", combined)
    require(len(matches) == 1, "cannot uniquely read actual native elapsed/countdown content")
    hours, minutes, seconds, tenths = matches[0]
    return int(hours) * 3600 + int(minutes) * 60 + int(seconds) + (int(tenths) / 10 if tenths else 0)


def _world_clock(desktop, actor, stage):
    observed = desktop.await_state("clocks-world-" + stage,
        lambda: {"ui": content(desktop, actor, "clocks-world-" + stage, "Tokyo"),
                 "state": desktop.guest("web", "state", app=actor["id"])},
        lambda value: value["state"]["tokyo_time"][value["state"]["clock_format"]] in
            re.sub(r"[\s\u200e\u200f\u2066-\u2069]", "", words(value["ui"])).replace("∶", ":"))
    return {"actual_world_ui": observed["ui"], "independent_time_and_config": observed["state"]}


def _copy_help_page(desktop, actor, title, paragraph):
    row = desktop.tree(actor)
    target = unique(row, lambda n: n.get("role") == "paragraph" and
                    " ".join((n.get("text") or n.get("name", "")).split()) == paragraph,
                    "actual installed Help paragraph")
    desktop.click_path(actor, target["path"])
    desktop.keys("ctrl", "a")
    desktop.keys("ctrl", "c")
    copied = desktop.clipboard()
    text = base64.b64decode(copied["base64"], validate=True).decode("utf-8")
    require(title in text and paragraph in " ".join(text.split()), "actual Help selection clipboard lacks installed rendered page payload")
    return copied


def _alarm_time(desktop, actor, hour, minute, clock_format):
    require(clock_format in ("12h", "24h"), "unknown actual native clock format")
    replace_field(desktop, actor, str(hour if clock_format == "24h" else (hour % 12 or 12)), "Hours")
    minutes = field(desktop, actor, "Minutes")
    replace_field(desktop, actor, str(minute), "Minutes")
    # The dialog saves m_spinbutton.get_value_as_int() (alarm-setup-dialog.vala
    # apply_to_alarm): typed text reaches the adjustment only once the spin
    # button commits it on focus-out, shown back zero-padded (show_leading_zeros).
    desktop.keys("tab")
    desktop.await_state("actual-native-alarm-minute-committed", lambda: desktop.tree(actor),
                        lambda row: any(n.get("path") == minutes["path"] and n.get("text") == "%02d" % minute
                                        for n in nodes(row)))
    if clock_format == "12h":
        expected = "PM" if hour >= 12 else "AM"
        current = control(desktop, actor, ("AM", "PM"), ("push button", "button"))
        if current["name"] != expected:
            desktop.press(actor, current["name"], role=current["role"])
        desktop.await_state("actual-native-alarm-period", lambda: desktop.tree(actor),
                            lambda row: any(n.get("name") == expected and n.get("role") in ("push button", "button") for n in nodes(row)))


def _clocks(desktop):
    actor = desktop.start("org.gnome.clocks", "Clocks")
    evidence = {}
    initial_clock = desktop.guest("web", "state", app=actor["id"])
    alarm_hour = initial_clock["alarm_fixture_time"]["hour"]
    alarm_minute = initial_clock["alarm_fixture_time"]["minute"]
    evidence["future_alarm_payload_control"] = initial_clock
    press(desktop, actor, "Stopwatch")
    require(_elapsed(desktop.tree(actor)) == 0, "new native stopwatch unexpectedly nonzero")
    # The stopwatch runs from the Start press to the Pause press, each
    # landing inside its call's wall-clock span; a harness press takes
    # seconds (run 46302219572: about 3 s for Showtime's seek press), so
    # the spans, not one end of them, bound the real elapsed time.
    start_sent = time.monotonic()
    press(desktop, actor, "Start")
    started = time.monotonic()
    desktop.await_state("stopwatch-real-elapsed", lambda: desktop.tree(actor), lambda row: _elapsed(row) >= 2, timeout=10)
    pause_sent = time.monotonic()
    press(desktop, actor, "Pause")
    pause_done = time.monotonic()
    elapsed = _elapsed(desktop.tree(actor))
    require(pause_sent - started - 1 < elapsed < pause_done - start_sent + 1, "native stopwatch elapsed differs from real monotonic elapsed")
    time.sleep(1.2)
    evidence["paused_negative"] = desktop.observe("stopwatch-pause-unchanged", actor)
    require(_elapsed(evidence["paused_negative"]) == elapsed, "paused native stopwatch advanced")
    press(desktop, actor, "Resume")
    desktop.await_state("stopwatch-actual-resume", lambda: desktop.tree(actor), lambda row: _elapsed(row) >= elapsed + 1)
    press(desktop, actor, "Pause")
    press(desktop, actor, "Clear")
    require(_elapsed(desktop.tree(actor)) == 0, "actual Stopwatch Clear did not reset elapsed")
    press(desktop, actor, "Timer")
    replace_field(desktop, actor, "30", "Seconds")
    # The Title entry is named only by its placeholder, which GTK does not
    # expose as its accessible name; it is the setup's one plain entry.
    replace_field(desktop, actor, "core-timer-" + desktop.nonce, roles=("text", "entry"))
    press(desktop, actor, "Start")
    desktop.await_state("timer-real-countdown", lambda: desktop.tree(actor), lambda row: 20 <= _elapsed(row) <= 28)
    press(desktop, actor, "Pause")
    paused = _elapsed(desktop.tree(actor))
    time.sleep(1.2)
    evidence["timer_paused"] = desktop.observe("timer-pause-unchanged", actor)
    require(_elapsed(evidence["timer_paused"]) == paused, "paused actual timer decremented")
    press(desktop, actor, "World")
    desktop.keys("ctrl", "n")
    # The search entry is likewise placeholder-only ("Search cities"), and the
    # dialog's sole editable field holding focus (focus-widget location_entry).
    replace_field(desktop, actor, "Tokyo")
    # Result rows are nameless ListBoxRows drawing the city and country
    # labels (world-location-dialog-row.ui).
    search = desktop.await_state("clocks-real-world-city", lambda: desktop.tree(actor),
                                 lambda row: bool(_rows_holding(row, "Tokyo", "Japan")), timeout=30)
    tokyo = unique(search, lambda n: n in _rows_holding(search, "Tokyo", "Japan"), "indexed Tokyo world clock")
    desktop.click_path(actor, tokyo["path"])
    press(desktop, actor, "Add")
    content(desktop, actor, "clocks-world-ui", "Tokyo")
    press(desktop, actor, "Alarms")
    desktop.keys("ctrl", "n")
    # Clocks 51's alarm Name entry is placeholder-only like the timer
    # Title above: its accessible name is empty, so the New Alarm
    # dialog's sole plain text entry is the Name field (run 48944140730:
    # Hours/Minutes spin buttons plus one nameless text node).
    name = field(desktop, actor, roles=("text", "entry"))
    evidence["ime"] = desktop.ime(actor, name["name"], field_path=name["path"])
    alarm_name = "core-alarm-" + desktop.nonce
    replace_field(desktop, actor, alarm_name, roles=("text", "entry"))
    _alarm_time(desktop, actor, alarm_hour, alarm_minute, initial_clock["clock_format"])
    alarm_dialog_button(desktop, actor, "Cancel")
    negative = desktop.guest("web", "state", app=actor["id"])
    require(not any(a.get("name") == alarm_name for a in negative["values"]["alarms"]), "cancelled native alarm was persisted")
    evidence["alarm_cancel"] = negative
    desktop.keys("ctrl", "n")
    replace_field(desktop, actor, alarm_name, roles=("text", "entry"))
    _alarm_time(desktop, actor, alarm_hour, alarm_minute, initial_clock["clock_format"])
    alarm_dialog_button(desktop, actor, "Add")
    actor, evidence["alarm_name_report"] = alarm_config_content(desktop, actor, alarm_name, alarm_hour, alarm_minute)
    saved = desktop.guest("web", "state", app=actor["id"])
    alarm = [a for a in saved["values"]["alarms"] if a.get("name") == alarm_name]
    require(len(alarm) == 1 and alarm[0]["hour"] == alarm_hour and alarm[0]["minute"] == alarm_minute, "native alarm exact configuration readback differs")
    require(any(l["name"] == "Tokyo" and l["timezone"] == "Asia/Tokyo" for l in saved["world_locations"]), "actual world-clock city/timezone not persisted")
    require(any(t.get("name") == "core-timer-" + desktop.nonce and t.get("duration") == 30 for t in saved["values"]["timers"]), "native timer exact duration/title not persisted")

    def probe(current, stage):
        row = content(desktop, current, "clocks-alarm-" + stage, alarm_name)
        state = desktop.guest("web", "state", app=current["id"])
        require(state["values"]["alarms"] == saved["values"]["alarms"] and state["world_locations"] == saved["world_locations"], "Clocks actual saved world/alarm payload changed")
        press(desktop, current, "World")
        world = _world_clock(desktop, current, stage)
        press(desktop, current, "Alarms")
        return {"actual_alarm_ui": row, "config_readback": state, "world_clock": world}

    def restarted(current, stage):
        press(desktop, current, "Alarms")
        first = probe(current, stage)
        press(desktop, current, "World")
        first["world_ui"] = _world_clock(desktop, current, "after-restart")
        press(desktop, current, "Timer")
        first["timer_ui"] = desktop.observe("clocks-restarted-timer", current)
        require(_elapsed(first["timer_ui"]) == 30, "timer transient elapsed did not reset to persisted configured duration on restart")
        press(desktop, current, "Stopwatch")
        require(_elapsed(desktop.tree(current)) == 0, "stopwatch transient elapsed survived restart unexpectedly")
        press(desktop, current, "Alarms")
        return first

    evidence["stored"] = saved
    evidence["crosscut"] = desktop.crosscut(actor, probe, restart_probe=restarted)
    return desktop.result(actor, "monotonic-stopwatch-countdown-pause-reset-persisted-world-alarm", evidence,
                          installed_signed_release_qualified=False)


TOUR_PAGES = (
    ("Let's Begin", "Learn about the key features"),
    ("Get an Overview", "The overview shows all your apps and windows."),
    ("Powerful Search", "To search, just start typing in the overview."),
    ("Stay Organized With Workspaces", "Organize your windows"),
    ("Swipe Up and Down", "swipe up with three fingers"),
    ("Swipe Left and Right", "swipe three fingers horizontally"),
    ("That's It!", "see the Help app."),
)


def _tour(desktop):
    actor = desktop.start("org.gnome.Tour", "Tour")
    evidence = {"pages": []}
    content(desktop, actor, "tour-actual-intro", *TOUR_PAGES[0])
    press(desktop, actor, "Start")
    evidence["pages"].append(content(desktop, actor, "tour-first-content", *TOUR_PAGES[1]))
    desktop.keys("right")
    evidence["keyboard_next"] = content(desktop, actor, "tour-actual-keyboard-next", *TOUR_PAGES[2])
    desktop.keys("left")
    evidence["keyboard_back"] = content(desktop, actor, "tour-actual-keyboard-back", *TOUR_PAGES[1])
    press(desktop, actor, "Previous")
    evidence["reset"] = content(desktop, actor, "tour-reset-to-intro", *TOUR_PAGES[0])
    desktop.keys("left")
    evidence["negative_intro_boundary"] = content(desktop, actor, "tour-previous-at-first-unchanged", *TOUR_PAGES[0])
    press(desktop, actor, "Start")
    for number in range(2, len(TOUR_PAGES)):
        desktop.keys("right")
        evidence["pages"].append(content(desktop, actor, "tour-page-" + str(number), *TOUR_PAGES[number]))
    before = desktop.guest("web", "state", app=actor["id"])
    tree = desktop.tree(actor)
    interface_observations = [tree, evidence["keyboard_next"], evidence["keyboard_back"],
                              evidence["reset"], evidence["negative_intro_boundary"], *evidence["pages"]]
    require(not any(n.get("editable") for observed in interface_observations for n in nodes(observed)),
            "Tour exposes editable input; original-app IME is required")
    require(not any(n.get("role") in ("link", "menu item", "entry", "search box") for n in nodes(tree)),
            "Tour exposes an applicable handler/clipboard/input interface not exercised by the carousel sequence")
    require(not any("Tour" in schema or "tour" in schema for schema in before["installed_schemas"]), "installed Tour exposes preferences not exercised by this actual interface")
    evidence["input_applicability"] = {"status": "not-applicable", "verified_no_editable_field": True,
        "observed_tree": tree, "all_page_observations": interface_observations,
        "source_contracts": [
            "https://github.com/GNOME/gnome-tour/blob/c95566561a741f08158069676f9aa5707aa07cc6/data/resources/ui/window.ui",
            "https://github.com/GNOME/gnome-tour/blob/c95566561a741f08158069676f9aa5707aa07cc6/data/resources/ui/image-page.ui",
            "https://github.com/GNOME/gnome-tour/blob/c95566561a741f08158069676f9aa5707aa07cc6/src/widgets/paginator.rs"],
        "reason": "actual Tour interface has a carousel and Previous/Next/Start only, no editable field or copyable text; real Left/Right keyboard focus navigation exercised",
        "persistence": "carousel intentionally resets on new native process; installed Tour has no GSettings preferences schema; actual per-app files observed before/after"}
    # Leave a noninitial real page so restart reset cannot pass accidentally.
    desktop.keys("left")
    content(desktop, actor, "tour-noninitial-before-crosscut", *TOUR_PAGES[5])

    def probe(current, stage):
        row = content(desktop, current, "tour-" + stage, *TOUR_PAGES[5])
        return {"actual_content": row, "persistent_files": desktop.guest("web", "state", app=current["id"])}

    def restarted(current, stage):
        row = content(desktop, current, "tour-" + stage, *TOUR_PAGES[0])
        state = desktop.guest("web", "state", app=current["id"])
        require(state["persistent_files"] == before["persistent_files"], "Tour wrote unaccounted persisted state; observed reset semantics incomplete")
        press(desktop, current, "Start")
        return {"actual_reset_content": row, "post_restart_navigation": content(desktop, current, "tour-after-restart-consumer", *TOUR_PAGES[1]), "state": state}

    evidence["crosscut"] = desktop.crosscut(actor, probe, restart_probe=restarted)
    return desktop.result(actor, "installed-tour-content-all-pages-keyboard-back-reset-and-observed-restart-semantics", evidence,
                          installed_signed_release_qualified=False, ime_applicability=evidence["input_applicability"])


def _help_reveal(desktop, actor, label, title):
    """Scroll Help's result list down until the result named `title` is on screen.

    A search for "keyboard" lists more results than the window holds, and
    WebKit reports the links below it as not showing (run 51888758936).
    """
    def revealed(row):
        links = [n for n in nodes(row) if n.get("role") == "link"]
        if any((n.get("name") or "").startswith(title) for n in links):
            return True
        if links:
            desktop.wheel(actor, row, links[len(links) // 2], "wheel-down")
        return False
    return desktop.await_state(label, lambda: desktop.observe(label, actor), revealed, timeout=30)


def _help_add_bookmark(desktop, actor):
    """Open Help's Bookmarks popover and click the Add Bookmark button in it.

    While the popover is open GTK names the menu button and its toggle after
    the popover's content, so three controls answer to "Add Bookmark" (run
    51909605761). The wanted one lies below the menu button's own toggle.
    """
    toggle = control(desktop, actor, "Bookmarks")
    desktop.press(actor, toggle["name"], role=toggle["role"])
    menu = toggle["path"][:-1]

    def in_popover(row):
        return [n for n in nodes(row) if n.get("name") == "Add Bookmark" and n.get("sensitive")
                and n.get("role") in ("push button", "button")
                and len(n["path"]) > len(toggle["path"]) and n["path"][:len(menu)] == menu]

    tree = desktop.await_state("help-bookmarks-popover", lambda: desktop.tree(actor),
                               lambda row: bool(in_popover(row)))
    matches = in_popover(tree)
    require(len(matches) == 1, f"expected unique actual Add Bookmark in the popover, observed {len(matches)}")
    desktop.click_path(actor, matches[0]["path"])


def _help(desktop, endpoint):
    installed = desktop.guest("web", "help-content")
    actor = desktop.start("org.gnome.Yelp", "Help")
    evidence = {"installed_content": installed}
    content(desktop, actor, "help-installed-user-docs-index", installed["pages"][0]["title"], timeout=30)
    desktop.keys("ctrl", "s")
    search = field(desktop, actor)
    evidence["ime"] = desktop.ime(actor, search["name"], field_path=search["path"])
    replace_field(desktop, actor, "tuna-no-installed-help-" + desktop.nonce)
    desktop.keys("ret")
    evidence["negative_search"] = content(desktop, actor, "help-no-real-search-result", "No matching help pages found", timeout=30)
    desktop.keys("ctrl", "s")
    replace_field(desktop, actor, "keyboard")
    # Return activates the first completion (yelp-search-entry.c
    # entry_activate_cb), and "keyboard" matches page titles, so Return would
    # open one page directly; the last completion runs the full-text search.
    query = "Search for “keyboard”"
    completions = desktop.await_state("help-search-completion", lambda: desktop.tree(actor),
                                      lambda row: bool(_rows_holding(row, query)))
    desktop.click_path(actor, unique(completions, lambda n: n in _rows_holding(completions, query), "Help full-text search completion")["path"])
    expected = installed["pages"][2]
    results = _help_reveal(desktop, actor, "help-real-installed-search", expected["title"])
    # A result link is named by its content: the title span, then the
    # description span (links2html.xsl).
    link = unique(results, lambda n: n.get("role") == "link" and (n.get("name") or "").startswith(expected["title"]),
                  "installed Help search result " + expected["title"])
    desktop.press(actor, link["name"], role="link")
    paragraph = next(p for p in expected["paragraphs"] if len(p) >= 35)
    evidence["rendered"] = content(desktop, actor, "help-rendered-installed-mallard", expected["title"], paragraph, timeout=30)
    evidence["rendered_clipboard"] = _copy_help_page(desktop, actor, expected["title"], paragraph)
    desktop.keys("alt", "left")
    # Back may show the result list from its top again.
    evidence["back"] = _help_reveal(desktop, actor, "help-real-search-back", expected["title"])
    desktop.keys("alt", "right")
    content(desktop, actor, "help-real-content-forward", paragraph)
    _help_add_bookmark(desktop, actor)
    desktop.keys("esc")
    before_zoom = desktop.guest("web", "state", app=actor["id"])
    desktop.keys("ctrl", "shift", "equal")
    persisted = desktop.await_state("help-actual-text-zoom-setting",
        lambda: desktop.guest("web", "state", app=actor["id"]),
        lambda row: row["settings"]["zoom-level"] != before_zoom["settings"]["zoom-level"])
    require(any("keyboard-shortcuts-set" in section.get("bookmarks", "") for section in persisted["document_settings"].values()),
            "actual Help bookmark was not written to real per-document settings")
    evidence["zoom_persisted"] = persisted
    # A genuine browser link invokes the installed help: URI handler. The
    # browser only supplies content; it does not spoof Yelp's resulting page.
    browser = desktop.start("org.gnome.Epiphany", "Web")
    _navigate(desktop, browser, endpoint["url"])
    content(desktop, browser, "help-handler-browser-source", "Browser content TUNA-WEB-" + desktop.nonce)
    press(desktop, browser, "Open installed Help", ("link",))
    content(desktop, browser, "help-external-handler-consent", "Open in External App?")
    press(desktop, browser, "Open Link")
    desktop.select(actor)
    evidence["handler"] = content(desktop, actor, "help-actual-uri-handler-rendered", expected["title"], paragraph, timeout=30)
    desktop.close(browser)
    desktop.select(actor)

    def probe(current, stage):
        row = content(desktop, current, "help-" + stage, expected["title"], paragraph, timeout=30)
        saved = desktop.guest("web", "state", app=current["id"])
        require(saved["settings"] == persisted["settings"], "actual Help text zoom preference did not persist")
        return {"rendered_installed_paragraph": row, "readback": saved,
                "actual_rendered_clipboard": _copy_help_page(desktop, current, expected["title"], paragraph)}

    def restarted(current, stage):
        press(desktop, current, "Bookmarks")
        # Bookmark rows are nameless ListBoxRows drawing the page title
        # beside a delete button (yelp-window.c window_set_bookmarks).
        desktop.click_path(current, labelled_row(desktop, current, expected["title"])["path"])
        return probe(current, stage)

    evidence["crosscut"] = desktop.crosscut(actor, probe, restart_probe=restarted)
    return desktop.result(actor, "installed-gnome-user-docs-search-rendered-paragraph-link-history-bookmark-handler", evidence,
                          installed_signed_release_qualified=False)


def run(desktop, *, prepared=None, endpoint=None):
    require(desktop.installed_signed_release_qualified is False, "DEV core-app evidence must not become signed-release qualification")
    receipts = []
    require((prepared is None) == (endpoint is None), "shared endpoint preparation/identity must be supplied together")
    owns_endpoint = prepared is None
    permissions = desktop.guest("web", "permission-save")
    desktop.retain("web-prelaunch-location-permissions", permissions)
    endpoint_preparation_attempted = False
    watching = None
    try:
        watching = desktop.guest("web", "location-watch-start")
        desktop.await_state("real-original-consumer-location-observer-ready",
                            lambda: desktop.guest("web", "location-watch-ready"), lambda row: row.get("ready"))
        if owns_endpoint:
            endpoint_preparation_attempted = True
            prepared = desktop.guest("web", "prepare")
            endpoint = desktop.await_state("ordinary-owned-http-content-ready", lambda: desktop.guest("web", "endpoint"), lambda value: value.get("ready"))
        else:
            current_endpoint = desktop.guest("web", "endpoint")
            require(all(current_endpoint.get(key) == endpoint.get(key)
                        for key in ("pid", "uid", "nonce", "start_ticks", "url")),
                    "original shared HTTP content endpoint changed before browser consumer")
        receipts.append(_browser(desktop, prepared, endpoint))
        receipts.append(_characters(desktop))
        # Source ownership is shared with autoTZ. Parent owns one install/finally
        # restore lifecycle around both domains, never a duplicate provider.
        settings = _location_settings(desktop)
        previous_master = desktop.guest("web", "state", app="org.gnome.Maps")["location_master"]
        try:
            _master(desktop, settings, True, "org.gnome.Maps")
            receipts.append(_maps(desktop, settings, endpoint))
            receipts.append(_weather(desktop, settings))
        finally:
            _master(desktop, settings, previous_master, "org.gnome.Maps")
            desktop.close(settings)
        receipts.append(_clocks(desktop))
        receipts.append(_tour(desktop))
        receipts.append(_help(desktop, endpoint))
    finally:
        try:
            if endpoint_preparation_attempted:
                desktop.guest("web", "stop-endpoint")
        finally:
            try:
                if watching is not None:
                    desktop.retain("web-passive-location-observer-retirement", desktop.guest("web", "location-watch-stop"))
            finally:
                cleanup = desktop.guest("web", "permission-restore")
                desktop.retain("web-owned-location-permission-cleanup", cleanup)
    return receipts
