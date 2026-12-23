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
import json
import math
import os
import time

from vm_desktop_gates import GateError, Gates, inside, work_area
from vm_shell_gates import find_nodes, node_point
from vm_strip_acceptance import exposed_point

GATES = ("V-WINDOW-MENU", "V-X11-INPUT-FOCUS", "V-X11-ICONIC", "V-X11-RESTART", "V-WORKSPACES-FIXED",
         "V-MODAL-DIM", "V-A11Y-DWELL")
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
# The shell's pie timer (POINTER_A11Y_NAMESPACE) and GNOME's dwell-click menu.
PIE_NAMESPACE = "tuna-pointer-a11y"
CLICK_TYPES = ("Single Click", "Double Click", "Drag", "Secondary Click")
DWELL_THRESHOLD = 10
PRIMARY_BUTTON, SECONDARY_BUTTON = 1, 3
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
    """All seven gates; each records pass or fail on its own. The X11 gates
    share one client, so a failed start fails all three. Raises only when
    fixture cleanup is unconfirmed, which would leave the lifecycle's own
    window baseline changed."""
    gates = WmGates(qmp, agent, out, record, read_ppm)
    setup_error = None
    try:
        gates.gate("V-WINDOW-MENU", gates.window_menu)
        gates.gate("V-X11-INPUT-FOCUS", gates.x11_focus)
        gates.gate("V-X11-ICONIC", gates.x11_iconic)
        gates.gate("V-X11-RESTART", gates.x11_restart)
        gates.gate("V-WORKSPACES-FIXED", gates.workspaces_fixed)
        gates.gate("V-MODAL-DIM", gates.modal_dim)
        gates.gate("V-A11Y-DWELL", gates.a11y_dwell)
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
