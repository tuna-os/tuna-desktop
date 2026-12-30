"""The session's UI tree, read from the AT-SPI bus in pipelined batches.

Every GTK 4, GTK 3, Qt and Chromium app publishes this tree for screen
readers; the shell does too. A node is named by its bus name and object
path, so a reference stays good across processes for as long as the widget
lives.
"""
from .errors import AgentError

SHELL_APPS = ("tuna-shell", "runa-tuna")


def is_app(name, app):
    """`app` names part of an accessible app's name; "shell" is either shell."""
    return app.lower() in name.lower() or app == "shell" and name.startswith(SHELL_APPS)


A = "org.a11y.atspi."
ROOT_BUS, ROOT_PATH = "org.a11y.atspi.Registry", "/org/a11y/atspi/accessible/root"
STATES = {1: "active", 4: "checked", 7: "editable", 8: "enabled", 9: "expandable", 10: "expanded",
          11: "focusable", 12: "focused", 16: "modal", 20: "pressed", 23: "selected",
          24: "sensitive", 25: "showing", 30: "visible", 41: "checkable"}
MAX_NODES = 20000
MAX_DEPTH = 80
# Slack beyond this is alignment, not padding (see Node.offset_range).
MAX_PADDING = 32


def role_name(number):
    """What libatspi calls a role; 'unknown' without its introspection data."""
    try:
        import gi
        gi.require_version("Atspi", "2.0")
        from gi.repository import Atspi
        return Atspi.role_get_name(Atspi.Role(number))
    except (ImportError, ValueError):
        return "unknown"


class Node:
    __slots__ = ("bus", "path", "parent", "children", "role", "name", "id", "description", "states",
                 "extents", "interfaces", "depth", "app")

    def __init__(self, bus, path, parent):
        self.bus, self.path, self.parent = bus, path, parent
        self.depth = parent.depth + 1 if parent else 0
        self.children, self.states, self.interfaces = [], set(), set()
        self.role = self.name = self.id = self.description = ""
        self.extents = None
        self.app = None

    @property
    def key(self):
        return self.bus, self.path

    def walk(self):
        stack = [self]
        while stack:
            node = stack.pop()
            yield node
            stack.extend(reversed(node.children))

    def ancestors(self):
        node = self.parent
        while node is not None:
            yield node
            node = node.parent

    @property
    def toplevel(self):
        """The window this node is in: the application's child."""
        node = self
        while node.parent is not None and node.parent.role != "application":
            node = node.parent
        return node if node.parent is not None else None

    def offset_range(self):
        """How far off the reported position may be: (x0, x1), (y0, y1) to add.

        GTK (4.22) adds up border boxes measured from content boxes, so
        each ancestor's CSS padding is missing from the sum, and a stack
        page repeats its child's offset. The padding is not published; the
        room an ancestor leaves its children bounds it.
        """
        low, high = [0, 0], [0, 0]
        for box in self.ancestors():
            if box.role == "application" or box.extents is None:
                break
            kids = [c for c in box.children if c.extents and c.extents[2] > 0 and c.extents[3] > 0]
            if box.role == "tab panel" and len(kids) == 1 and box.parent and box.parent.extents \
                    and kids[0].extents[2:] == box.extents[2:]:
                for axis in (0, 1):
                    repeated = kids[0].extents[axis] - box.extents[axis]
                    low[axis] -= repeated
                    high[axis] -= repeated
                continue
            for axis in (0, 1):
                if not kids:
                    continue
                end = max(c.extents[axis] + c.extents[axis + 2] for c in kids)
                slack = box.extents[axis] + box.extents[axis + 2] - end
                if 0 < slack <= 2 * MAX_PADDING:
                    high[axis] += (slack + 1) // 2
        return (low[0], high[0]), (low[1], high[1])


