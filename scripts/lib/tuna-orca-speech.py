#!/usr/bin/python3
"""Helpers for scripts/tuna-orca-speech-proof: what Orca said, and a probe window.

Usage:
  tuna-orca-speech.py expect LOG MARK TIMEOUT LINE...
      Wait up to TIMEOUT seconds until the lines Orca spoke after the
      marker line "=== MARK" in LOG hold every LINE, in order, each
      matched exactly (other speech, such as key echo, may come between).
      Prints the matched lines; on timeout prints the section and exits 1.
  tuna-orca-speech.py never LOG MARK TEXT...
      Exit 1 (printing the offending lines) when any line spoken after
      "=== MARK" contains one of TEXT or is exactly one of TEXT's
      characters: the typed password never reaches the speech log, as a
      word or letter by letter.
  tuna-orca-speech.py mouse-record STATE TREE DEBUG SKIP X Y OUT
      Write to OUT what a silent mouse review at X,Y met, from the
      compositor state, the a11y tree dump and Orca's debug lines after
      the first SKIP, and print it on one line.
  tuna-orca-speech.py children PID OUT
      Write to OUT every child of the accessible application with process
      id PID, by its children list and by child-at-index, and every
      toplevel its AT-SPI cache holds, read straight over D-Bus (no client
      cache), and print it on one line. Always exits 0.
  tuna-orca-speech.py mouse-blocked DEBUG SKIP FRAME X Y MARGIN
      Exit 0 when Orca's debug lines after the first SKIP show that mouse
      review was silent because GTK's AT-SPI Contains refused the point: in
      one pointer-moved event, FRAME answered False for a point from X,Y to
      MARGIN past it (a window's surface also holds its client-side shadow),
      and Orca then found no window. Else exit 1.
  tuna-orca-speech.py count LOG MARK LINE
      Print how many lines spoken after "=== MARK" are exactly LINE.
  tuna-orca-speech.py one-of LOG MARK TIMEOUT NAME...
      Wait up to TIMEOUT seconds until Orca spoke a line that is exactly
      one of NAME after "=== MARK", and print that name. Exits 1, printing
      the section, when none comes or when two different ones were spoken.
  tuna-orca-speech.py clock LOG MARK TIMEOUT SINCE FORMAT WEEKDAY DATE
      Wait up to TIMEOUT seconds, and never past the minute that holds
      SINCE (the key press, in seconds since the epoch), until Orca spoke,
      after "=== MARK", a line that is the top bar clock's text for that
      minute, and print it. When the minute turns, Orca speaks the new text
      by itself, which proves nothing about the key press. The rest are the
      values gsettings prints for clock-format, clock-show-weekday and
      clock-show-date; clock-show-seconds must be off. Any white space
      equals any other, and one final full stop, Orca's pause, is ignored.
      Otherwise prints the section and exits 1.
  tuna-orca-speech.py week-later LOG MARK LATER YYYY-MM-DD
      Exit 1 unless Orca spoke one two-digit day number after "=== MARK",
      one of the last seven days of the month before YYYY-MM-DD's (where
      that month's calendar grid starts), and the number of the day a week
      later after "=== LATER". A step with no number, or with two
      different ones, fails. Prints both numbers.
  tuna-orca-speech.py report LOG STEP...
      Print a whole recording: for each STEP, in order, "=== STEP" and
      every line spoken after that marker, verbatim, or "(silent)"; speech
      before the first marker comes first, under "(before the first
      step)". Exits 1 when a STEP's marker is missing (shown as
      "(missing)") or when no STEP holds any speech.
  tuna-orca-speech.py annotation TITLE
      Print the message on stdin as one GitHub error annotation, its line
      breaks kept.
  tuna-orca-speech.py window TITLE
      Map one GTK 4 window titled TITLE (app id org.tuna.Probe<TITLE>)
      holding a "<TITLE> button".

LOG is the text speech-dispatcher's logging output module appends: one
line per utterance Orca sends, as Orca sends it; the proof appends its
"=== MARK" lines between the steps.
"""
import json
import os
import re
import sys
import time
from datetime import date, timedelta

