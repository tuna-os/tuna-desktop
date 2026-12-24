"""Installed window-manager gates on the marlin-vm lifecycle boot.

The installed-image proof of the parts of ledger rows that the desktop gates
(scripts/lib/vm_desktop_gates.py) leave nested-only:

  V-WINDOW-MENU      P-WM-05  GNOME 51's window menu on a header-bar right
                              click (G-WINDOW-MENU): its rows in GNOME's order,
                              Always on Top keeps the window above, Maximize
                              fills the work area and the menu then offers
                              Restore with Always on Top greyed out, Hide
                              minimizes and the overview brings it back,
                              Close ends the app
  V-X11-INPUT-FOCUS  P-SY-04  the X server's input focus is the focused X11
                              window (G-X11-INPUT-FOCUS, Mutter's
                              meta_x11_display_set_input_focus), so a real key
                              reaches it with the pointer elsewhere
  V-X11-ICONIC       P-SY-04  a minimized X11 window is WM_STATE IconicState
                              with _NET_WM_STATE_HIDDEN, by Super+H, the window
                              menu's Hide and its own WM_CHANGE_STATE; the
                              overview and Alt+Tab make it NormalState without
                              (G-X11-ICONIC)
  V-X11-RESTART      P-SY-04  Xwayland's loss removes its windows, keeps every
                              native window, restarts a new server on the same
                              display (and its XIM helper), which takes a new
                              client (G-X11-RESTART)
  V-WORKSPACES-FIXED P-WM-08  GNOME Settings' Multitasking keys on the
                              installed session (G-WS-FIXED): a fixed
                              num-workspaces keeps that many workspaces,
                              shrinking it moves the window on a removed one
                              to the new last, dynamic-workspaces on again
                              is read live; the user's own values return
  V-WM-KEYS          P-WM-09  GNOME's window keys on the installed session
                              (G-WM-KEYS-NUMBERED, G-WM-KEYS-PARITY), with 12
                              fixed workspaces: six chords do nothing until
                              they are bound, then move-to-workspace-3,
                              switch-to-workspace-3 and -12, toggle-above,
                              toggle-on-all-workspaces and show-desktop act,
                              the last three undone by a second press; the
                              user's own values return
  V-MODAL-DIM        P-AN-06  the image's attach-modal-dialogs key reaches the
                              compositor live: a GTK modal dialog dims its
                              parent's pixels to 88/127, key off restores them
                              with the dialog still open, key on dims them
                              again, closing it restores them; the user's own
                              value returns
  V-A11Y-DWELL       P-A11Y-07  hover click from the image's own settings: a
                              resting pointer clicks a GTK client once under
                              GNOME's pie timer (G-A11Y-DWELL); real clicks
                              pick Secondary Click in the top bar's chooser
                              and the next dwell alone makes it
                              (G-A11Y-DWELL-CHOOSER); gesture mode shows the
                              crosshair while it reads a direction and clicks
                              nothing without one; the user's own values
                              return
  V-FOCUS-MODES      P-WM-09  GNOME's focus-mode from the image's own settings:
                              in click mode hovering a window changes nothing;
                              sloppy focuses the window the pointer enters
                              without raising it and keeps it over the desktop
                              (G-FOCUS-SLOPPY); auto-raise raises it after
                              auto-raise-delay (G-FOCUS-AUTORAISE); mouse also
                              lets go of it over the desktop (G-FOCUS-MOUSE);
                              the user's own values return
  V-FOCUS-CLICK      P-WM-09  raise-on-click false focuses a clicked window
                              where it is, true raises it
                              (G-FOCUS-RAISE-ON-CLICK); with
                              mouse-button-modifier <Alt> a Super+drag leaves
                              the window alone and an Alt+drag moves it
                              (G-FOCUS-MODIFIER); the user's own values return
  V-FOCUS-X11        P-WM-09  the same on two XWayland windows, the clicked one
                              also the X server's input focus; with
                              resize-with-right-button an Alt+right-drag
                              resizes from the pressed corner and opens no
                              window menu, without it the drag opens the menu
                              and resizes nothing (G-FOCUS-MODIFIER); the
                              user's own values return
  V-X11-CLEANUP      P-SY-04  recorded at the lifecycle's Log Out (V-LOGOUT):
                              the X socket and display lock the session owned
                              while it ran are gone once it ended
                              (G-X11-CLEANUP)

The guest probe packaging/marlin/vm-lane/tuna-vm-wm-gates (wm-* actions
through tuna-vm-lifecycle) runs a plain Xlib window as the session user and
reads the X server's focus and window properties, the compositor's state
snapshot and the shell's AT-SPI tree; the GTK windows are the desktop gates'
fixtures. Every pointer move, click and key is a QMP input event on the
VM's own tablet and keyboard; the guest never synthesizes input.
"""
import importlib.machinery
import importlib.util
import json
import math
import os
import time

from vm_desktop_gates import GateError, Gates, empty_workspace, inside, work_area
from vm_shell_gates import find_nodes, node_point
from vm_strip_acceptance import exposed_point

# The nested focus-policy proof's targeting: which window is under a point.
_POINTS_LOADER = importlib.machinery.SourceFileLoader(
    "tuna_focus_points", os.path.join(os.path.dirname(__file__), "tuna-focus-points.py"))
_POINTS = importlib.util.module_from_spec(importlib.util.spec_from_loader(_POINTS_LOADER.name, _POINTS_LOADER))
_POINTS_LOADER.exec_module(_POINTS)

GATES = ("V-WINDOW-MENU", "V-X11-INPUT-FOCUS", "V-X11-ICONIC", "V-X11-RESTART", "V-WORKSPACES-FIXED",
         "V-WM-KEYS", "V-MODAL-DIM", "V-A11Y-DWELL", "V-FOCUS-MODES", "V-FOCUS-CLICK", "V-FOCUS-X11")
CLEANUP_GATE = "V-X11-CLEANUP"
MENU_NAMESPACE = "tuna-window-menu"
# The menu's own AT-SPI toplevel (crates/shell-gtk/src/window_menu.rs), as
# GNOME's window menu is its own BoxPointer actor (windowMenu.js). Only rows
# inside it count: in marlin-vm run 46218930518 an updater's critical banner
# showed its own Close, and a whole-tree count saw two separate Close rows.
MENU_FRAME = "Window Menu"
# GNOME 51 windowMenu.js, top to bottom, for a window that is not on every
# workspace (the Move to Workspace rows depend on the workspace layout).
MENU_ORDER = ("Take Screenshot", "Hide", "Maximize", "Move", "Resize", "Always on Top",
              "Always on Visible Workspace", "Close")
# The modal-parent fixture's body, and what GNOME 51 multiplies it by behind an
# attached modal dialog (DIM_MULTIPLIER, crates/compositor/src/modal_dim.rs).
MODAL_PARENT_COLOR = (200, 160, 120)
DIM = 88 / 127
PIXEL_TOLERANCE = 3
# The keys V-WM-KEYS binds, each to Super and this F key, which neither GNOME
# 51 nor Dakota grabs. The shell regrabs once per change and in order, so the
# last one bound, a switch that is safe to press again, shows all are.
WM_KEYS = {"move-to-workspace-3": "f3", "switch-to-workspace-3": "f4", "toggle-above": "f5",
           "toggle-on-all-workspaces": "f6", "show-desktop": "f7", "switch-to-workspace-12": "f8"}
WM_KEYS_WORKSPACES = 12
# The shell's pie timer (POINTER_A11Y_NAMESPACE) and GNOME's dwell-click menu.
PIE_NAMESPACE = "tuna-pointer-a11y"
CLICK_TYPES = ("Single Click", "Double Click", "Drag", "Secondary Click")
DWELL_THRESHOLD = 10
PRIMARY_BUTTON, SECONDARY_BUTTON = 1, 3
# The focus gates' two plain floating windows: the guest action that starts
# one, its roles, and the actions that retire what earlier gates left of them
# (a role starts only once). Native GTK windows, and XWayland ones.
NATIVE_WINDOWS = ("gates-start", ("modal-parent", "launched"), ("gates-stop",))
X11_WINDOWS = ("wm-x11-start", ("first", "again"), ("gates-stop", "wm-stop"))
# What every focus gate starts from: GNOME 51's defaults, whatever the user's
# own values are.
FOCUS_BASELINE = {"focus-mode": "click", "auto-raise": "false", "auto-raise-delay": "500", "raise-on-click": "true",
                  "mouse-button-modifier": "<Super>", "resize-with-right-button": "false"}
# The snapshot's focus_policy field for each key, and its value there
# (MOD_LOGO and MOD_ALT, crates/shell-control-schema).
FOCUS_FIELDS = {
    "focus-mode": ("focus_mode", str), "auto-raise": ("auto_raise", lambda value: value == "true"),
    "auto-raise-delay": ("auto_raise_delay_ms", int),
    "raise-on-click": ("raise_on_click", lambda value: value == "true"),
    "mouse-button-modifier": ("modifier", {"<Super>": 64, "<Alt>": 8}.__getitem__),
    "resize-with-right-button": ("resize_with_right_button", lambda value: value == "true"),
}
AUTO_RAISE_MS = 600
# As the nested gate allows. The clock starts before the pointer is sent, and
# the raise is seen after it happened, so a correct raise is never this early.
AUTO_RAISE_MARGIN_MS = 100
# Mutter's sticky focus after an activation ends once the pointer travelled
# this far (STICKY_UNSTICK_DISTANCE, crates/compositor/src/focus_policy.rs).
STICKY_DISTANCE = 50
# How far V-FOCUS-X11 drags the bottom-right corner outwards.
RESIZE_OFFSET = (60, 40)
# The tablet's 0..32767 axes round each end of a drag to within a pixel.
DRAG_TOLERANCE = 2
X_FOCUS_NAMES = {0: "None", 1: "PointerRoot"}