class Tree:
    def __init__(self, session):
        try:
            from gi.repository import Gio, GLib
        except ImportError:
            raise AgentError("python3-gobject is not installed for this Python") from None
        self.Gio, self.GLib = Gio, GLib
        flags = Gio.DBusConnectionFlags
        try:
            self.bus = Gio.DBusConnection.new_for_address_sync(
                session.env["AT_SPI_BUS_ADDRESS"],
                flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION, None, None)
        except GLib.Error as error:
            raise AgentError(f"the accessibility bus does not answer: {error.message}") from None

    def call(self, node, interface, method, args=None, timeout=3000):
        try:
            return self.bus.call_sync(node.bus, node.path, interface, method, args, None,
                                      self.Gio.DBusCallFlags.NO_AUTO_START, timeout, None).unpack()
        except self.GLib.Error as error:
            raise AgentError(f"{node.role or 'node'} {node.name!r}: {method}: "
                             f"{error.message}") from None

    def batch(self, calls, timeout=3000):
        """Send every (node, interface, method, args) at once; None where one failed."""
        results = [None] * len(calls)
        waiting = [len(calls)]

        def done(bus, reply, index):
            try:
                results[index] = bus.call_finish(reply).unpack()
            except self.GLib.Error:
                pass  # the widget went away, or lacks the interface
            waiting[0] -= 1

        for index, (node, interface, method, args) in enumerate(calls):
            self.bus.call(node.bus, node.path, interface, method, args, None,
                          self.Gio.DBusCallFlags.NO_AUTO_START, timeout, None, done, index)
        context = self.GLib.MainContext.default()
        while waiting[0]:
            context.iteration(True)
        return results

    def read(self, only=None):
        """The whole tree. Hidden subtrees are listed but not entered."""
        V = self.GLib.Variant
        root = Node(ROOT_BUS, ROOT_PATH, None)
        level, count = [root], 0
        props = "org.freedesktop.DBus.Properties"
        while level:
            calls = []
            for node in level:
                calls += [(node, A + "Accessible", "GetRoleName", None),
                          (node, props, "GetAll", V("(s)", (A + "Accessible",))),
                          (node, A + "Accessible", "GetState", None),
                          (node, A + "Component", "GetExtents", V("(u)", (1,))),
                          (node, A + "Accessible", "GetInterfaces", None),
                          (node, A + "Accessible", "GetChildren", None)]
            replies = self.batch(calls)
            # AccessKit (Rune, Bevy, egui) answers GetRole but not GetRoleName.
            nameless = [i for i in range(len(level)) if not replies[i * 6]]
            numbers = self.batch([(level[i], A + "Accessible", "GetRole", None) for i in nameless])
            for i, number in zip(nameless, numbers):
                if number:
                    replies[i * 6] = (role_name(number[0]),)
            below = []
            for index, node in enumerate(level):
                role, values, state, extents, interfaces, children = replies[index * 6:index * 6 + 6]
                values = values[0] if values else {}
                node.role = role[0] if role else "unknown"
                # GTK 4.14 gives an application's windows its own role.
                if node.role == "application" and node.depth > 1:
                    node.role = "window"
                node.name = values.get("Name", "") or ""
                # Set by the program and never translated; Rune's is the element's key.
                node.id = values.get("AccessibleId", "") or ""
                node.description = values.get("Description", "") or ""
                if state and len(state[0]) == 2:
                    bits = state[0][0] | state[0][1] << 32
                    node.states = {name for bit, name in STATES.items() if bits >> bit & 1}
                node.extents = tuple(extents[0]) if extents else None
                node.interfaces = {i.rsplit(".", 1)[-1] for i in interfaces[0]} if interfaces else set()
                node.app = node if node.role == "application" else node.parent and node.parent.app
                if node.role == "application" and only and not is_app(node.name, only):
                    continue
                if node.depth >= 2 and "showing" not in node.states or node.depth > MAX_DEPTH:
                    continue
                for bus, path in children[0] if children else ():
                    count += 1
                    if path.endswith("/null") or count > MAX_NODES:
                        continue
                    child = Node(bus, path, node)
                    node.children.append(child)
                    below.append(child)
            level = below
        return root

    def text(self, node):
        length = self.call(node, "org.freedesktop.DBus.Properties", "Get",
                           self.GLib.Variant("(ss)", (A + "Text", "CharacterCount")))[0]
        return self.call(node, A + "Text", "GetText", self.GLib.Variant("(ii)", (0, length)))[0]

    def set_text(self, node, text):
        return self.call(node, A + "EditableText", "SetTextContents",
                         self.GLib.Variant("(s)", (text,)))[0]

    def set_value(self, node, value):
        self.call(node, "org.freedesktop.DBus.Properties", "Set",
                  self.GLib.Variant("(ssv)", (A + "Value", "CurrentValue",
                                              self.GLib.Variant("d", value))))

    def value(self, node):
        return self.call(node, "org.freedesktop.DBus.Properties", "Get",
                         self.GLib.Variant("(ss)", (A + "Value", "CurrentValue")))[0]

    def actions(self, node):
        try:
            return self.call(node, "org.freedesktop.DBus.Properties", "Get",
                             self.GLib.Variant("(ss)", (A + "Action", "NActions")))[0]
        except AgentError:
            return 0

    def activate(self, node):
        return bool(self.call(node, A + "Action", "DoAction", self.GLib.Variant("(i)", (0,)))[0])

    def focus(self, node):
        """Ask for focus; some widgets (GtkTextView) do not offer it."""
        try:
            return bool(self.call(node, A + "Component", "GrabFocus")[0])
        except AgentError:
            return False

    def pid(self, bus):
        try:
            return self.bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                                      "org.freedesktop.DBus", "GetConnectionUnixProcessID",
                                      self.GLib.Variant("(s)", (bus,)), None, 0, 2000,
                                      None).unpack()[0]
        except self.GLib.Error:
            return None