MARK = "=== "
# A calendar day button's name (crates/shell-gtk/src/calendar.rs).
DAY_NUMBER = re.compile("[0-9]{2}")


def section(text, mark):
    """The lines after the last "=== mark" line, up to the next marker."""
    lines = text.splitlines()
    marker = MARK + mark
    starts = [i for i, line in enumerate(lines) if line == marker]
    if not starts:
        return None
    out = []
    for line in lines[starts[-1] + 1:]:
        if line.startswith(MARK):
            break
        out.append(line)
    return out


def subsequence(spoken, wanted):
    """The spoken lines matching `wanted` in order, or None."""
    matched, at = [], 0
    for line in spoken:
        if at < len(wanted) and line == wanted[at]:
            matched.append(line)
            at += 1
    return matched if at == len(wanted) else None


def leaks(spoken, secrets):
    """Spoken lines that give a secret away, whole or one character at a time."""
    chars = {c for secret in secrets for c in secret}
    return [line for line in spoken
            if any(secret in line for secret in secrets) or line.strip() in chars]


def read(path):
    try:
        with open(path, encoding="utf-8", errors="replace") as fh:
            return fh.read()
    except FileNotFoundError:
        return ""


def expect(log, mark, timeout, wanted):
    deadline = time.monotonic() + float(timeout)
    while True:
        spoken = section(read(log), mark)
        if spoken is not None and subsequence(spoken, wanted) is not None:
            print("\n".join(wanted))
            return 0
        if time.monotonic() >= deadline:
            print(f"after '{mark}' Orca never said {wanted}; it said:", file=sys.stderr)
            for line in spoken or []:
                print(f"  {line}", file=sys.stderr)
            return 1
        time.sleep(0.2)


def one_of(log, mark, timeout, names):
    deadline = time.monotonic() + float(timeout)
    while True:
        spoken = section(read(log), mark) or []
        found = [name for name in names if name in spoken]
        if len(found) == 1:
            print(found[0])
            return 0
        if found or time.monotonic() >= deadline:
            print(f"after '{mark}' Orca said {found or 'none'} of {names}, not one; it said:",
                  file=sys.stderr)
            for line in spoken:
                print(f"  {line}", file=sys.stderr)
            return 1
        time.sleep(0.2)


def clock_text(when, clock_format, weekday, day):
    """logic::clock_text (crates/shell-common/src/logic.rs) without seconds, its spaces plain."""
    twelve = clock_format.strip("'") == "12h"
    parts = (["%a"] if weekday == "true" else []) + (["%b %-d"] if day == "true" else [])
    parts.append("%-I:%M %p" if twelve else "%H:%M")
    return time.strftime(" ".join(parts), time.localtime(when))


