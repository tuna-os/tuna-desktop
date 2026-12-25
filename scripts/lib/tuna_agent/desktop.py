"""Playwright's model on a desktop: snapshot, locate, act, wait.

A target is a reference from the last snapshot (`e12`, or `w3` for a window
preview in the overview), a point (`640,400`), or `[role:]name`
(`button:Settings`, `Dark Style`). Actions wait for their target, refuse to
guess between several, and return once the screen has settled.
"""
import json
import re
import time
from pathlib import Path

from .a11y import MAX_PADDING, Tree
from .errors import AgentError
from .session import Session, tail_lines, wait_for

TIMEOUT = 10.0
# Uneven shadow margins put a correctly reported popover this far off the estimate.
POPOVER_SLACK = 12
# Containers that only add depth: shown when named, else replaced by their children.
QUIET = {"generic", "group", "filler", "panel", "unknown", "section", "scroll pane", "viewport",
         "tab panel", "redundant object", "separator", "root pane", "layered pane"}
SHOWN_STATES = ("active", "focused", "checked", "pressed", "selected", "expanded", "modal")
ACTIONABLE = {"button", "push button", "toggle button", "check box", "radio button", "menu item",
              "check menu item", "radio menu item", "link", "list item", "tab", "page tab", "switch",
              "combo box", "entry", "text box", "text", "slider", "spin button", "password text",
              "search box", "editbar", "icon", "grid cell", "table cell", "tree item"}
ROLE_ALIASES = {"push button": "button", "text": "text box", "entry": "text box",
                "textbox": "text box", "checkbox": "check box", "page tab": "tab",
                "listitem": "list item", "menuitem": "menu item", "toggle": "toggle button"}
# Xvfb's, on every start without root.
HARMLESS = re.compile(r"_XSERVTrans")
PROBLEM = re.compile(r"panicked|CRITICAL|\bERROR\b|ShellExited|BudgetExhausted|SIGSEGV|"
                     r"protocol error|Segmentation fault|core dumped")
KEYS = {"enter": "Return", "return": "Return", "esc": "Escape", "escape": "Escape",
        "space": "space", "backspace": "BackSpace", "delete": "Delete", "tab": "Tab",
        "up": "Up", "down": "Down", "left": "Left", "right": "Right", "pageup": "Prior",
        "pagedown": "Next", "home": "Home", "end": "End", "super": "super", "meta": "super",
        "win": "super", "ctrl": "ctrl", "control": "ctrl", "alt": "alt", "shift": "shift",
        "print": "Print", "menu": "Menu"}
# By their place on a PC keyboard: xdotool finds F9 on a level of its key that takes Alt with some
# versions of the keyboard layouts, and presses that too.
KEYS |= {f"f{n}": str(66 + n if n < 11 else 84 + n) for n in range(1, 13)}


def role_of(role):
    role = role.strip().lower()
    return ROLE_ALIASES.get(role, role)


def one_line(text, limit=120):
    text = " ".join(text.split())
    return text if len(text) <= limit else text[:limit - 1] + "…"