# ---- observations (scripts/tests/test_vm_wm_gates.py) ----------------------

def contains(outer, inner):
    ox, oy, ow, oh = outer
    ix, iy, iw, ih = inner
    return ox <= ix and oy <= iy and ix + iw <= ox + ow and iy + ih <= oy + oh


def menu_layer(scene):
    """The shell's window-menu overlay: one layer, the whole output."""
    rects = [layer["rect"] for layer in scene.get("layers") or [] if layer.get("namespace") == MENU_NAMESPACE]
    return rects[0] if len(rects) == 1 else None


def menu_open(scene):
    return any(layer.get("namespace") == MENU_NAMESPACE for layer in scene.get("layers") or [])


def menu_rows(observed):
    """Showing rows by label, inside the menu's own toplevel only. GTK
    exposes a row as its button and the label inside it under one name;
    those nest and count as one row, its extents and sensitivity the
    outermost's (GTK marks only the button itself disabled). Two showing
    rows of one label that don't nest are refused."""
    menu = [n for n in observed.get("nodes") or [] if n.get("toplevel") == MENU_FRAME]
    rows = {}
    for name in {n.get("name") for n in menu}:
        nodes = [n for n in menu if n.get("name") == name and n.get("showing")
                 and len(n.get("extents") or ()) == 4 and n["extents"][2] > 0 and n["extents"][3] > 0]
        if not nodes:
            continue
        outer = max(nodes, key=lambda n: n["extents"][2] * n["extents"][3])
        if not all(contains(outer["extents"], n["extents"]) for n in nodes):
            raise GateError(f"two separate showing {name!r} rows")
        rows[name] = {"rect": outer["extents"], "sensitive": bool(outer.get("sensitive"))}
    return rows


def menu_problems(rows, maximized):
    """GNOME 51's rows for a normal window, in order; Maximize becomes
    Restore on a maximized window, whose Always on Top is greyed out."""
    order = [("Restore" if maximized else "Maximize") if name == "Maximize" else name for name in MENU_ORDER]
    problems = []
    missing = [name for name in order if name not in rows]
    if missing:
        problems.append(f"the window menu lacks {missing}; it shows {sorted(rows)}")
    other = "Maximize" if maximized else "Restore"
    if other in rows:
        problems.append(f"a {'maximized' if maximized else 'normal'} window's menu offers {other}")
    shown = [name for name in order if name in rows]
    if [rows[name]["rect"][1] for name in shown] != sorted(rows[name]["rect"][1] for name in shown):
        problems.append(f"rows are not in GNOME's order: {sorted(shown, key=lambda n: rows[n]['rect'][1])}")
    above = rows.get("Always on Top")
    if above is not None and above["sensitive"] == maximized:
        problems.append(f"Always on Top is {'sensitive' if above['sensitive'] else 'greyed out'} "
                        f"on a {'maximized' if maximized else 'normal'} window")
    for name in shown:
        if name != "Always on Top" and not rows[name]["sensitive"]:
            problems.append(f"{name} is greyed out")
    return problems