def clock(log, mark, timeout, since, settings):
    deadline = time.monotonic() + float(timeout)
    minute_end = (int(since) // 60 + 1) * 60
    text = clock_text(int(since), *settings)
    while True:
        spoken = section(read(log), mark) or []
        # Asked after the read: until then no line can be the announcement
        # of a new minute, which Orca makes while the clock has the keyboard.
        over = time.time() >= minute_end
        for line in [] if over else spoken:
            if " ".join(line.split()).removesuffix(".") == text:
                print(line)
                return 0
        if over or time.monotonic() >= deadline:
            print(f"after '{mark}' Orca was not heard saying the clock's text '{text}' in the minute "
                  f"of the key press{' (that minute is over)' if over else ''}; it said:", file=sys.stderr)
            for line in spoken:
                print(f"  {line}", file=sys.stderr)
            return 1
        time.sleep(0.2)


def week_later(log, mark, later, today):
    text = read(log)
    # logic::month_grid shows one to seven days of the month before first.
    length = (date.fromisoformat(today).replace(day=1) - timedelta(days=1)).day
    days = []
    for step in (mark, later):
        spoken = section(text, step) or []
        numbers = {line for line in spoken if DAY_NUMBER.fullmatch(line)}
        if len(numbers) != 1:
            print(f"after '{step}' Orca spoke {len(numbers)} day numbers, not one; it said:",
                  file=sys.stderr)
            for line in spoken:
                print(f"  {line}", file=sys.stderr)
            return 1
        days.append(numbers.pop())
    first, second = days
    if not length - 6 <= int(first) <= length:
        print(f"'{mark}' spoke '{first}', not one of the last seven days of the month before "
              f"{today}'s ({length - 6} to {length})", file=sys.stderr)
        return 1
    wanted = f"{int(first) + 7 - length:02}"
    if second != wanted:
        print(f"'{later}' spoke '{second}', not '{wanted}', the day a week after '{first}'",
              file=sys.stderr)
        return 1
    print(f"{first}\n{second}")
    return 0


# Orca 50.3's debug lines that say what mouse review did with the pointer,
# and probe_contains's.
MOUSE_DEBUG = re.compile(r"MOUSE REVIEW|POINTER-MOVED|contains point|Descendant of|CONTAINS PROBE")
# A Contains answer: Orca's own line, or probe_contains's.
CONTAINS_ANSWER = re.compile(r"contains point|CONTAINS PROBE")


def probe_contains(component, atspi, log):
    """Wrap Orca's AXComponent.object_contains_point so that every answer is
    also logged with the application and window it came from: Orca's own line
    gives neither, and an unnamed frame cannot be told apart (#3898). The
    answer is returned unchanged; what cannot be read is logged as such."""
    original = component.object_contains_point
    accessible = atspi.Accessible

    def field(get):
        try:
            return get()
        except Exception as error:  # never break the reader that is under test
            return f"<{type(error).__name__}>"

    def described(node):
        return f"{field(lambda: accessible.get_role_name(node))} {field(lambda: accessible.get_name(node))!r}"

    def window_of(node):
        for _ in range(100):
            parent = accessible.get_parent(node)
            if parent is None or accessible.get_role(parent) == atspi.Role.APPLICATION:
                break
            node = parent
        return described(node)

    def extents(node):
        rect = atspi.Component.get_extents(node, atspi.CoordType.WINDOW)
        return f"{rect.x},{rect.y} {rect.width}x{rect.height}"

    def contains(obj, x, y):
        result = original(obj, x, y)
        app = field(lambda: accessible.get_application(obj))
        log(f"CONTAINS PROBE: point {x}, {y}: {result}; "
            f"application {field(lambda: accessible.get_name(app))!r} "
            f"pid {field(lambda: accessible.get_process_id(obj))}, "
            f"toolkit {field(lambda: accessible.get_toolkit_name(app))} "
            f"{field(lambda: accessible.get_toolkit_version(app))}, "
            f"{field(lambda: accessible.get_child_count(app))} children; "
            f"object {described(obj)}, window {field(lambda: window_of(obj))}, "
            f"extents {field(lambda: extents(obj))}, "
            f"bus {field(lambda: obj.app.bus_name)} path {field(lambda: obj.path)}")
        if not result:
            # After the answer, so it cannot change it: what the object says
            # once Orca's cached copy of it is dropped.
            cleared = field(lambda: accessible.clear_cache_single(obj) or "cache cleared")
            states = field(lambda: ",".join(
                state.value_nick for state in accessible.get_state_set(obj).get_states()))
            log(f"CONTAINS PROBE FRESH: {cleared}; {described(obj)}, "
                f"child index {field(lambda: accessible.get_index_in_parent(obj))}, "
                f"states {states}, extents {field(lambda: extents(obj))}, "
                f"path {field(lambda: obj.path)}")
        return result

    component.object_contains_point = staticmethod(contains)


# The AtspiStateType bits that tell a mapped toplevel from a hidden or dead one.
STATES = {1: "active", 6: "defunct", 8: "enabled", 25: "showing", 30: "visible"}
ACCESSIBLE = "org.a11y.atspi.Accessible"
ROOT_PATH = "/org/a11y/atspi/accessible/root"


def attempt(get):
    try:
        return get()
    except Exception as error:  # a diagnostic records what it cannot read
        return f"<{type(error).__name__}: {error}>"


def cache_toplevels(call, bus, root, listed):
    """The application's toplevels as its AT-SPI cache hands them to a client
    (GetItems), which GetChildren need not list: libatspi puts each into its
    parent's child list at `index`, over whatever was there (#3898). `inside`
    names a few descendants, to tell which window an unnamed one is."""
    items = call(bus, "/org/a11y/atspi/cache", "org.a11y.atspi.Cache", "GetItems")[0]
    below = {}
    for item in items:
        below.setdefault(item[2][1], []).append(item)
    found = []
    for item in below.get(root, []):
        path, index, name = item[0][1], item[3], item[6]
        inside, queue = [], list(below.get(path, []))
        while queue and len(inside) < 8:
            child = queue.pop(0)
            queue += below.get(child[0][1], [])
            if child[6]:
                inside.append(child[6])
        found.append({
            "path": path,
            "index": index,
            "name": name,
            "listed": path in listed,
            "extents": attempt(lambda: list(call(
                bus, path, "org.a11y.atspi.Component", "GetExtents", "(u)", 1)[0])),
            "inside": inside,
        })
    return found


def shell_children(call, pid):
    """Each accessible application of process `pid` with its children, by its
    children list and by child-at-index, and its cache's toplevels. `call(dest, path, interface, method,
    signature, *args)` returns the unpacked reply of one a11y bus call."""

    def prop(bus, path, name):
        return call(bus, path, "org.freedesktop.DBus.Properties", "Get", "(ss)", ACCESSIBLE, name)[0]

    def states(bus, path):
        words = call(bus, path, ACCESSIBLE, "GetState")[0]
        bits = sum(word << (32 * index) for index, word in enumerate(words))
        return [STATES.get(bit, f"state-{bit}") for bit in range(64) if bits >> bit & 1]

    def node(reference):
        bus, path = reference
        return {
            "bus": bus,
            "path": path,
            "name": attempt(lambda: prop(bus, path, "Name")),
            "role": attempt(lambda: call(bus, path, ACCESSIBLE, "GetRoleName")[0]),
            "states": attempt(lambda: states(bus, path)),
            # 1 is window coordinates.
            "extents": attempt(lambda: list(call(
                bus, path, "org.a11y.atspi.Component", "GetExtents", "(u)", 1)[0])),
        }

    def owner(bus):
        return call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                    "GetConnectionUnixProcessID", "(s)", bus)[0]

    found = []
    for bus, path in call("org.a11y.atspi.Registry", ROOT_PATH, ACCESSIBLE, "GetChildren")[0]:
        if attempt(lambda: owner(bus)) != pid:
            continue
        count = attempt(lambda: prop(bus, path, "ChildCount"))
        # Never past the count: GTK before 4.25 can crash on such an index.
        found.append({
            "bus": bus,
            "path": path,
            "child_count": count,
            "children_list": attempt(lambda: [node(child) for child in call(
                bus, path, ACCESSIBLE, "GetChildren")[0]]),
            "child_at_index": [attempt(lambda: node(call(
                bus, path, ACCESSIBLE, "GetChildAtIndex", "(i)", index)[0]))
                for index in range(count if isinstance(count, int) else 0)],
            "cache_toplevels": attempt(lambda: cache_toplevels(
                call, bus, path,
                {child[1] for child in call(bus, path, ACCESSIBLE, "GetChildren")[0]})),
        })
    return found