class Desktop:
    def __init__(self, session):
        self.session = session
        self._tree = None

    @classmethod
    def launch(cls, **options):
        """Start a session and stop it on leaving a `with` block."""
        desktop = cls(Session.start(**options))
        desktop._owned = True
        return desktop

    @classmethod
    def attach(cls, name="default"):
        return cls(Session.attach(name))

    _owned = False

    def __enter__(self):
        return self

    def __exit__(self, *_):
        if self._owned:
            self.close()

    def close(self):
        self.session.stop()

    @property
    def tree(self):
        if self._tree is None:
            self._tree = Tree(self.session)
        return self._tree

    def pixels(self, *lengths):
        """Compositor and widget lengths are logical; the pointer and screenshots use pixels."""
        return tuple(round(length * self.session.record["scale"]) for length in lengths)

    # -- reading --------------------------------------------------------------

    def windows(self):
        state = self.session.state()
        return [{"id": w["id"], "app_id": w["app_id"], "rect": w["rect"], "workspace": w["workspace"],
                 "focused": w["id"] == state["focused"], "minimized": w["id"] in state["minimized"]}
                for w in state["windows"]]

    def surfaces(self, root, state):
        """Where each accessible toplevel is on screen: {toplevel key: (x, y, kind, id)}."""
        placed, taken = {}, set()
        tops = [top for app in root.children for top in app.children
                if "showing" in top.states and top.extents]
        shell = {app.key for app in root.children if app.name.startswith(("tuna-shell", "runa-tuna"))}
        # Active windows first, so of two alike the focused one gets the focused rect.
        for top in sorted(tops, key=lambda t: "active" not in t.states):
            size = list(top.extents[2:])
            if top.parent.key in shell:
                spots = [("layer", l["namespace"], l["rect"]) for l in state["layers"]]
            else:
                spots = [("window", w["id"], w["rect"]) for w in state["windows"]
                         if w["id"] not in state["minimized"]]
                app = re.sub(r"[^a-z]", "", top.parent.name.lower())

                def alike(spot):
                    app_id = next(w["app_id"] or "" for w in state["windows"] if w["id"] == spot[1])
                    last = re.sub(r"[^a-z]", "", app_id.lower().rsplit(".", 1)[-1])
                    return bool(last) and (last in app or app in re.sub(r"[^a-z]", "", app_id.lower()))

                spots.sort(key=lambda s: (not alike(s),
                                          (s[1] == state["focused"]) != ("active" in top.states)))
            for kind, ident, rect in spots:
                if (kind, ident) not in taken and all(
                        abs(rect[i + 2] - size[i]) <= 1 for i in (0, 1)):
                    taken.add((kind, ident))
                    placed[top.key] = (rect[0], rect[1], kind, ident)
                    break
        return placed

    def snapshot(self, app=None, everything=False):
        """The UI as text, each actionable node with a reference for later calls."""
        self.session.require_alive()
        root = self.tree.read(app)
        state = self.session.state()
        placed = self.surfaces(root, state)
        refs, lines = {}, []

        def emit(node, depth):
            showing = "showing" in node.states
            quiet = role_of(node.role) in QUIET and not node.name and not everything
            if not showing:
                return
            # A label repeating its button's name says nothing new.
            if node.role in ("label", "image") and not everything:
                parent = next((p for p in node.ancestors() if role_of(p.role) not in QUIET), None)
                if not node.name or parent and parent.role != "window" and node.name in parent.name:
                    return
            if quiet and not {"focused", "expanded"} & node.states:
                for child in node.children:
                    emit(child, depth)
                return
            ref = f"e{len(refs) + 1}"
            refs[ref] = {"bus": node.bus, "path": node.path, "role": node.role, "name": node.name}
            words = [f"- {role_of(node.role)}"]
            if node.name:
                words.append(json.dumps(one_line(node.name), ensure_ascii=False))
            words.append(f"[ref={ref}]")
            words += [f"[{s}]" for s in SHOWN_STATES if s in node.states]
            if role_of(node.role) in ACTIONABLE and "sensitive" not in node.states:
                words.append("[disabled]")
            if node.description and node.description != node.name:
                words.append(f"— {one_line(node.description, 80)}")
            if "Text" in node.interfaces and role_of(node.role) == "text box":
                try:
                    words.append(f": {json.dumps(one_line(self.tree.text(node), 200), ensure_ascii=False)}")
                except AgentError:
                    pass
            if "Value" in node.interfaces and role_of(node.role) in ("slider", "spin button"):
                try:
                    words.append(f": {self.tree.value(node):g}")
                except AgentError:
                    pass
            lines.append("  " * depth + " ".join(words))
            for child in node.children:
                emit(child, depth + 1)

        for application in root.children:
            shown = [t for t in application.children if "showing" in t.states]
            if not shown or app and app.lower() not in application.name.lower():
                continue
            lines.append(f"{application.name}:")
            for top in shown:
                emit(top, 1)
                where = placed.get(top.key)
                if where and lines:
                    index = max(i for i, l in enumerate(lines) if l.startswith(f"  - {role_of(top.role)}"))
                    x, y, w, h = self.pixels(*where[:2], *top.extents[2:])
                    lines[index] += f" at {x},{y} {w}x{h}"
        if state["overview_open"]:
            for preview in state["previews"]:
                ref = f"w{preview['id']}"
                refs[ref] = {"rect": preview["rect"], "role": "window preview",
                             "name": preview["app_id"] or ""}
                lines.append(f"- window preview {json.dumps(preview['app_id'])} [ref={ref}]")
        header = [f"screen {self.session.size[0]}x{self.session.size[1]}"
                  + (", locked" if state["locked"] else "")
                  + (", overview open" if state["overview_open"] else "")
                  + f", workspace {state['active_workspace']}, focused: "
                  + (state["focused_app_id"] or "none")]
        (self.session.dir / "refs.json").write_text(json.dumps(refs))
        return "\n".join(header + lines)

    # -- locating -------------------------------------------------------------

    def find(self, role=None, name=None, app=None, root=None):
        """Showing nodes matching role and name: exact names first, else substrings."""
        root = root or self.tree.read(app)
        want = role and role_of(role)
        nodes = [n for n in root.walk() if n.depth >= 2 and "showing" in n.states
                 and (not want or role_of(n.role) == want)
                 and (not app or n.app and app.lower() in n.app.name.lower())]
        if name is None:
            return nodes
        low = name.lower()
        matches = [n for n in nodes if n.name.lower() == low] or \
                  [n for n in nodes if low in n.name.lower()]
        if want:
            return matches
        # Of a button and the label inside it, the button is meant.
        keys = {n.key for n in matches}
        actionable = [n for n in matches if role_of(n.role) in ACTIONABLE]
        if actionable:
            matches = actionable
        return [n for n in matches if not any(p.key in keys and p in matches for p in n.ancestors())]

    def describe(self, node):
        return f"{role_of(node.role)} {json.dumps(one_line(node.name, 60), ensure_ascii=False)}" + (
            f" in {node.app.name}" if node.app else "")

    def resolve(self, target, app=None, timeout=TIMEOUT):
        """One node for a target, with the tree and state it was found in."""
        target = str(target)
        if re.fullmatch(r"e\d+", target):
            refs = json.loads(self._refs())
            if target not in refs:
                raise AgentError(f"no {target} in the last snapshot; take a new snapshot")
            entry = refs[target]
            root = self.tree.read()
            node = next((n for n in root.walk() if n.key == (entry["bus"], entry["path"])), None)
            if node is None or "showing" not in node.states:
                raise AgentError(f"{target} ({entry['role']} {entry['name']!r}) is no longer on "
                                 "screen; take a new snapshot")
            return node
        role, _, name = target.rpartition(":")
        if role and role_of(role) not in ACTIONABLE | QUIET | {
                "label", "window", "dialog", "alert", "menu", "image", "heading", "list", "frame"}:
            role, name = "", target  # a name with a colon in it
        found = []

        def one():
            found[:] = self.find(role or None, name, app)
            return len(found) == 1

        if wait_for(one, timeout, 0.15):
            return found[0]
        if not found:
            raise AgentError(f"nothing on screen matches {target!r} after {timeout:g} s; "
                             "`snapshot` lists what is there")
        listed = "\n".join(f"  {self.describe(n)}" for n in found[:12])
        raise AgentError(f"{target!r} matches {len(found)} nodes; name the role, pass --app, or "
                         f"use a ref from `snapshot`:\n{listed}")

    def _refs(self):
        try:
            return (self.session.dir / "refs.json").read_text()
        except OSError:
            raise AgentError("references come from a snapshot; take one first") from None

    def point(self, node):
        """A pixel surely inside the node, or None when its position is too uncertain."""
        top = node.toplevel
        if top is None or not node.extents or node.extents[2] <= 0 or node.extents[3] <= 0:
            return None
        root = top
        while root.parent is not None:
            root = root.parent
        state = self.session.state()
        place = self.surfaces(root, state).get(top.key)
        if place is None:
            return None
        spread = node.offset_range()
        moved = self._popover_shift(node, place, state)
        at = []
        for axis in (0, 1):
            low, high = spread[axis]
            if (high - low) / 2 > node.extents[axis + 2] / 2 - 1:
                return None
            at.append(place[axis] + node.extents[axis] + node.extents[axis + 2] / 2
                      + (low + high) / 2 + moved[axis])
        if place[2] == "window":
            if state["overview_open"]:
                raise AgentError(f"{self.describe(node)} is behind the overview; press Escape first")
            if self._covered(place[3], *at, state):
                return None
        x, y = self.pixels(*at)
        if not (0 <= x < self.session.size[0] and 0 <= y < self.session.size[1]):
            return None
        return x, y

    @staticmethod
    def _popover_shift(node, place, state):
        """What to add for a popover GTK reports at its button (4.14) instead of where it is.

        The compositor knows where the popup is. Its rectangle leaves out the
        shadow margin the popover's node includes.
        """
        kind = "windows" if place[2] == "window" else "layers"
        owner = next((s for s in state[kind]
                      if s["id" if kind == "windows" else "namespace"] == place[3]), None)
        for box in node.ancestors():
            if box is node.toplevel or not box.extents:
                break
            for popup in owner["popups"] if owner else ():
                margin = [box.extents[i + 2] - popup["rect"][i + 2] for i in (0, 1)]
                if min(popup["rect"][2:]) > 0 and all(0 <= m <= 2 * MAX_PADDING for m in margin):
                    shift = [popup["rect"][i] - margin[i] / 2 - place[i] - box.extents[i]
                             for i in (0, 1)]
                    return shift if max(map(abs, shift)) > POPOVER_SLACK else (0, 0)
        return 0, 0

    @staticmethod
    def _covered(window, x, y, state):
        focused = next((w for w in state["windows"] if w["id"] == state["focused"]), None)
        if focused is None or focused["id"] == window:
            return False
        if focused["parent_window_id"] == window:
            return False
        fx, fy, fw, fh = focused["rect"]
        return fx <= x < fx + fw and fy <= y < fy + fh

    def _outside_menu(self, x, y):
        """Whether an open menu will take a click at a point outside it as its dismissal."""
        state, scale = self.session.state(), self.session.record["scale"]
        x, y = x / scale, y / scale
        popups = [p["rect"] for owner in state["windows"] + state["layers"]
                  for p in owner["popups"] if p["rect"][2] > 0 and p["rect"][3] > 0]
        return bool(popups) and not any(
            px <= x < px + w and py <= y < py + h for px, py, w, h in popups)

    # -- acting ---------------------------------------------------------------

    def _input(self, *args):
        self.session.require_alive()
        result = self.session.run(["xdotool", *[str(a) for a in args]])
        if result.returncode:
            raise AgentError(f"input failed: {result.stderr.strip() or 'xdotool ' + str(args[0])}")

    def settle(self, quiet=0.2, limit=2.0):
        """Wait until the compositor has drawn nothing new for `quiet` seconds."""
        end = time.monotonic() + limit
        frames, since = None, time.monotonic()
        while time.monotonic() < end:
            now = self.session.state()["rendered_frames"]
            if now != frames:
                frames, since = now, time.monotonic()
            elif time.monotonic() - since >= quiet:
                return True
            time.sleep(0.04)
        return False

    def _done(self, what, **more):
        self.settle()
        self.session.require_alive()
        entry = {"time": round(time.time(), 3), "action": what, **more}
        with open(self.session.dir / "actions.jsonl", "a") as log:
            log.write(json.dumps(entry, ensure_ascii=False) + "\n")
        return what

    def _aim(self, target, app, timeout):
        """(point or None, node or None, words) for a target."""
        target = str(target)
        match = re.fullmatch(r"(-?\d+),\s*(-?\d+)", target)
        if match:
            x, y = int(match[1]), int(match[2])
            if not (0 <= x < self.session.size[0] and 0 <= y < self.session.size[1]):
                raise AgentError(f"{x},{y} is outside the {self.session.size[0]}x"
                                 f"{self.session.size[1]} screen")
            return (x, y), None, f"{x},{y}"
        if re.fullmatch(r"w\d+", target):
            state = self.session.state()
            preview = next((p for p in state["previews"] if f"w{p['id']}" == target), None)
            if preview is None:
                raise AgentError(f"no window preview {target}; is the overview open?")
            x, y, w, h = preview["rect"]
            return self.pixels(x + w / 2, y + h / 2), None, f"preview {target}"
        node = self.resolve(target, app, timeout)
        return self.point(node), node, self.describe(node)

    def click(self, target, button="left", count=1, app=None, pointer=False, timeout=TIMEOUT):
        """Click with the pointer; fall back to the widget's own action when it cannot be aimed at."""
        point, node, words = self._aim(target, app, timeout)
        if node is not None and role_of(node.role) in ACTIONABLE and "sensitive" not in node.states:
            raise AgentError(f"{words} is disabled")
        code = {"left": 1, "middle": 2, "right": 3}[button]
        # Rune says where something was before the layout around it changed, so a click may miss.
        moved = (node is not None and not pointer and button == "left" and count == 1
                 and node.toplevel is not None and node.toplevel.parent.name.startswith("runa-tuna"))
        # GtkMenuButton's own node has no action; the button inside it does.
        doer = node and next((n for n in node.walk() if "Action" in n.interfaces and "showing" in n.states
                              and role_of(n.role) in ACTIONABLE | {"menu"}
                              and self.tree.actions(n)), None)
        if point and not (moved and doer):
            menu = self._outside_menu(*point)
            self._input("mousemove", *point)
            self._input("click", "--repeat", count, "--delay", 80, code)
            note = (". An open menu was in the way: the click closed it, and may have done nothing "
                    "else. Check, and click again if needed" if menu else "")
            return self._done(f"clicked {words} at {point[0]},{point[1]}{note}", target=str(target))
        if pointer or button != "left" or count != 1 or doer is None:
            raise AgentError(f"{words} cannot be reached with the pointer (covered, off screen, or "
                             "its position is uncertain); take a screenshot and click a point")
        if not self.tree.activate(doer):
            raise AgentError(f"{words} refused its activate action")
        return self._done(f"activated {words} through its accessibility action", target=str(target))

    def hover(self, target, app=None, timeout=TIMEOUT):
        point, _, words = self._aim(target, app, timeout)
        if not point:
            raise AgentError(f"{words} cannot be aimed at; pass a point")
        self._input("mousemove", *point)
        return self._done(f"hovering {words} at {point[0]},{point[1]}", target=str(target))

    def drag(self, source, target, app=None, steps=20, timeout=TIMEOUT):
        start, _, first = self._aim(source, app, timeout)
        end, _, second = self._aim(target, app, timeout)
        if not start or not end:
            raise AgentError(f"{second if start else first} cannot be aimed at; pass a point")
        self._input("mousemove", *start)
        self._input("mousedown", 1)
        try:
            for step in range(1, steps + 1):
                self._input("mousemove", *(round(start[i] + (end[i] - start[i]) * step / steps)
                                           for i in (0, 1)))
                time.sleep(0.015)
            time.sleep(0.1)
        finally:
            self._input("mouseup", 1)
        return self._done(f"dragged {first} to {second}", target=str(target))

    def scroll(self, target, amount, app=None, timeout=TIMEOUT):
        """Turn the wheel over a target: positive down, negative up."""
        point, _, words = self._aim(target, app, timeout)
        if not point:
            raise AgentError(f"{words} cannot be aimed at; pass a point")
        self._input("mousemove", *point)
        self._input("click", "--repeat", abs(int(amount)), "--delay", 30, 5 if amount > 0 else 4)
        return self._done(f"scrolled {words} by {amount}", target=str(target))

    def key(self, chord):
        """Press a chord such as `ctrl+l`, `Escape` or `super`."""
        keys = [KEYS.get(k.lower(), k) for k in re.split(r"\+(?=.)", chord)]
        self._input("key", "--clearmodifiers", "+".join(keys))
        return self._done(f"pressed {chord}")

    def type(self, text):
        """Type at the focus with real key events (US layout, so ASCII only)."""
        if not text.isascii():
            raise AgentError("typing sends real keys of a US keyboard; use fill for other characters")
        for index, line in enumerate(text.split("\n")):
            if index:
                self._input("key", "Return")
            if line:
                self._input("type", "--delay", 12, "--", line)
        return self._done(f"typed {len(text)} characters")

    def fill(self, target, text, app=None, timeout=TIMEOUT):
        """Replace a text field's contents, or set a slider's value; checked by reading it back."""
        node = self.resolve(target, app, timeout)
        words = self.describe(node)
        if "Value" in node.interfaces and "EditableText" not in node.interfaces:
            try:
                value = float(text)
            except ValueError:
                raise AgentError(f"{words} takes a number, not {text!r}") from None
            self.tree.set_value(node, value)
            return self._done(f"set {words} to {self.tree.value(node):g}", target=str(target))
        if "EditableText" not in node.interfaces:
            inner = [n for n in node.walk() if "EditableText" in n.interfaces and "showing" in n.states]
            if len(inner) != 1:
                raise AgentError(f"{words} is not a text field")
            node = inner[0]
        self.tree.focus(node)
        self.tree.set_text(node, text)
        if not wait_for(lambda: self.tree.text(node) == text, 2, 0.05):
            raise AgentError(f"{words} now holds {self.tree.text(node)!r}, not {text!r}")
        return self._done(f"filled {words}", target=str(target))

    def open(self, *argv, wait=True, timeout=20):
        """Start an app and, unless told not to, wait for its window."""
        before = {w["id"] for w in self.session.state()["windows"]}
        pid = self.session.launch(list(argv))
        if not wait:
            return self._done(f"started {argv[0]} (pid {pid})")
        window = wait_for(lambda: next((w for w in self.windows() if w["id"] not in before), None),
                          timeout, 0.1)
        if window is None:
            tail = "\n".join(tail_lines(self.session.dir / "apps.log", 8))
            raise AgentError(f"{argv[0]} opened no window within {timeout:g} s:\n{tail}")

        def readable():
            places = self.surfaces(self.tree.read(), self.session.state()).values()
            return any(place[2:] == ("window", window["id"]) for place in places)

        # The window maps before its widgets are on the bus. An app that never
        # publishes any is still usable by coordinates.
        wait_for(readable, 3, 0.15)
        return self._done(f"started {argv[0]}: window {window['id']} {window['app_id']}")

    # -- waiting and evidence -------------------------------------------------

    def wait(self, target, gone=False, app=None, timeout=TIMEOUT):
        role, _, name = str(target).rpartition(":")

        def there():
            return bool(self.find(role or None, name, app))

        if not wait_for(lambda: there() != gone, timeout, 0.15):
            raise AgentError(f"{target!r} is {'still' if gone else 'not'} on screen after {timeout:g} s")
        return f"{target} is {'gone' if gone else 'on screen'}"

    def screenshot(self, path=None, target=None, app=None):
        """The whole screen as PNG, or a node's rectangle with some margin."""
        path = Path(path) if path else self.session.dir / "screenshots" / f"{time.time_ns() // 10**6}.png"
        path.parent.mkdir(parents=True, exist_ok=True)
        area = []
        if target:
            node = self.resolve(target, app)
            point = self.point(node)
            if not point:
                raise AgentError(f"{self.describe(node)} is not fully visible")
            half = [length / 2 + 12 for length in self.pixels(*node.extents[2:])]
            left, top = (max(0, int(point[i] - half[i])) for i in (0, 1))
            right, bottom = (min(self.session.size[i], int(point[i] + half[i])) for i in (0, 1))
            area = ["-a", f"{left},{top},{right - left},{bottom - top}"]
        result = self.session.run(["scrot", "-o", *area, str(path)])
        if result.returncode or not path.exists():
            raise AgentError(f"screenshot failed: {result.stderr.strip()}")
        return path

    def logs(self, lines=60, problems=False, source="session"):
        name = {"session": "session.log", "apps": "apps.log", "keeper": "keeper.log"}[source]
        if not problems:
            return "\n".join(tail_lines(self.session.dir / name, lines))
        found = [f"{log}: {line}" for log in ("session.log", "apps.log")
                 for line in tail_lines(self.session.dir / log, 100000) if PROBLEM.search(line) and not HARMLESS.search(line)]
        return "\n".join(found[-lines:]) or "no crashes, panics or criticals logged"

    # -- Playwright's names ---------------------------------------------------

    def get_by_role(self, role, name=None, app=None):
        return Locator(self, role, name, app)

    def get_by_text(self, text, app=None):
        return Locator(self, None, text, app)


class Locator:
    """A lazily evaluated target, resolved again for every action."""

    def __init__(self, desktop, role, name, app):
        self.desktop, self.role, self.name, self.app = desktop, role, name, app

    @property
    def target(self):
        return f"{self.role}:{self.name or ''}" if self.role else self.name

    def click(self, **options):
        return self.desktop.click(self.target, app=self.app, **options)

    def hover(self, **options):
        return self.desktop.hover(self.target, app=self.app, **options)

    def fill(self, text, **options):
        return self.desktop.fill(self.target, text, app=self.app, **options)

    def wait_for(self, state="visible", timeout=TIMEOUT):
        return self.desktop.wait(self.target, state == "hidden", self.app, timeout)

    def screenshot(self, path=None):
        return self.desktop.screenshot(path, self.target, self.app)

    def count(self):
        return len(self.desktop.find(self.role, self.name, self.app))

    def is_visible(self):
        return self.count() > 0

    def text(self):
        return self.desktop.tree.text(self.desktop.resolve(self.target, self.app))

    def states(self):
        return set(self.desktop.resolve(self.target, self.app).states)