def menu_point(rows, layer, name):
    """A row's centre on screen: the overlay's origin plus the row's
    window-relative extents."""
    row = rows.get(name)
    if row is None or not row["sensitive"]:
        raise GateError(f"the window menu has no sensitive {name!r} row")
    x, y, w, h = row["rect"]
    point = (layer[0] + x + w // 2, layer[1] + y + h // 2)
    if not inside(point, layer):
        raise GateError(f"{name!r} at {point} is outside the menu overlay {layer}")
    return point


def x_focus_problems(read, xid):
    """The X server's input focus is the focused X11 window itself, not
    PointerRoot (keys to whatever X window is under the pointer) or None."""
    focus = read.get("focus")
    if focus != xid:
        return [f"X input focus is {X_FOCUS_NAMES.get(focus, focus)}, not the focused X11 window {xid}"]
    return []


def iconic_problems(read, iconic):
    """Mutter's meta_window_x11_set_wm_state and set_net_wm_state: a hidden
    window is IconicState with _NET_WM_STATE_HIDDEN, a shown one NormalState
    without."""
    wanted = "Iconic" if iconic else "Normal"
    hidden = "_NET_WM_STATE_HIDDEN" in (read.get("net_wm_state") or [])
    problems = []
    if read.get("wm_state") != wanted:
        problems.append(f"WM_STATE is {read.get('wm_state')}, not {wanted}State")
    if hidden != iconic:
        problems.append(f"_NET_WM_STATE {'lacks' if iconic else 'has'} _NET_WM_STATE_HIDDEN")
    return problems


def native_ids(scene):
    return sorted(w["id"] for w in scene.get("windows") or [] if w.get("x11_window_id") is None)


def restart_problems(before, after, xid):
    """G-X11-RESTART on the installed session: after the server's loss its
    window is gone, every native window keeps its ID, a new Xwayland (and a
    new XIM helper, when one ran) serves the same display."""
    problems = []
    old_server = before["xwayland"]
    if any(w.get("x11_window_id") == xid for w in after["scene"].get("windows") or []):
        problems.append("the lost server's X11 window is still in the window model")
    if after["scene"].get("x11_ready") is not True:
        problems.append("the compositor's X11 window manager is not ready again")
    if len(after["xwayland"]) != 1 or after["xwayland"] == old_server:
        problems.append(f"Xwayland {old_server} was not replaced by one new server: {after['xwayland']}")
    if native_ids(after["scene"]) != native_ids(before["scene"]):
        problems.append(f"native windows changed across the restart: {native_ids(before['scene'])} -> "
                        f"{native_ids(after['scene'])}")
    if after["scene"].get("x11_display") != before["scene"].get("x11_display"):
        problems.append(f"the X display moved from {before['scene'].get('x11_display')} to "
                        f"{after['scene'].get('x11_display')}")
    if before["xim"] and (not after["xim"] or set(after["xim"]) & set(before["xim"])):
        problems.append(f"the XIM helper {before['xim']} was not replaced: {after['xim']}")
    return problems


def window_of(scene, ident):
    rows = [w for w in scene.get("windows") or [] if w.get("id") == ident]
    return rows[0] if len(rows) == 1 else None


def drawn(scene, ident):
    """The window as drawn: in the model with its first buffer. The
    compositor lists a toplevel from its creation at a provisional 800x600,
    before any buffer, and places it at the client's own size on its first
    buffered commit, as Mutter does; only that placed rectangle was ever
    on screen (marlin-vm run 46216730804: [240, 116, 800, 600] with no
    buffer, then [360, 236, 560, 360])."""
    window = window_of(scene, ident)
    return window if window is not None and window.get("buffer_rect") else None


def parent_dim(scene, ident):
    """The compositor's modal-dim entry for window `ident`, None without one."""
    rows = [p for p in (scene.get("modal_dim") or {}).get("parents") or [] if p.get("parent") == ident]
    return rows[0] if len(rows) == 1 else None


def dimmed(scene, ident):
    """The dim is enabled, names `ident` as a dimmed parent, and has settled."""
    dim = scene.get("modal_dim") or {}
    return (dim.get("enabled") is True and dim.get("running") is False
            and (parent_dim(scene, ident) or {}).get("dimmed") is True)


def pixel(image, point):
    width, height, pixels = image
    x, y = point
    if not (0 <= x < width and 0 <= y < height):
        raise GateError(f"sample point {point} is outside the {width}x{height} frame")
    start = (y * width + x) * 3
    return tuple(pixels[start:start + 3])


def near(actual, expected):
    return all(abs(a - e) <= PIXEL_TOLERANCE for a, e in zip(actual, expected, strict=True))


def pointer_aids(scene):
    return (scene.get("input_aids") or {}).get("pointer") or {}


def pie_problems(scene):
    """The pie timer is one layer centred on where the dwell began: at most
    the threshold from the pointer, plus a pixel for rounding the position to
    the layer's margins (check_pie, scripts/lib/drm_dual.py)."""
    rects = [layer["rect"] for layer in scene.get("layers") or [] if layer.get("namespace") == PIE_NAMESPACE]
    if len(rects) != 1:
        return [f"{len(rects)} pie timer layers, not one"]
    pointer = scene.get("pointer_position")
    if not pointer:
        return ["no pointer position"]
    x, y, w, h = rects[0]
    if math.hypot(x + w / 2 - pointer[0], y + h / 2 - pointer[1]) > DWELL_THRESHOLD + 1:
        return [f"the pie timer at {rects[0]} is not centred on the pointer at {pointer}"]
    return []


def chooser_popups(scene):
    """The top bar's mapped popovers, in screen coordinates."""
    return [popup["rect"] for layer in scene.get("layers") or [] if layer.get("namespace") == "tuna-panel"
            for popup in layer.get("popups") or []]


def chooser_rows(nodes):
    """GNOME's four click types by name, or None until each shows as one
    allocated button."""
    rows = {}
    for name in CLICK_TYPES:
        found = [n["extents"] for n in find_nodes(nodes, name, roles=("push button",))]
        if len(found) != 1 or found[0][2] <= 0 or found[0][3] <= 0:
            return None
        rows[name] = found[0]
    return rows


def chooser_point(rows, popup, name):
    """A row's centre on screen. GTK reports the rows in the popover's own
    frame, so they are placed by the popup the compositor mapped: their block
    is centred in it (as G-A11Y-DWELL-CHOOSER does)."""
    top = min(y for _, y, _, _ in rows.values())
    bottom = max(y + h for _, y, _, h in rows.values())
    _, y, _, h = rows[name]
    point = (int(popup[0] + popup[2] / 2), int(popup[1] + popup[3] / 2 + y + h / 2 - (top + bottom) / 2))
    if not inside(point, popup):
        raise GateError(f"the {name!r} row at {point} is outside the chooser {popup}")
    return point


def own_point(scene, ident, third=None):
    """A point where window `ident` is the topmost thing, None without one;
    with `third` "br", one in its bottom-right third on both axes."""
    stack, layers = _POINTS.scene(scene)
    return next((_POINTS.visible_point(stack, layers, w, third) for w in stack if w["id"] == ident), None)


def desktop_point(scene, target):
    """The bare desktop point farthest from `target`, clear of every window by
    the nested proof's margin: going there and back ends sticky focus."""
    stack, layers = _POINTS.scene(scene)
    edge, step = _POINTS.EDGE, _POINTS.STEP
    left, top, width, height = work_area(scene)

    def bare(point):
        return all(_POINTS.topmost(stack, layers, point[0] + dx, point[1] + dy) is None
                   for dx in (-edge, 0, edge) for dy in (-edge, 0, edge))
    points = [(x, y) for y in range(top + edge, top + height - edge, step)
              for x in range(left + edge, left + width - edge, step) if bare((x, y))]
    found = max(points, key=lambda point: math.dist(point, target), default=None)
    if found is None or math.dist(found, target) <= STICKY_DISTANCE:
        raise GateError(f"no bare desktop point over {STICKY_DISTANCE} px from {list(target)}")
    return found


def toward_room(rect, area, offset):
    """`offset` with each axis turned to the side of `area` with more room."""
    room = [(area[axis] + area[axis + 2] - rect[axis] - rect[axis + 2], rect[axis] - area[axis]) for axis in (0, 1)]
    return tuple(step if after >= before else -step for step, (after, before) in zip(offset, room, strict=True))


def moved(rect, before, offset):
    """`rect` is `before` moved by `offset` within the tolerance, size kept."""
    return (rect[2:] == before[2:]
            and all(abs(rect[axis] - before[axis] - offset[axis]) <= DRAG_TOLERANCE for axis in (0, 1)))


def grown(rect, before, offset):
    """`rect` is `before` with its bottom-right corner dragged by `offset`
    and its top-left corner left where it was, within the tolerance."""
    return all(abs(rect[axis] - before[axis]) <= DRAG_TOLERANCE
               and abs(rect[axis + 2] - before[axis + 2] - offset[axis]) <= DRAG_TOLERANCE for axis in (0, 1))


def overlap(a, b):
    return all(a[axis] < b[axis] + b[axis + 2] and b[axis] < a[axis] + a[axis + 2] for axis in (0, 1))


def order_of(scene, idents):
    """`idents` as they are stacked, bottom to top."""
    return [i for i in scene.get("stacking") or [] if i in idents]


def cleanup_problems(during, after):
    """G-X11-CLEANUP on the installed session: while it ran, the session
    user owned an X socket and its display lock (the compositor reserves
    them at startup); once it ended, the session user owns none."""
    sockets = [p for p in during if p.startswith("/tmp/.X11-unix/X")]
    locks = {f"/tmp/.X{p.removeprefix('/tmp/.X11-unix/X')}-lock" for p in sockets}
    problems = []
    if not sockets or not locks <= set(during):
        problems.append(f"the running session did not own an X socket with its display lock: {during}")
    if after:
        problems.append(f"{after} survived the session's end")
    return problems


def record_x11_cleanup(agent, during, ended, record, evidence):
    """V-X11-CLEANUP, after the lifecycle's Log Out: `during` is the guest's
    wm-x11-sockets answer (or its error) from before it, `ended` whether
    V-LOGOUT saw the session end."""
    result = {"during": during, "ended": ended}
    try:
        if not ended:
            raise GateError("the session never ended")
        if "owned" not in during:
            raise GateError("the running session's X sockets were not read: "
                            f"{during.get('error') or during.get('gates_error')}")
        # The compositor removes them in its orderly shutdown, before it exits.
        deadline = time.monotonic() + 10
        while True:
            result["after"] = agent.run("wm-x11-sockets")["owned"]
            if not result["after"] or time.monotonic() >= deadline:
                break
            time.sleep(0.5)
        problems = cleanup_problems(during["owned"], result["after"])
        if problems:
            raise GateError("; ".join(problems))
        record(CLEANUP_GATE, True,
               f"the session's X socket and display lock {during['owned']} are gone once Log Out ended it "
               "(lifecycle/x11-cleanup.json)")
    except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
        result["error"] = f"{type(error).__name__}: {error}"
        record(CLEANUP_GATE, False, result["error"][:900])
    with open(os.path.join(evidence, "x11-cleanup.json"), "w") as stream:
        json.dump(result, stream, indent=2)


# ---- the gates on a live guest ---------------------------------------------

class WmGates(Gates):
    def __init__(self, qmp, agent, out, record, read_ppm):
        super().__init__(qmp, agent, out, record, read_ppm)
        self.evidence = os.path.join(out, "wm-gates")
        os.makedirs(self.evidence, exist_ok=True)

    def state(self, role=None):
        return self.guest("wm-state", self.key, *([role] if role else []))

    def wait_x11(self, role, predicate, timeout, message):
        return self.wait_on(lambda: self.state(role), predicate, timeout, message)

    def wait_on(self, observe, predicate, timeout, message):
        """Gates.wait over another observation than the gates' state."""
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            last = observe()
            if predicate(last):
                return last
            time.sleep(0.15)
        self.save(f"timeout-{len(self.log):03d}.json", {"message": message, "last": last})
        raise GateError(message)

    def open_menu(self, act, maximized):
        """Send `act` (a header-bar right click or Alt+Space), then the menu's
        showing rows with the overlay they are drawn on."""
        act()
        found = {}

        def shown(observed):
            rows = menu_rows(observed)
            if "Hide" in rows and "Close" in rows:
                found["rows"] = rows
                return True
            return False
        self.wait_on(lambda: self.guest("wm-menu", timeout=40), shown, 12, "the window menu never showed")
        layer = menu_layer(self.state()["scene"])
        if layer is None:
            raise GateError("the window menu's overlay layer is not mapped once")
        problems = menu_problems(found["rows"], maximized)
        if problems:
            raise GateError("; ".join(problems))
        return found["rows"], layer

    def choose(self, rows, layer, name):
        self.qmp.click(*menu_point(rows, layer, name))
        self.wait_on(lambda: self.guest("wm-menu", timeout=40), lambda o: "Hide" not in menu_rows(o), 10,
                     f"choosing {name!r} left the window menu showing")

    def pick_from_overview(self, ident):
        """Super, then a click on the window's preview, as G-WINDOW-MENU's
        and G-X11-ICONIC's pick does."""
        self.qmp.keys("meta_l")
        self.wait(lambda v: v["scene"]["overview_open"] and (v["scene"]["overview_progress"] or 0) >= 1
                  and any(p.get("id") == ident for p in v["scene"]["previews"] or []), 10,
                  "the overview never showed the window's preview")
        previews = [p for p in self.state()["scene"]["previews"] or [] if p.get("id") == ident]
        if len(previews) != 1:
            raise GateError("the window's preview is not one")
        x, y, w, h = previews[0]["rect"]
        self.qmp.click(x + w // 2, y + h // 2)
        return self.wait(lambda v: not v["scene"]["overview_open"] and v["scene"]["overview_progress"] == 0
                         and v["scene"]["focused"] == ident, 10,
                         "picking the preview did not close the overview onto the window")

    # ---- V-WINDOW-MENU --------------------------------------------------
    def window_menu(self):
        started = self.guest("gates-start", "main", self.key)
        ident = started["window"]["id"]
        value = self.wait(lambda v: v["scene"]["focused"] == ident and drawn(v["scene"], ident) is not None, 10,
                          "the GTK window never took focus with its first buffer drawn")
        original = drawn(value["scene"], ident)["rect"]
        area = work_area(value["scene"])

        def right_click():
            rect = window_of(self.state()["scene"], ident)["rect"]
            # The header bar's empty left end (decoration layout
            # ":minimize,maximize,close"), where G-WINDOW-MENU clicks.
            self.qmp.click(rect[0] + 60, rect[1] + 20, button="right")

        rows, layer = self.open_menu(right_click, maximized=False)
        self.save("window-menu-rows.json", {"rows": rows, "layer": layer})
        self.choose(rows, layer, "Always on Top")
        self.wait(lambda v: ident in (v["scene"]["above"] or []), 10, "Always on Top did not keep the window above")
        rows, layer = self.open_menu(right_click, maximized=False)
        self.choose(rows, layer, "Maximize")
        self.wait(lambda v: (window_of(v["scene"], ident) or {}).get("rect") == area, 10,
                  f"Maximize did not fill the work area {area}")
        rows, layer = self.open_menu(right_click, maximized=True)
        self.save("window-menu-maximized-rows.json", {"rows": rows, "layer": layer})
        self.choose(rows, layer, "Restore")
        self.wait(lambda v: (window_of(v["scene"], ident) or {}).get("rect") == original, 10,
                  f"Restore did not return the window to {original}")
        rows, layer = self.open_menu(right_click, maximized=False)
        self.choose(rows, layer, "Always on Top")
        self.wait(lambda v: ident not in (v["scene"]["above"] or []), 10,
                  "Always on Top chosen again did not release the window")
        rows, layer = self.open_menu(right_click, maximized=False)
        self.choose(rows, layer, "Hide")
        self.wait(lambda v: ident in (v["scene"]["minimized"] or []) and v["scene"]["focused"] != ident, 10,
                  "Hide did not take the window away")
        self.pick_from_overview(ident)
        self.wait(lambda v: ident not in (v["scene"]["minimized"] or []), 10,
                  "picking the hidden window did not bring it back")
        rows, layer = self.open_menu(right_click, maximized=False)
        self.choose(rows, layer, "Close")
        gone = self.wait(lambda v: window_of(v["scene"], ident) is None, 15, "Close did not close the window")
        fixture = self.guest("gates-state", self.key)["fixtures"].get("main") or {}
        if fixture.get("alive"):
            raise GateError("Close removed the window but the app kept running")
        self.save("window-menu.json", gone)
        return (f"a header-bar right click opens GNOME 51's window menu ({', '.join(MENU_ORDER)} in order); "
                f"Always on Top keeps the window above and releases it; Maximize fills the work area {area} and the "
                f"menu then offers Restore with Always on Top greyed out, Restore returns {original}; Hide minimizes "
                "and the overview brings it back; Close ends the app (wm-gates/window-menu*.json)")

    # ---- V-WORKSPACES-FIXED ---------------------------------------------
    def set_multitasking(self, **values):
        for name, value in values.items():
            self.guest("wm-multitasking", "set", name.replace("_", "-"), str(value).lower())

    def workspaces_fixed(self):
        """G-WS-FIXED on the installed session, the keys set as GNOME Settings'
        Multitasking page sets them (gsettings, as the session user)."""
        original = self.guest("wm-multitasking", "get")
        evidence = {"original": original}
        started = self.guest("gates-start", "bystander", self.key)
        ident = started["window"]["id"]
        try:
            self.wait(lambda v: v["scene"]["focused"] == ident, 10, "the GTK window never took focus")
            self.set_multitasking(num_workspaces=4, dynamic_workspaces=False)
            fixed = self.wait(lambda v: (v["scene"].get("multitasking") or {}).get("dynamic_workspaces") is False
                              and len(v["scene"].get("workspaces") or []) == 4, 10,
                              "dynamic-workspaces off did not keep 4 fixed workspaces")
            evidence["fixed_four"] = fixed["scene"]
            self.qmp.keys("meta_l", "shift", "end")
            self.wait(lambda v: not fixed_workspace_problems(v["scene"], ident, 4)
                      and v["scene"]["active_workspace"] == v["scene"]["workspaces"][3], 10,
                      "Super+Shift+End did not move the window to the 4th fixed workspace")
            self.set_multitasking(num_workspaces=2)
            shrunk = self.wait(lambda v: not fixed_workspace_problems(v["scene"], ident, 2), 10,
                               "shrinking num-workspaces did not move the window to the new last workspace")
            evidence["shrunk_two"] = shrunk["scene"]
            self.set_multitasking(dynamic_workspaces=True)
            dynamic = self.wait(lambda v: (v["scene"].get("multitasking") or {}).get("dynamic_workspaces") is True
                                and window_of(v["scene"], ident) is not None, 10,
                                "dynamic-workspaces on was not applied live")
            evidence["dynamic_again"] = dynamic["scene"]
            self.qmp.keys("meta_l", "shift", "home")
            self.wait(lambda v: window_of(v["scene"], ident)["workspace"] == v["scene"]["workspaces"][0]
                      and v["scene"]["active_workspace"] == v["scene"]["workspaces"][0], 10,
                      "Super+Shift+Home did not bring the window back to the first workspace")
        finally:
            for name, value in original.items():
                self.guest("wm-multitasking", "set", name, value)
            self.save("workspaces-fixed.json", evidence)
        return ("num-workspaces 4 with dynamic-workspaces off keeps four workspaces and Super+Shift+End moves the "
                "window to the 4th; num-workspaces 2 moves it to the new last; dynamic-workspaces on is applied "
                "live; the user's own values are restored (wm-gates/workspaces-fixed.json)")

    # ---- V-WM-KEYS ------------------------------------------------------
    def first_workspace(self):
        """Super+Home, unless the first workspace is the active one."""
        scene = self.state()["scene"]
        if scene["active_workspace"] != scene["workspaces"][0]:
            self.qmp.keys("meta_l", "home")
            self.wait(lambda v: v["scene"]["active_workspace"] == v["scene"]["workspaces"][0], 10,
                      "Super+Home did not reach the first workspace")
        self.popup_gone()

    def retire_fixtures(self, *actions):
        for action in actions:
            if self.guest(action, self.key, timeout=60).get("confirmed") is not True:
                raise GateError(f"{action}: the earlier gates' fixtures were not retired")

    def wm_keys(self):
        original = {"keybindings": self.guest("wm-keybindings", "get"),
                    "multitasking": self.guest("wm-multitasking", "get")}
        evidence = {"original": original, "chords": {name: f"<Super>{key.upper()}" for name, key in WM_KEYS.items()},
                    "steps": {}}
        try:
            # V-WORKSPACES-FIXED's bystander may still run, and a role starts
            # only once.
            self.retire_fixtures("gates-stop")
            self.first_workspace()
            self.wm_keys_body(evidence)
        finally:
            evidence["not_restored"] = (self.restore("wm-keybindings", original["keybindings"])
                                        + self.restore("wm-multitasking", original["multitasking"]))
            self.save("wm-keys.json", evidence)
            # The window goes with whatever a failed step left on it (above,
            # on all workspaces, hidden).
            self.unwind(lambda: self.retire_fixtures("gates-stop"), self.first_workspace)
        if evidence["not_restored"]:
            raise GateError(f"the user's own values were not restored: {evidence['not_restored']}")
        return (f"with {WM_KEYS_WORKSPACES} fixed workspaces, Super+F3 to F8 do nothing until they are bound; then "
                "move-to-workspace-3 takes the window to the 3rd workspace and follows it, switch-to-workspace-12 and "
                "switch-to-workspace-3 go to the 12th and the 3rd without it, toggle-above and "
                "toggle-on-all-workspaces turn on and off again, and show-desktop hides the window and brings it "
                "back; the user's own values are restored (wm-gates/wm-keys.json)")

    def wm_keys_body(self, evidence):
        ident = self.guest("gates-start", "bystander", self.key)["window"]["id"]
        self.wait(lambda v: v["scene"]["focused"] == ident and drawn(v["scene"], ident) is not None, 10,
                  "the GTK window never took focus with its first buffer drawn")
        self.set_multitasking(num_workspaces=WM_KEYS_WORKSPACES, dynamic_workspaces=False)
        self.wait(lambda v: (v["scene"].get("multitasking") or {}).get("dynamic_workspaces") is False
                  and len(v["scene"].get("workspaces") or []) == WM_KEYS_WORKSPACES, 10,
                  f"dynamic-workspaces off did not keep {WM_KEYS_WORKSPACES} fixed workspaces")

        def seen(scene):
            """What the six keys change, workspaces by their number from 1."""
            window, slots = window_of(scene, ident) or {}, scene["workspaces"]

            def number(workspace):
                return slots.index(workspace) + 1 if workspace in slots else None
            return {"active": number(scene["active_workspace"]), "window": number(window.get("workspace")),
                    "focused": scene["focused"] == ident, "above": ident in (scene["above"] or []),
                    "everywhere": window.get("on_all_workspaces") is True,
                    "hidden": ident in (scene["minimized"] or [])}

        def press(name):
            self.qmp.keys("meta_l", WM_KEYS[name])

        def expect(step, message, **changes):
            wanted = {**plain, **changes}
            try:
                self.wait(lambda v: seen(v["scene"]) == wanted, 10, message)
            except GateError:
                raise GateError(f"{message}: {seen(self.state()['scene'])}, not {wanted}") from None
            evidence["steps"][step] = wanted

        plain = {"active": 1, "window": 1, "focused": True, "above": False, "everywhere": False, "hidden": False}
        expect("start", "the window is not an ordinary focused one on the first workspace")
        for name in WM_KEYS:
            press(name)
            self.holds(lambda s: seen(s) == plain, f"Super+{WM_KEYS[name].upper()} acted before {name} was bound to it",
                       0.5)
        self.holds(lambda s: seen(s) == plain, "a chord acted late, before it was bound")
        evidence["steps"]["unbound"] = plain

        for name, key in WM_KEYS.items():
            self.guest("wm-keybindings", "set", name, f"['<Super>{key.upper()}']")

        def go_to_last():
            press("switch-to-workspace-12")
            return self.state()
        self.wait_on(go_to_last, lambda v: seen(v["scene"])["active"] == 12, 15,
                     "switch-to-workspace-12, once bound, never went to the 12th workspace")
        expect("switch-12", "switch-to-workspace-12 did not leave the window on the first workspace", active=12,
               focused=False)
        self.qmp.keys("meta_l", "home")
        expect("home", "Super+Home did not return to the window")

        plain = {**plain, "active": 3, "window": 3}
        press("move-to-workspace-3")
        expect("move-3", "move-to-workspace-3 did not take the window to the 3rd workspace and follow it")
        press("switch-to-workspace-12")
        expect("switch-12-again", "switch-to-workspace-12 did not go from the 3rd workspace to the 12th alone",
               active=12, focused=False)
        press("switch-to-workspace-3")
        expect("switch-3", "switch-to-workspace-3 did not go to the window on the 3rd workspace")
        for name, on in (("toggle-above", {"above": True}), ("toggle-on-all-workspaces", {"everywhere": True}),
                         ("show-desktop", {"hidden": True, "focused": False})):
            press(name)
            expect(f"{name}-on", f"{name} did not act on the window", **on)
            press(name)
            expect(f"{name}-off", f"{name} pressed again did not undo it")

    # ---- V-MODAL-DIM ----------------------------------------------------
    def wait_pixel(self, label, point, expected):
        """The pixel at `point` once a frame shows `expected`: the snapshot
        can name a state one frame before the output shows it."""
        seen = []

        def observe():
            seen.append(pixel(self.frame(f"modal-dim-{label}"), point))
            return seen[-1]
        try:
            return self.wait_on(observe, lambda actual: near(actual, expected), 10, label)
        except GateError:
            if not seen:
                raise
            raise GateError(f"{label}: the parent's pixel at {list(point)} is {seen[-1]}, "
                            f"not {tuple(round(c) for c in expected)}") from None

    def modal_dim(self):
        """attach-modal-dialogs on the installed session, set as the session
        user with a real GTK modal dialog open. The 500/250 ms fades are
        MP-DIALOG-DIM's and MD-DIM's, on the frozen clock."""
        original = self.guest("wm-attach-modal", "get")["attach-modal-dialogs"]
        evidence = {"original": original, "pixels": {}, "modal_dim": {}}

        def step(name, predicate, expected, message):
            value = self.wait(lambda v: predicate(v["scene"]), 10, message)
            evidence["modal_dim"][name] = value["scene"]["modal_dim"]
            evidence["pixels"][name] = self.wait_pixel(name, evidence["point"], expected)
            return value["scene"]
        try:
            self.guest("wm-attach-modal", "set", "true")
            ident = self.guest("gates-start", "modal-parent", self.key)["window"]["id"]
            value = self.wait(lambda v: v["scene"]["focused"] == ident and drawn(v["scene"], ident) is not None, 10,
                              "the parent window never took focus with its first buffer drawn")
            before = {w["id"] for w in value["scene"]["windows"]}
            rect = evidence["rect"] = drawn(value["scene"], ident)["rect"]
            # The body's bottom left, clear of its rounded corner, of the
            # centred dialog and, once moved away, of the pointer.
            point = evidence["point"] = (rect[0] + 24, rect[1] + rect[3] - 24)
            self.move(*exposed_point(work_area(value["scene"]), [rect]))
            step("before", lambda s: (s.get("modal_dim") or {}).get("enabled") is True and parent_dim(s, ident) is None,
                 MODAL_PARENT_COLOR, "attach-modal-dialogs on never reached the compositor")
            plain = evidence["pixels"]["before"]
            dark = [c * DIM for c in plain]
            if self.guest("wm-modal", self.key)["dialog_open"] is not True:
                raise GateError("the fixture did not open its dialog")
            opened = step("dialog", lambda s: dimmed(s, ident), dark, "the modal dialog did not dim its parent")
            dialogs = [w["rect"] for w in opened["windows"] if w["id"] not in before]
            evidence["dialogs"] = dialogs
            # 64 px around it for its shadow.
            if len(dialogs) != 1 or inside(point, [dialogs[0][0] - 64, dialogs[0][1] - 64,
                                                   dialogs[0][2] + 128, dialogs[0][3] + 128]):
                raise GateError(f"the sample point {point} is not clear of one dialog: {dialogs}")
            self.guest("wm-attach-modal", "set", "false")
            step("key-off", lambda s: (s.get("modal_dim") or {}).get("enabled") is False, plain,
                 "attach-modal-dialogs off was not applied live")
            self.guest("wm-attach-modal", "set", "true")
            step("key-on", lambda s: dimmed(s, ident), dark, "attach-modal-dialogs on again did not dim the parent")
            if self.guest("wm-modal", self.key)["dialog_open"] is not False:
                raise GateError("the fixture did not close its dialog")
            step("closed", lambda s: parent_dim(s, ident) is None and s["modal_dim"]["running"] is False, plain,
                 "closing the dialog left its parent dimmed")
        finally:
            self.save("modal-dim.json", evidence)
            self.guest("wm-attach-modal", "set", original)
        pixels = evidence["pixels"]
        return (f"with attach-modal-dialogs on, a GTK modal dialog dims its parent's pixel from {pixels['before']} to "
                f"{pixels['dialog']} (88/127); the key off restores {pixels['key-off']} with the dialog open, on again "
                f"dims it to {pixels['key-on']}, and closing the dialog restores {pixels['closed']}; the user's own "
                f"value {original} is restored (wm-gates/modal-dim.json)")

    # ---- V-A11Y-DWELL ---------------------------------------------------
    def set_dwell(self, **values):
        for name, value in values.items():
            self.guest("wm-dwell", "set", name.replace("_", "-"), value)

    def dwell_fixture(self):
        return self.guest("gates-state", self.key)["fixtures"]["launched"]

    def wait_press(self, before, button, message):
        """Exactly one more press on the fixture than `before`, of `button`."""
        after = self.wait_on(self.dwell_fixture, lambda f: f["releases"] > before["releases"], 10, message)
        if after["presses"] != before["presses"] + 1 or after["last_button"] != button:
            raise GateError(f"{message}: presses went from {before['presses']} to {after['presses']}, "
                            f"the last with button {after['last_button']}, not one with {button}")
        return after

    def settled(self, read, message):
        """`read`'s value once two reads in a row agree on one (not None): the
        shell is still laying out while a control appears."""
        last = [None]

        def same(value):
            agreed = value is not None and value == last[0]
            last[0] = value
            return agreed
        return self.wait_on(read, same, 10, message)

    def choose_secondary(self, evidence):
        """Real clicks open the top bar's chooser and pick Secondary Click."""
        def button():
            observed = self.guest("gates-a11y", "Top Bar", timeout=60)
            if not find_nodes(observed["nodes"], "Dwell Click", "Top Bar"):
                return None
            return node_point(observed["nodes"], "Dwell Click", observed["scene"], "Top Bar")

        def chooser():
            observed = self.guest("gates-a11y", timeout=60)
            rows, popups = chooser_rows(observed["nodes"]), chooser_popups(observed["scene"])
            return (rows, popups[0]) if rows and len(popups) == 1 else None
        evidence["button"] = self.settled(button, "window mode showed no Dwell Click button in the top bar")
        self.qmp.click(*evidence["button"])
        try:
            rows, popup = self.settled(chooser, "clicking Dwell Click did not open a chooser of GNOME's four "
                                                "click types")
            evidence["rows"], evidence["popup"] = rows, popup
            self.qmp.click(*chooser_point(rows, popup, "Secondary Click"))
            self.wait(lambda v: pointer_aids(v["scene"]).get("click_type") == "secondary"
                      and not chooser_popups(v["scene"]), 10,
                      "clicking Secondary Click did not pick it and close the chooser")
        except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError):
            self.qmp.keys("esc")  # an open chooser would hold the next gate's input
            raise

    def restore_dwell(self, original):
        """Hover click off first, then every value the user had, each tried
        whatever the others did. Returns what could not be put back."""
        problems = []
        rest = [(name, value) for name, value in original.items() if name != "dwell-click-enabled"]
        for name, value in [("dwell-click-enabled", "false"), *rest,
                            ("dwell-click-enabled", original["dwell-click-enabled"])]:
            try:
                self.guest("wm-dwell", "set", name, value)
            except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
                problems.append(f"{name} {value}: {error}")
        return problems

    def a11y_dwell(self):
        # `launched`: the free fixture role that is a plain floating window.
        ident = self.guest("gates-start", "launched", self.key)["window"]["id"]
        value = self.wait(lambda v: v["scene"]["focused"] == ident and drawn(v["scene"], ident) is not None, 10,
                          "the GTK window never took focus with its first buffer drawn")
        x, y, w, h = drawn(value["scene"], ident)["rect"]
        on = (x + w // 2, y + h // 2)
        off = exposed_point(work_area(value["scene"]), [[x, y, w, h]])
        original = self.guest("wm-dwell", "get")
        evidence = {"original": original, "on": on, "off": off}

        def aids(predicate, message):
            return self.wait(lambda v: predicate(pointer_aids(v["scene"])), 10, message)["scene"]
        try:
            # A dwell starts on motion only: off the window first, then onto it.
            self.move(*off)
            self.set_dwell(dwell_time="2.0", dwell_mode="window", dwell_threshold=str(DWELL_THRESHOLD),
                           dwell_click_enabled="true")
            before = aids(lambda a: a.get("dwell_click") is True and a.get("dwell_ms") == 2000
                          and a.get("dwell_gesture") is False, "hover click's settings never reached the compositor")
            clicks, fixture = pointer_aids(before)["dwell_clicks"], self.dwell_fixture()
            self.move(*on)
            evidence["pie"] = self.wait(lambda v: pointer_aids(v["scene"]).get("dwelling") is True
                                        and not pie_problems(v["scene"]), 10,
                                        "no pie timer centred on the pointer showed while it dwelled")["scene"]
            fixture = self.wait_press(fixture, PRIMARY_BUTTON, "resting the pointer did not make one primary click")
            aids(lambda a: a.get("dwell_clicks") == clicks + 1, "the compositor did not count one hover click")
            self.wait(lambda v: all(layer.get("namespace") != PIE_NAMESPACE for layer in v["scene"]["layers"]), 10,
                      "the pie timer stayed after the click")
            time.sleep(2.5)  # over one more dwell-time, the pointer still
            still = evidence["still"] = self.state()["scene"]
            if (pointer_aids(still)["dwell_clicks"] != clicks + 1
                    or self.dwell_fixture()["presses"] != fixture["presses"]):
                raise GateError("a pointer left still clicked more than once")

            # A minute's dwell: none runs out while the chooser is read.
            self.set_dwell(dwell_time="60.0")
            aids(lambda a: a.get("dwell_ms") == 60000, "dwell-time 60 never reached the compositor")
            self.choose_secondary(evidence.setdefault("chooser", {}))
            self.set_dwell(dwell_time="2.0")
            aids(lambda a: a.get("dwell_ms") == 2000 and a.get("click_type") == "secondary",
                 "the shorter dwell-time did not reach the compositor, or the choice was lost")
            self.move(*on)
            fixture = self.wait_press(fixture, SECONDARY_BUTTON,
                                      "the dwell after picking Secondary Click did not make one")
            evidence["secondary"] = aids(lambda a: a.get("click_type") == "primary"
                                         and a.get("dwell_clicks") == clicks + 2,
                                         "the choice did not return to a single click once used")

            self.set_dwell(dwell_mode="gesture")
            aids(lambda a: a.get("dwell_gesture") is True, "dwell-mode gesture never reached the compositor")
            self.move(*off)
            self.move(*on)

            def crosshair(scene):
                cursor = scene.get("cursor") or {}
                return (cursor.get("name"), cursor.get("source")) == ("crosshair", "gesture")
            evidence["gesture"] = self.wait(lambda v: pointer_aids(v["scene"]).get("gesture") is True
                                            and crosshair(v["scene"]), 10,
                                            "the dwell opened no gesture under GNOME's crosshair")["scene"]
            ended = evidence["gesture_ended"] = self.wait(
                lambda v: pointer_aids(v["scene"]).get("gesture") is False
                and (v["scene"].get("cursor") or {}).get("source") != "gesture", 10,
                "the crosshair stayed after the gesture")["scene"]
            if (pointer_aids(ended)["dwell_clicks"] != clicks + 2
                    or self.dwell_fixture()["presses"] != fixture["presses"]):
                raise GateError("a gesture without a direction clicked")
        finally:
            evidence["not_restored"] = self.restore_dwell(original)
            self.save("a11y-dwell.json", evidence)
        if evidence["not_restored"]:
            raise GateError(f"the user's own values were not restored: {evidence['not_restored']}")
        return (f"a pointer resting at {list(on)} clicks the GTK window once after 2 s under GNOME's pie timer and not "
                "again; real clicks pick Secondary Click in the top bar's chooser, the next dwell makes it and the "
                "choice returns to a single click; gesture mode shows the crosshair and clicks nothing without a "
                "direction; the user's own values are restored (wm-gates/a11y-dwell.json)")

    # ---- V-FOCUS-MODES, V-FOCUS-CLICK, V-FOCUS-X11 ----------------------
    def button(self, down, button="left"):
        self.qmp.cmd("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": button}}])
        time.sleep(0.1)

    def hold(self, qcode, down):
        self.qmp.cmd("input-send-event", events=[
            {"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": qcode}}}])
        time.sleep(0.1)

    def held_drag(self, qcode, start, offset, steps=6, button="left"):
        """Drag `button` from `start` by `offset` with `qcode` held; the button
        and the key are both released whatever failed."""
        try:
            self.move(*start)
            self.hold(qcode, True)
            self.button(True, button)
            for step in range(1, steps + 1):
                self.move(start[0] + offset[0] * step / steps, start[1] + offset[1] * step / steps)
        finally:
            self.unwind(lambda: self.button(False, button), lambda: self.hold(qcode, False))

    def set_focus_policy(self, values):
        """Set the keys, then wait for the compositor to report every one."""
        for name, value in values.items():
            self.guest("wm-focus-policy", "set", name, value)
        wanted = {FOCUS_FIELDS[name][0]: FOCUS_FIELDS[name][1](value) for name, value in values.items()}
        return self.wait(lambda v: wanted.items() <= (v["scene"].get("focus_policy") or {}).items(), 10,
                         f"{values} never reached the compositor")["scene"]

    def restore(self, action, original):
        """Every value the user had, set through the guest's `action` and read
        back, each tried whatever the others did. Returns what is not back."""
        problems = []
        for name, value in original.items():
            try:
                self.guest(action, "set", name, value)
            except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
                problems.append(f"{name} {value}: {error}")
        try:
            now = self.guest(action, "get")
            problems += [f"{name} is {now.get(name)}, not {value}" for name, value in original.items()
                         if now.get(name) != value]
        except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
            problems.append(f"the restored values were not read: {error}")
        return problems

    def holds(self, predicate, message, seconds=1):
        """`predicate` is true of every observation for `seconds`."""
        deadline = time.monotonic() + seconds
        while True:
            value = self.state()
            if not predicate(value["scene"]):
                self.save(f"changed-{len(self.log):03d}.json", {"message": message, "last": value})
                raise GateError(message)
            if time.monotonic() >= deadline:
                return value["scene"]
            time.sleep(0.15)

    def point_on(self, ident, third=None):
        scene = self.state()["scene"]
        point = own_point(scene, ident, third)
        if point is None:
            raise GateError(f"window {ident} has no exposed point{f' in its {third} third' if third else ''}: "
                            f"{window_of(scene, ident)}")
        return scene, point

    def enter(self, ident):
        """Move onto window `ident` from the bare desktop, farther away than
        sticky focus lasts. Returns the time just before it was entered."""
        scene, point = self.point_on(ident)
        self.move(*desktop_point(scene, point))
        entered = time.monotonic()
        self.move(*point)
        return entered

    def leave(self, ident):
        """Move from window `ident` to the bare desktop."""
        self.move(*desktop_point(*self.point_on(ident)))

    def focus_windows(self, evidence, windows):
        """Two overlapping floating `windows`, the lower with an exposed point,
        on the workspace now active; returns them bottom to top."""
        start, roles, _ = windows
        idents, fixtures = [], evidence.setdefault("fixtures", {})
        for role in roles:
            started = self.guest(start, role, self.key)
            ident = started["window"]["id"]
            idents.append(ident)
            fixtures[ident] = {"role": role, "xid": started["fixture"].get("xid")}
            self.wait(lambda v, ident=ident: v["scene"]["focused"] == ident and drawn(v["scene"], ident) is not None,
                      10, f"the {role} window never took focus with its first buffer drawn")

        # An X11 window's frame may come after it mapped, and grows it.
        def rects():
            seen = self.state()["scene"]
            shown = [drawn(seen, ident) for ident in idents]
            return [window["rect"] for window in shown] if all(shown) else None
        self.settled(rects, "the two windows never settled where they are")
        scene = self.state()["scene"]
        order = order_of(scene, idents)
        if len(order) != 2:
            raise GateError(f"the windows {idents} are not both stacked: {scene['stacking']}")
        low, top = (window_of(scene, ident)["rect"] for ident in order)
        evidence["windows"] = {"order": order, "rects": [low, top]}
        if own_point(scene, order[0]) is None or not overlap(low, top):
            # Same size, centred on each other (or side by side): Super+drag the
            # upper one until the lower shows beside it.
            aside = toward_room(low, work_area(scene), (160, 80))
            offset = [low[axis] + aside[axis] - top[axis] for axis in (0, 1)]
            self.held_drag("meta_l", self.point_on(order[1])[1], offset)
            scene = self.wait(lambda v: moved(window_of(v["scene"], order[1])["rect"], top, offset), 10,
                              f"Super+drag did not move the upper window by {offset}")["scene"]
            evidence["arranged"] = {"offset": offset, "rect": window_of(scene, order[1])["rect"]}
        self.wait(lambda v: v["scene"]["focused"] == order[1] and order_of(v["scene"], order) == order, 10,
                  "the upper window is not the focused one")
        return order

    def with_focus_policy(self, name, body, windows=NATIVE_WINDOWS):
        """Run body(evidence, lower, upper) with two fresh `windows` on an empty
        workspace from GNOME's default focus policy, then put the user's own
        values back."""
        original = self.guest("wm-focus-policy", "get")
        evidence, home = {"original": original, "steps": {}}, None
        try:
            # Earlier gates' fixtures may still run, one of them maximized, and
            # a role starts only once: retire them all.
            self.retire_fixtures(*windows[2])
            self.set_focus_policy(FOCUS_BASELINE)
            scene = self.state()["scene"]
            home = scene["active_workspace"]
            self.to_workspace(empty_workspace(scene))
            detail = body(evidence, *self.focus_windows(evidence, windows))
        finally:
            evidence["not_restored"] = self.restore("wm-focus-policy", original)
            self.save(name, evidence)
            if home is not None:
                self.unwind(lambda: self.to_workspace(home))
        if evidence["not_restored"]:
            raise GateError(f"the user's own values were not restored: {evidence['not_restored']}")
        return f"{detail}; the user's own values are restored (wm-gates/{name})"

    def focus_modes(self):
        return self.with_focus_policy("focus-modes.json", self.focus_modes_body)

    def focus_modes_body(self, evidence, low, top):
        steps = evidence["steps"]

        def keep(step, scene):
            steps[step] = {key: scene.get(key) for key in ("focused", "stacking", "pointer_position", "focus_policy")}

        def is_at(focused, order):
            return lambda scene: scene["focused"] == focused and order_of(scene, order) == order

        def focuses(ident, message):
            self.wait(lambda v: v["scene"]["focused"] == ident, 10, message)
        self.enter(low)
        keep("click-hover", self.holds(is_at(top, [low, top]),
                                       "in click mode hovering the lower window changed focus or stacking"))

        self.set_focus_policy({"focus-mode": "sloppy"})
        self.enter(low)
        focuses(low, "sloppy focus did not focus the window the pointer entered")
        keep("sloppy-entered", self.holds(is_at(low, [low, top]), "sloppy focus raised the entered window or lost it"))
        self.leave(low)
        keep("sloppy-desktop", self.holds(is_at(low, [low, top]), "sloppy focus did not keep focus over the desktop"))

        # Back onto the upper window, so that the lower one is entered again.
        self.enter(top)
        focuses(top, "sloppy focus did not return to the upper window")
        self.set_focus_policy({"auto-raise-delay": str(AUTO_RAISE_MS), "auto-raise": "true"})
        entered = self.enter(low)
        raised = self.wait(lambda v: is_at(low, [top, low])(v["scene"]), 10,
                           "the entered window was not raised after auto-raise-delay")["scene"]
        elapsed = evidence["auto_raise_ms"] = round((time.monotonic() - entered) * 1000)
        keep("auto-raised", raised)
        if elapsed < AUTO_RAISE_MS - AUTO_RAISE_MARGIN_MS:
            raise GateError(f"raised within {elapsed} ms, before the {AUTO_RAISE_MS} ms auto-raise-delay")

        # The windows have changed places: `top` is now the lower one.
        self.set_focus_policy({"auto-raise": "false", "focus-mode": "mouse"})
        self.enter(top)
        focuses(top, "mouse focus did not focus the window the pointer entered")
        keep("mouse-entered", self.holds(is_at(top, [top, low]), "mouse focus raised the entered window or lost it"))
        self.leave(top)
        focuses(None, "mouse focus kept focus over the desktop")
        keep("mouse-desktop", self.holds(is_at(None, [top, low]), "focus came back over the bare desktop"))
        return ("in click mode hovering the lower window changes neither focus nor stacking; sloppy focuses it without "
                "raising it and keeps it focused over the desktop; auto-raise raises the entered window "
                f"({elapsed} ms seen for a {AUTO_RAISE_MS} ms delay); mouse focuses the entered window and drops focus "
                "over the desktop")

    def focus_click(self):
        return self.with_focus_policy("focus-click.json", self.focus_click_body)

    def focus_click_body(self, evidence, low, top):
        steps = evidence["steps"]
        self.set_focus_policy({"raise-on-click": "false"})
        self.qmp.click(*self.point_on(low)[1])
        self.wait(lambda v: v["scene"]["focused"] == low, 10, "the click did not focus the lower window")
        scene = self.holds(lambda s: s["focused"] == low and order_of(s, (low, top)) == [low, top],
                           "raise-on-click false still raised the clicked window, or it lost focus")
        steps["clicked-beneath"] = {"focused": scene["focused"], "stacking": scene["stacking"]}
        self.set_focus_policy({"raise-on-click": "true"})
        self.qmp.click(*self.point_on(low)[1])
        scene = self.wait(lambda v: v["scene"]["focused"] == low and order_of(v["scene"], (low, top)) == [top, low], 10,
                          "with raise-on-click true the click did not raise the window")["scene"]
        steps["clicked-raised"] = {"focused": scene["focused"], "stacking": scene["stacking"]}

        self.set_focus_policy({"mouse-button-modifier": "<Alt>"})
        scene, start = self.point_on(low)
        rect = window_of(scene, low)["rect"]
        offset = toward_room(rect, work_area(scene), (80, 50))
        self.held_drag("meta_l", start, offset)
        self.holds(lambda s: window_of(s, low)["rect"] == rect and not s["overview_open"],
                   "with mouse-button-modifier <Alt>, Super+drag still moved the window or opened the overview")
        self.held_drag("alt", start, offset)
        dragged = self.wait(lambda v: moved(window_of(v["scene"], low)["rect"], rect, offset), 10,
                            f"Alt+drag did not move the window by {list(offset)}")["scene"]
        steps["dragged"] = {"offset": offset, "before": rect, "after": window_of(dragged, low)["rect"]}
        return ("raise-on-click false focuses a clicked window beneath the other, true raises it; with "
                f"mouse-button-modifier <Alt>, Super+drag leaves the window at {rect} and Alt+drag by {list(offset)} "
                f"moves it to {steps['dragged']['after']} (within {DRAG_TOLERANCE} px)")

    def focus_x11(self):
        return self.with_focus_policy("focus-x11.json", self.focus_x11_body, X11_WINDOWS)

    def focus_x11_body(self, evidence, low, top):
        steps, fixtures = evidence["steps"], evidence["fixtures"]
        scene = self.state()["scene"]
        for ident, fixture in fixtures.items():
            shown = window_of(scene, ident).get("x11_window_id")
            if not fixture["xid"] or shown != fixture["xid"]:
                raise GateError(f"window {ident} is X11 window {shown}, not the {fixture['role']} fixture's "
                                f"{fixture['xid']}")
        role, xid = fixtures[low]["role"], fixtures[low]["xid"]

        def rect_of(scene):
            return window_of(scene, low)["rect"]
        self.set_focus_policy({"raise-on-click": "false"})
        self.qmp.click(*self.point_on(low)[1])
        clicked = self.wait_x11(role, lambda v: v["scene"]["focused"] == low and not x_focus_problems(v["x11"], xid),
                                10, "the click did not give the lower X11 window model and X input focus")
        scene = self.holds(lambda s: s["focused"] == low and order_of(s, (low, top)) == [low, top],
                           "raise-on-click false still raised the clicked X11 window, or it lost focus")
        steps["clicked-beneath"] = {"focused": low, "stacking": scene["stacking"], "x11": clicked["x11"]}
        self.set_focus_policy({"raise-on-click": "true"})
        self.qmp.click(*self.point_on(low)[1])
        scene = self.wait(lambda v: v["scene"]["focused"] == low and order_of(v["scene"], (low, top)) == [top, low], 10,
                          "with raise-on-click true the click did not raise the X11 window")["scene"]
        steps["clicked-raised"] = {"focused": low, "stacking": scene["stacking"]}

        self.set_focus_policy({"mouse-button-modifier": "<Alt>"})
        scene, start = self.point_on(low)
        rect = rect_of(scene)
        offset = toward_room(rect, work_area(scene), (80, 50))
        self.held_drag("meta_l", start, offset)
        self.holds(lambda s: rect_of(s) == rect and not s["overview_open"],
                   "with mouse-button-modifier <Alt>, Super+drag still moved the X11 window or opened the overview")
        self.held_drag("alt", start, offset)
        dragged = rect_of(self.wait(lambda v: moved(rect_of(v["scene"]), rect, offset), 10,
                                    f"Alt+drag did not move the X11 window by {list(offset)}")["scene"])
        steps["dragged"] = {"offset": offset, "before": rect, "after": dragged}
        try:
            grew, kept = self.right_button_drags(low, steps)
        except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError):
            self.unwind(lambda: self.qmp.keys("esc"))  # an open menu would hold the next gate's input
            raise
        return (f"on two XWayland windows, raise-on-click false focuses the clicked one beneath the other, the X "
                f"server's input focus on it ({xid}), and true raises it; with mouse-button-modifier <Alt>, Super+drag "
                f"leaves it at {rect} and Alt+drag by {list(offset)} moves it to {dragged}; with "
                f"resize-with-right-button, Alt+right-drag from its bottom-right corner resizes it to {grew} and opens "
                f"no window menu, without it the drag opens the menu and leaves {kept} (within {DRAG_TOLERANCE} px)")

    def right_button_drags(self, ident, steps):
        """The same modifier+right-drag in window `ident`'s bottom-right corner
        with resize-with-right-button on, then off. The Alt+drag before it
        went toward the roomier sides, which leaves the corner more room than
        RESIZE_OFFSET. Returns the two rectangles."""
        def rect_of(scene):
            return window_of(scene, ident)["rect"]
        self.set_focus_policy({"resize-with-right-button": "true"})
        scene, corner = self.point_on(ident, "br")
        before = rect_of(scene)
        self.held_drag("alt", corner, RESIZE_OFFSET, button="right")
        self.wait(lambda v: grown(rect_of(v["scene"]), before, RESIZE_OFFSET), 10,
                  f"with resize-with-right-button, Alt+right-drag did not resize the window by {list(RESIZE_OFFSET)} "
                  "from its corner")
        grew = rect_of(self.holds(lambda s: grown(rect_of(s), before, RESIZE_OFFSET) and not menu_open(s),
                                  "the right-button resize opened a window menu, or did not last"))
        steps["resized"] = {"offset": RESIZE_OFFSET, "before": before, "after": grew}

        self.set_focus_policy({"resize-with-right-button": "false"})
        scene, corner = self.point_on(ident, "br")
        before = rect_of(scene)
        rows, _ = self.open_menu(lambda: self.held_drag("alt", corner, RESIZE_OFFSET, button="right"), maximized=False)
        self.holds(lambda s: rect_of(s) == before,
                   "without resize-with-right-button, Alt+right-drag still resized or moved the window")
        self.qmp.keys("esc")
        closed = self.wait(lambda v: not menu_open(v["scene"]), 10, "Escape did not close the window menu")["scene"]
        steps["menu"] = {"rows": sorted(rows), "before": before, "after": rect_of(closed)}
        if rect_of(closed) != before:
            raise GateError(f"the window went from {before} to {rect_of(closed)} under its menu")
        return grew, before

    # ---- V-X11-INPUT-FOCUS ----------------------------------------------
    def x11_focus(self):
        started = self.guest("wm-x11-start", "first", self.key)
        xid, ident, rect = started["fixture"]["xid"], started["window"]["id"], started["window"]["rect"]
        value = self.wait_x11("first", lambda v: v["scene"]["focused"] == ident and not x_focus_problems(v["x11"], xid),
                              10, "the mapped X11 window never took model and X input focus")
        # Off the X11 window, on the desktop: with PointerRoot focus the key
        # would go to whatever X window lies under the pointer, here none.
        away = exposed_point(work_area(value["scene"]), [rect])
        self.move(*away)
        keys = value["fixtures"]["first"]["keys"]
        self.qmp.keys("x")
        typed = self.wait_x11("first", lambda v: v["fixtures"]["first"]["keys"] > keys, 10,
                              "a real key never reached the focused X11 window with the pointer away from it")
        problems = x_focus_problems(typed["x11"], xid)
        if problems:
            raise GateError("; ".join(problems))
        self.save("x11-focus.json", typed)
        return (f"the X server's input focus is the focused X11 window {xid}, and a real key reaches it with the "
                f"pointer at {list(away)}, off it (wm-gates/x11-focus.json)")

    # ---- V-X11-ICONIC ---------------------------------------------------
    def x11_iconic(self):
        value = self.state("first")
        xid = value["fixtures"]["first"]["xid"]
        windows = [w for w in value["scene"]["windows"] or [] if w.get("x11_window_id") == xid]
        if len(windows) != 1:
            raise GateError("the X11 window is not in the window model once")
        ident = windows[0]["id"]
        steps = {}

        def expect(step, iconic, extra, message):
            try:
                seen = self.wait_x11("first", lambda v: extra(v) and not iconic_problems(v["x11"], iconic), 10,
                                     message)
            except GateError:
                raise GateError(f"{message}: {'; '.join(iconic_problems(self.state('first')['x11'], iconic))}")
            steps[step] = seen["x11"]

        hidden = lambda v: ident in (v["scene"]["minimized"] or [])
        shown = lambda v: ident not in (v["scene"]["minimized"] or [])
        expect("mapped", False, shown, "the mapped X11 window is not NormalState")
        self.qmp.keys("meta_l", "h")
        expect("super-h", True, hidden, "Super+H did not make the X11 window IconicState")
        self.pick_from_overview(ident)
        expect("overview", False, shown, "the overview's restore left the X11 window iconic")
        rows, layer = self.open_menu(lambda: self.qmp.keys("alt", "spc"), maximized=False)
        self.choose(rows, layer, "Hide")
        expect("window-menu", True, hidden, "the window menu's Hide did not make the X11 window IconicState")
        self.qmp.keys("alt", "tab")
        expect("alt-tab", False, lambda v: shown(v) and v["scene"]["focused"] == ident,
               "Alt+Tab's restore left the X11 window iconic")
        sent = self.guest("wm-x11-iconify", "first", self.key)
        if not sent.get("sent"):
            raise GateError("XIconifyWindow did not send WM_CHANGE_STATE")
        expect("wm-change-state", True, hidden, "the client's own WM_CHANGE_STATE did not make it IconicState")
        self.pick_from_overview(ident)
        expect("restored", False, shown, "restoring the iconified X11 window left it iconic")
        self.save("x11-iconic.json", steps)
        return ("Super+H, the window menu's Hide and the client's own WM_CHANGE_STATE make an X11 window "
                "WM_STATE IconicState with _NET_WM_STATE_HIDDEN; the overview and Alt+Tab make it NormalState "
                "without (wm-gates/x11-iconic.json)")

    # ---- V-X11-RESTART --------------------------------------------------
    def x11_restart(self):
        before = self.state()
        first = before["fixtures"].get("first")
        if not first or not first["alive"] or len(before["xwayland"]) != 1:
            raise GateError(f"no running X11 client on one Xwayland: {before['xwayland']}")
        xid = first["xid"]
        killed = self.guest("wm-x11-kill-server")
        if [killed["killed"]] != before["xwayland"]:
            raise GateError(f"the probe stopped Xwayland {killed['killed']}, not {before['xwayland']}")
        after = self.wait(lambda v: not restart_problems(before, v, xid)
                          and not (v["fixtures"].get("first") or {}).get("alive"), 20,
                          "Xwayland's loss did not end in a restarted server with native windows intact")
        again = self.guest("wm-x11-start", "again", self.key)
        new_ident = again["window"]["id"]
        if again["fixture"]["display"] != before["scene"]["x11_display"]:
            raise GateError("the new client did not connect on the reserved display")
        # As G-X11-RESTART: the reconnected client maps and takes focus.
        reconnected = self.wait(lambda v: v["scene"]["focused"] == new_ident and v["scene"]["x11_ready"]
                                and v["xwayland"] == after["xwayland"], 10,
                                "a new X11 client on the restarted server never took focus")
        self.save("x11-restart.json", {"before": before, "killed": killed, "after": after,
                                       "reconnected": reconnected})
        return (f"Xwayland {killed['killed']}'s loss removes its window and keeps native windows "
                f"{native_ids(before['scene'])}; a new server {after['xwayland']} on "
                f"{before['scene']['x11_display']} takes a new client, which gets focus "
                "(wm-gates/x11-restart.json)")