def a11y_call():
    """shell_children's `call`, on the session's accessibility bus."""
    from gi.repository import Gio, GLib

    def send(bus, dest, path, interface, method, parameters):
        return bus.call_sync(dest, path, interface, method, parameters, None,
                             Gio.DBusCallFlags.NONE, 5000, None).unpack()

    session = Gio.bus_get_sync(Gio.BusType.SESSION)
    address = send(session, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus", "GetAddress", None)[0]
    bus = Gio.DBusConnection.new_for_address_sync(
        address, Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
        | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None)

    def call(dest, path, interface, method, signature=None, *args):
        return send(bus, dest, path, interface, method,
                    GLib.Variant(signature, args) if signature else None)

    return call


def children(pid, out):
    record = attempt(lambda: shell_children(a11y_call(), int(pid)))
    text = json.dumps(record)
    attempt(lambda: open(out, "w", encoding="utf-8").write(text + "\n"))
    print(f"the shell's children ({os.path.basename(out)}): {text}")
    return 0


def mouse_record(state, tree, debug, skip, x, y, out):
    """Write to OUT why a silent mouse review may be silent: the point the
    pointer was sent to, what the compositor and the shell's accessibility
    tree put there, and Orca's debug lines after the first SKIP. Print a
    one-line summary. A missing input is recorded as such, never fatal."""

    def load(path, empty):
        try:
            with open(path, encoding="utf-8") as handle:
                return json.load(handle)
        except (OSError, ValueError):
            return empty

    compositor = load(state, {})
    nodes = load(tree, [])
    activities = []
    for index, node in enumerate(nodes):
        if node.get("name") == "Activities" and node.get("showing"):
            activities = [node]
            for child in nodes[index + 1:]:
                if child.get("depth", 0) <= node.get("depth", 0):
                    break
                activities.append(child)
            break
    try:
        with open(debug, encoding="utf-8", errors="replace") as handle:
            lines = handle.read().splitlines()[int(skip):]
    except OSError:
        lines = []
    record = {
        "point": [int(x), int(y)],
        "session_mode": compositor.get("session_mode"),
        "pointer_position": compositor.get("pointer_position"),
        "pointer_focus": compositor.get("pointer_focus"),
        "panel_rect": next((layer.get("rect") for layer in compositor.get("layers", [])
                            if layer.get("namespace") == "tuna-panel"), None),
        "shell_layers": [{key: layer.get(key) for key in ("namespace", "rect")}
                         for layer in compositor.get("layers", [])
                         if str(layer.get("namespace")).startswith("tuna-")],
        "activities": [{key: node.get(key) for key in ("depth", "role", "name", "showing", "bounds")}
                       for node in activities],
        "orca_debug": [line for line in lines if MOUSE_DEBUG.search(line)],
    }
    with open(out, "w", encoding="utf-8") as handle:
        json.dump(record, handle)
        handle.write("\n")
    # The tree's bounds are the panel window's; the point is the output's.
    left, top = (record["panel_rect"] or [0, 0])[:2]
    under = []
    for node in record["activities"][1:]:
        if node["showing"] and node["bounds"]:
            bx, by, width, height = node["bounds"]
            if bx <= int(x) - left <= bx + width and by <= int(y) - top <= by + height:
                under.append(f"{node['role']} {node['bounds']}")
    # The last lines, and every Contains answer whole.
    said = " | ".join(line if CONTAINS_ANSWER.search(line) else line[:200]
                      for index, line in enumerate(record["orca_debug"])
                      if CONTAINS_ANSWER.search(line) or index >= len(record["orca_debug"]) - 8)
    print(f"Pointer sent to {x},{y}: the compositor has it at {record['pointer_position']} over "
          f"{record['pointer_focus']}, session {record['session_mode']}, tuna-panel {record['panel_rect']}; "
          f"Activities {record['activities'][0]['bounds'] if activities else 'absent'}, "
          f"under the pointer: {', '.join(under) or 'no child'}; "
          f"{said or 'Orca logged nothing about the pointer'} (record: {os.path.basename(out)})")
    return 0


def mouse_blocked(debug, skip, frame, x, y, margin):
    """Whether GTK's AT-SPI Contains alone silenced mouse review (#3641):
    it compares the point with the widget's origin, not its size."""
    contains = re.compile(rf"AXComponent:\s+\[frame: '{re.escape(frame)}' \(0x[0-9a-f]+\)\]\s+"
                          r"contains point (-?\d+), (-?\d+): (True|False)$")
    x, y, margin = int(x), int(y), int(margin)
    in_event = refused = blocked = False
    for line in read(debug).splitlines()[int(skip):]:
        if "PROCESS POINTER-MOVED EVENT" in line:
            in_event, refused = line.startswith("vvvvv"), False
            continue
        answer = contains.search(line)
        if answer:
            if answer[3] == "True":
                return 1
            if in_event and x <= int(answer[1]) <= x + margin and y <= int(answer[2]) <= y + margin:
                refused = True
        elif refused and line.endswith("MOUSE REVIEW: Window at (-1, -1) is None"):
            blocked = True
    return 0 if blocked else 1


def annotation(title, message):
    """`message` as one GitHub error annotation; a workflow command is one line."""
    for char, escape in (("%", "%25"), ("\r", "%0D"), ("\n", "%0A")):
        message = message.replace(char, escape)
    return f"::error title={title}::{message}"


def report(log, steps):
    text = read(log)
    before = []
    for line in text.splitlines():
        if line.startswith(MARK):
            break
        before.append(line)
    if any(line.strip() for line in before):
        print("\n".join(["(before the first step)", *before]))
    sections = {step: section(text, step) for step in steps}
    for step, spoken in sections.items():
        print(MARK + step)
        print("(missing)" if spoken is None else "\n".join(spoken or ["(silent)"]))
    problems = [f"no '{step}' step in {log}" for step, spoken in sections.items() if spoken is None]
    if not any(line.strip() for spoken in sections.values() for line in spoken or []):
        problems.append(f"Orca said nothing in any step of {log}")
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


def window(title):
    os.environ.setdefault("GSK_RENDERER", "cairo")
    import gi

    gi.require_version("Gtk", "4.0")
    from gi.repository import Gtk

    app = Gtk.Application(application_id=f"org.tuna.Probe{title}")

    def activate(app):
        win = Gtk.ApplicationWindow(application=app, title=title)
        win.set_default_size(480, 320)
        win.set_child(Gtk.Button(label=f"{title} button"))
        win.present()

    app.connect("activate", activate)
    return app.run([])


def main(argv):
    if len(argv) >= 5 and argv[1] == "expect":
        return expect(argv[2], argv[3], argv[4], argv[5:])
    if len(argv) == 9 and argv[1] == "mouse-record":
        return mouse_record(*argv[2:])
    if len(argv) == 4 and argv[1] == "children":
        return children(argv[2], argv[3])
    if len(argv) == 8 and argv[1] == "mouse-blocked":
        return mouse_blocked(*argv[2:])
    if len(argv) >= 4 and argv[1] == "never":
        spoken = section(read(argv[2]), argv[3])
        if spoken is None:
            print(f"no '{argv[3]}' section", file=sys.stderr)
            return 1
        bad = leaks(spoken, argv[4:])
        for line in bad:
            print(f"leaked: {line}", file=sys.stderr)
        return 1 if bad else 0
    if len(argv) == 5 and argv[1] == "count":
        spoken = section(read(argv[2]), argv[3]) or []
        print(sum(1 for line in spoken if line == argv[4]))
        return 0
    if len(argv) >= 6 and argv[1] == "one-of":
        return one_of(argv[2], argv[3], argv[4], argv[5:])
    if len(argv) == 9 and argv[1] == "clock":
        return clock(argv[2], argv[3], argv[4], argv[5], argv[6:])
    if len(argv) == 6 and argv[1] == "week-later":
        return week_later(argv[2], argv[3], argv[4], argv[5])
    if len(argv) >= 4 and argv[1] == "report":
        return report(argv[2], argv[3:])
    if len(argv) == 3 and argv[1] == "annotation":
        # Bytes: text mode would turn a CR into a line break.
        print(annotation(argv[2], sys.stdin.buffer.read().decode("utf-8", "replace")))
        return 0
    if len(argv) == 3 and argv[1] == "window":
        return window(argv[2])
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