def fixed_workspace_problems(scene, ident, count):
    """What differs from `count` fixed workspaces with window `ident` on the
    last one, as the compositor snapshot reports it; empty when it matches."""
    problems = []
    workspaces = scene.get("workspaces") or []
    if len(workspaces) != count:
        problems.append(f"{len(workspaces)} workspaces, not {count}")
        return problems
    window = window_of(scene, ident)
    if window is None:
        problems.append("the window is gone")
    elif window.get("workspace") != workspaces[-1]:
        problems.append(f"the window is on workspace {window.get('workspace')}, not the last, {workspaces[-1]}")
    return problems


def run(qmp, agent, out, record, read_ppm):
    """Every gate in GATES; each records pass or fail on its own. The three
    V-X11-* gates share one client, so a failed start fails them all. Raises
    only when fixture cleanup is unconfirmed, which would leave the
    lifecycle's own window baseline changed."""
    gates = WmGates(qmp, agent, out, record, read_ppm)
    setup_error = None
    try:
        gates.gate("V-WINDOW-MENU", gates.window_menu)
        gates.gate("V-X11-INPUT-FOCUS", gates.x11_focus)
        gates.gate("V-X11-ICONIC", gates.x11_iconic)
        gates.gate("V-X11-RESTART", gates.x11_restart)
        gates.gate("V-WORKSPACES-FIXED", gates.workspaces_fixed)
        gates.gate("V-WM-KEYS", gates.wm_keys)
        gates.gate("V-MODAL-DIM", gates.modal_dim)
        gates.gate("V-A11Y-DWELL", gates.a11y_dwell)
        gates.gate("V-FOCUS-MODES", gates.focus_modes)
        gates.gate("V-FOCUS-CLICK", gates.focus_click)
        gates.gate("V-FOCUS-X11", gates.focus_x11)
    except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
        setup_error = f"{type(error).__name__}: {error}"
    finally:
        cleanup_error = None
        for action in ("wm-stop", "gates-stop"):
            try:
                stopped = gates.guest(action, gates.key, timeout=60)
                if stopped.get("confirmed") is not True:
                    raise GateError(f"{action}: fixture cleanup unconfirmed")
            except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
                cleanup_error = cleanup_error or f"{type(error).__name__}: {error}"
        gates.save("steps.json", gates.log)
    for name in GATES:
        if name not in gates.recorded:
            record(name, False, f"not reached: {setup_error or cleanup_error}"[:900])
    if cleanup_error:
        raise RuntimeError(f"window-manager gate fixtures not retired: {cleanup_error}")
