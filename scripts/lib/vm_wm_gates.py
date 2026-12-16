"""Installed window-manager gates on the marlin-vm lifecycle boot.

The installed-image proof of the parts of two `pass (nested)` rows that the
desktop gates (scripts/lib/vm_desktop_gates.py) leave nested-only:

  V-WINDOW-MENU      P-WM-05  GNOME 51's window menu on a header-bar right
                              click (G-WINDOW-MENU): its rows in GNOME's order,
                              Always on Top keeps the window above, Maximize
                              fills the work area and the menu then offers
                              Restore with Always on Top greyed out, Hide
                              minimizes and the overview brings it back,
                              Close ends the app
  V-X11-CLIPBOARD    P-SY-04  X11 <-> Wayland clipboard copy and paste between
                              real GTK 4 clients (GDK_BACKEND=x11 and wayland)
                              via Gdk.Clipboard on real QMP key presses
  V-X11-INPUT-FOCUS  P-SY-04  the X server's input focus is the focused X11
                              window (G-X11-INPUT-FOCUS, Mutter's
                              meta_x11_display_set_input_focus), so a real key
                              reaches it with the pointer elsewhere
  V-X11-RESIZE       P-SY-04  dragging a framed X11 window's invisible border
                              resizes both frame and X11 client geometry, and
                              client XResizeWindow (ConfigureRequest) returns it
  V-X11-DIALOGS      P-SY-04  an X11 transient dialog (WM_TRANSIENT_FOR) maps
                              centered above its parent, takes focus and keys,
                              stays above on parent click, and returns focus on
                              close
  V-X11-CAPTURE      P-SY-04  Window Menu -> Take Screenshot (ScreenshotWindow)
                              captures the focused X11 window's dimensions and
                              client-painted pixels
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
  V-X11-CLEANUP      P-SY-04  recorded at the lifecycle's Log Out (V-LOGOUT):
                              the X socket and display lock the session owned
                              while it ran are gone once it ended
                              (G-X11-CLEANUP)

The guest probe packaging/marlin/vm-lane/tuna-vm-wm-gates (wm-* actions
through tuna-vm-lifecycle) runs a plain Xlib window as the session user and
reads the X server's focus and window properties, the compositor's state
snapshot and the shell's AT-SPI tree; the GTK window is the desktop gates'
main fixture. Every pointer move, click and key is a QMP input event on the
VM's own tablet and keyboard; the guest never synthesizes input.
"""
import json
import os
import time

from vm_desktop_gates import GateError, Gates, HEIGHT, WIDTH, inside, work_area
from vm_strip_acceptance import exposed_point

GATES = ("V-WINDOW-MENU", "V-X11-CLIPBOARD", "V-X11-INPUT-FOCUS", "V-X11-RESIZE",
         "V-X11-DIALOGS", "V-X11-CAPTURE", "V-X11-ICONIC", "V-X11-RESTART", "V-WORKSPACES-FIXED")
CLEANUP_GATE = "V-X11-CLEANUP"
X11_COLOR = (40, 100, 160)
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


def x11_clipboard_problems(x11_to_wl, wl_to_x11, expected_x11, expected_wl):
    problems = []
    if x11_to_wl != expected_x11:
        problems.append(f"X11 -> Wayland clipboard pasted {x11_to_wl!r}, wanted {expected_x11!r}")
    if wl_to_x11 != expected_wl:
        problems.append(f"Wayland -> X11 clipboard pasted {wl_to_x11!r}, wanted {expected_wl!r}")
    return problems


def x11_resize_problems(before_rect, after_rect, before_x11, after_x11, delta):
    problems = []
    dx, dy = delta
    if after_rect[2] != before_rect[2] + dx or after_rect[3] != before_rect[3] + dy:
        problems.append(f"frame rect {before_rect[2:]} -> {after_rect[2:]}, expected delta {delta}")
    if after_x11.get("width") != before_x11.get("width", 0) + dx or after_x11.get("height") != before_x11.get("height", 0) + dy:
        problems.append(f"X11 client geometry {(before_x11.get('width'), before_x11.get('height'))} -> "
                        f"{(after_x11.get('width'), after_x11.get('height'))}, expected delta {delta}")
    return problems


def x11_dialog_problems(scene, parent_win, dialog_win, dialog_x11):
    problems = []
    pid, did = parent_win["id"], dialog_win["id"]
    if dialog_win.get("parent_window_id") != pid:
        problems.append(f"dialog parent_window_id is {dialog_win.get('parent_window_id')}, not {pid}")
    stacking = scene.get("stacking") or []
    if pid not in stacking or did not in stacking:
        problems.append(f"parent {pid} or dialog {did} missing from stacking {stacking}")
    elif stacking.index(did) <= stacking.index(pid):
        problems.append(f"dialog {did} is not stacked above parent {pid}: {stacking}")
    px, py, pw, ph = parent_win["rect"]
    dx, dy, dw, dh = dialog_win["rect"]
    cx_p, cy_p = px + pw / 2.0, py + ph / 2.0
    cx_d, cy_d = dx + dw / 2.0, dy + dh / 2.0
    if abs(cx_d - cx_p) > 4 or abs(cy_d - cy_p) > 4:
        problems.append(f"dialog {dialog_win['rect']} is not centred on parent {parent_win['rect']}")
    if scene.get("focused") != did:
        problems.append(f"compositor focus is {scene.get('focused')}, not dialog {did}")
    if dialog_x11 is not None and dialog_x11.get("focus") != dialog_win.get("x11_window_id"):
        problems.append(f"X input focus is {dialog_x11.get('focus')}, not dialog {dialog_win.get('x11_window_id')}")
    return problems


def x11_capture_problems(shot, win_rect, expected_rgb=X11_COLOR):
    problems = []
    sw, sh = shot.get("width"), shot.get("height")
    if sw is None or sh is None or abs(sw - win_rect[2]) > 1 or abs(sh - win_rect[3]) > 1:
        problems.append(f"captured size {(sw, sh)} does not match X11 window rect {win_rect[2:]}")
    rgb = shot.get("center_rgb")
    if not isinstance(rgb, list) or len(rgb) != 3 or any(abs(a - b) > 2 for a, b in zip(rgb, expected_rgb)):
        problems.append(f"captured centre pixel {rgb} does not match painted X11 client {list(expected_rgb)}")
    return problems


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


def body_rect(rect):
    """Interior below a framed window's title bar and away from header buttons."""
    return [rect[0] + 10, rect[1] + 50, max(1, rect[2] - 20), max(1, rect[3] - 60)]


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

    def move(self, x, y):
        self.qmp.cmd("input-send-event", events=[
            {"type": "abs", "data": {"axis": "x", "value": int(x * 32767 / WIDTH)}},
            {"type": "abs", "data": {"axis": "y", "value": int(y * 32767 / HEIGHT)}}])
        time.sleep(0.15)

    def button(self, down, name="left"):
        self.qmp.cmd("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": name}}])
        time.sleep(0.1)

    def drag(self, start, end, steps=12):
        self.move(*start)
        self.button(True)
        try:
            for step in range(1, steps + 1):
                self.move(start[0] + (end[0] - start[0]) * step / steps,
                          start[1] + (end[1] - start[1]) * step / steps)
            time.sleep(0.3)
        finally:
            self.button(False)
        time.sleep(0.4)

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

    # ---- V-X11-CLIPBOARD ------------------------------------------------
    def x11_clipboard(self):
        x11 = self.guest("wm-clipboard-start", "clip_x11", self.key)
        wl = self.guest("wm-clipboard-start", "clip_wayland", self.key)
        x11_id, wl_id = x11["window"]["id"], wl["window"]["id"]
        expected_x11 = f"tuna-clip-clip_x11-{self.key}"
        expected_wl = f"tuna-clip-clip_wayland-{self.key}"
        try:
            def clip():
                return self.guest("wm-clipboard-state", self.key)

            x11_rect = window_of(clip()["scene"], x11_id)["rect"]
            wl_rect = window_of(clip()["scene"], wl_id)["rect"]
            self.qmp.click(*exposed_point(body_rect(x11_rect), [wl_rect]))
            self.wait_on(clip, lambda v: v["scene"]["focused"] == x11_id and v["fixtures"]["clip_x11"]["active"],
                         10, "the X11 clipboard window never took focus")
            self.qmp.keys("c")
            self.wait_on(clip, lambda v: v["fixtures"]["clip_x11"]["copied"] == expected_x11,
                         10, "the X11 client never copied on 'c'")

            self.qmp.click(*exposed_point(body_rect(wl_rect), [x11_rect]))
            self.wait_on(clip, lambda v: v["scene"]["focused"] == wl_id and v["fixtures"]["clip_wayland"]["active"],
                         10, "the Wayland clipboard window never took focus")
            self.qmp.keys("v")
            x11_to_wl = self.wait_on(clip, lambda v: v["fixtures"]["clip_wayland"]["pasted"] is not None,
                                     10, "the Wayland client never pasted from X11")["fixtures"]["clip_wayland"]["pasted"]

            self.qmp.keys("c")
            self.wait_on(clip, lambda v: v["fixtures"]["clip_wayland"]["copied"] == expected_wl,
                         10, "the Wayland client never copied on 'c'")

            self.qmp.click(*exposed_point(body_rect(x11_rect), [wl_rect]))
            self.wait_on(clip, lambda v: v["scene"]["focused"] == x11_id and v["fixtures"]["clip_x11"]["active"],
                         10, "the X11 clipboard window never regained focus")
            self.qmp.keys("v")
            wl_to_x11 = self.wait_on(clip, lambda v: v["fixtures"]["clip_x11"]["pasted"] is not None,
                                     10, "the X11 client never pasted from Wayland")["fixtures"]["clip_x11"]["pasted"]

            problems = x11_clipboard_problems(x11_to_wl, wl_to_x11, expected_x11, expected_wl)
            if problems:
                raise GateError("; ".join(problems))
            evidence = {"x11_to_wl": x11_to_wl, "wl_to_x11": wl_to_x11}
            self.save("x11-clipboard.json", evidence)
            return ("X11 <-> Wayland clipboard copies and pastes both ways between real GTK 4 clients "
                    "(wm-gates/x11-clipboard.json)")
        finally:
            self.guest("wm-clipboard-stop", self.key, timeout=30)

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

    # ---- V-X11-RESIZE ---------------------------------------------------
    def x11_resize(self):
        before = self.state("first")
        xid = before["fixtures"]["first"]["xid"]
        win = [w for w in before["scene"]["windows"] or [] if w.get("x11_window_id") == xid]
        if len(win) != 1:
            raise GateError("the first X11 window is not in the window model once")
        win = win[0]
        ident, rect, before_x11 = win["id"], win["rect"], before["x11"]
        buf = win.get("x11_buffer_rect") or rect
        if not win.get("x11_framed") or buf[2] <= rect[2]:
            raise GateError(f"X11 window lacks a frame shadow resize border: framed={win.get('x11_framed')} buf={buf} rect={rect}")
        self.qmp.click(rect[0] + rect[2] // 2, rect[1] + rect[3] // 2)
        self.wait_x11("first", lambda v: v["scene"]["focused"] == ident, 10, "first X11 window did not take focus")
        dx = 60 if rect[0] + rect[2] + 80 < WIDTH else -60
        border = min(3, max(1, (buf[0] + buf[2] - rect[0] - rect[2]) // 2))
        grab = (rect[0] + rect[2] + border, rect[1] + rect[3] // 2)
        end = (grab[0] + dx, grab[1])
        self.drag(grab, end)
        resized = self.wait_x11(
            "first",
            lambda v: (window_of(v["scene"], ident) or {}).get("rect", [0, 0, 0, 0])[2] == rect[2] + dx
            and v["x11"].get("width") == before_x11["width"] + dx,
            10, "dragging the X11 frame's invisible border did not resize both frame and X11 client")
        after_win = window_of(resized["scene"], ident)
        problems = x11_resize_problems(rect, after_win["rect"], before_x11, resized["x11"], (dx, 0))
        if problems:
            raise GateError("; ".join(problems))
        self.guest("wm-x11-resize", "first", self.key, str(before_x11["width"]), str(before_x11["height"]))
        restored = self.wait_x11(
            "first",
            lambda v: (window_of(v["scene"], ident) or {}).get("rect") == rect
            and v["x11"].get("width") == before_x11["width"] and v["x11"].get("height") == before_x11["height"],
            10, "XResizeWindow (ConfigureRequest) did not restore the X11 window's size")
        self.save("x11-resize.json", {"before": before, "resized": resized, "restored": restored})
        return (f"invisible-border drag widens framed X11 window {rect[2:]} -> {after_win['rect'][2:]} "
                f"(client {before_x11['width']} -> {resized['x11']['width']}) and XResizeWindow restores it "
                "(wm-gates/x11-resize.json)")

    # ---- V-X11-DIALOGS --------------------------------------------------
    def x11_dialogs(self):
        before = self.state("first")
        parent_xid = before["fixtures"]["first"]["xid"]
        parent_win = [w for w in before["scene"]["windows"] or [] if w.get("x11_window_id") == parent_xid]
        if len(parent_win) != 1:
            raise GateError("the first X11 window is not in the window model once")
        parent_win = parent_win[0]
        pid = parent_win["id"]
        try:
            started = self.guest("wm-x11-start", "dialog", self.key, str(parent_xid))
            dxid, did = started["fixture"]["xid"], started["window"]["id"]
            mapped = self.wait_x11(
                "dialog",
                lambda v: v["scene"]["focused"] == did and not x_focus_problems(v["x11"], dxid),
                10, "the X11 transient dialog never took model and X input focus")
            dwin = window_of(mapped["scene"], did)
            pwin = window_of(mapped["scene"], pid)
            problems = x11_dialog_problems(mapped["scene"], pwin, dwin, mapped["x11"])
            if problems:
                raise GateError("; ".join(problems))
            dkeys = mapped["fixtures"]["dialog"]["keys"]
            pkeys = mapped["fixtures"]["first"]["keys"]
            self.qmp.keys("d")
            self.wait_x11("dialog", lambda v: v["fixtures"]["dialog"]["keys"] > dkeys,
                          10, "a real key never reached the focused X11 dialog")
            if self.state("first")["fixtures"]["first"]["keys"] != pkeys:
                raise GateError("a key sent to the X11 dialog leaked to its parent")
            # Clicking an exposed part of the parent keeps the transient dialog above it.
            spot = exposed_point(body_rect(pwin["rect"]), [dwin["rect"]])
            self.qmp.click(*spot)
            after_click = self.wait_x11(
                "dialog",
                lambda v: (lambda st: pid in st and did in st and st.index(did) > st.index(pid))(v["scene"].get("stacking") or []),
                10, "clicking the parent window lowered its X11 transient dialog beneath it")
            # Refocus dialog and close it with Alt+F4; focus returns to the parent.
            drect = window_of(after_click["scene"], did)["rect"]
            self.qmp.click(drect[0] + drect[2] // 2, drect[1] + drect[3] // 2)
            self.wait_x11("dialog", lambda v: v["scene"]["focused"] == did, 10, "clicking the dialog did not focus it")
            self.qmp.keys("alt", "f4")
            closed = self.wait_x11(
                "first",
                lambda v: window_of(v["scene"], did) is None and v["scene"]["focused"] == pid
                and not x_focus_problems(v["x11"], parent_xid),
                10, "closing the X11 dialog did not return model and X input focus to its parent")
            pkeys2 = closed["fixtures"]["first"]["keys"]
            self.qmp.keys("p")
            self.wait_x11("first", lambda v: v["fixtures"]["first"]["keys"] > pkeys2,
                          10, "parent X11 window did not receive keys after dialog closed")
            self.save("x11-dialogs.json", {"mapped": mapped, "after_click": after_click, "closed": closed})
            return (f"X11 WM_TRANSIENT_FOR dialog {did} maps centred above parent {pid}, takes focus and keys, "
                    "stays above on parent click, and returns focus on Alt+F4 (wm-gates/x11-dialogs.json)")
        finally:
            self.guest("wm-x11-stop", "dialog", self.key)

    # ---- V-X11-CAPTURE --------------------------------------------------
    def x11_capture(self):
        before = self.state("first")
        xid = before["fixtures"]["first"]["xid"]
        win = [w for w in before["scene"]["windows"] or [] if w.get("x11_window_id") == xid]
        if len(win) != 1:
            raise GateError("the first X11 window is not in the window model once")
        win = win[0]
        ident, rect = win["id"], win["rect"]
        self.qmp.click(rect[0] + rect[2] // 2, rect[1] + rect[3] // 2)
        self.wait_x11("first", lambda v: v["scene"]["focused"] == ident, 10, "first X11 window did not take focus")
        existing = set(self.guest("wm-x11-screenshots", "list")["files"])
        created = None
        try:
            rows, layer = self.open_menu(lambda: self.qmp.keys("alt", "spc"), maximized=False)
            self.choose(rows, layer, "Take Screenshot")
            found = self.wait_on(
                lambda: [f for f in self.guest("wm-x11-screenshots", "list")["files"] if f not in existing],
                bool, 15, "Take Screenshot did not save a PNG for the focused X11 window")
            created = found[-1]
            shot = self.guest("wm-x11-screenshots", "read", created)
            problems = x11_capture_problems(shot, rect)
            if problems:
                raise GateError("; ".join(problems))
            self.save("x11-capture.json", {"rect": rect, "shot": shot})
            return (f"Window Menu -> Take Screenshot saves {shot['width']}x{shot['height']} PNG with "
                    f"X11 client pixel {shot['center_rgb']} matching {rect[2:]} (wm-gates/x11-capture.json)")
        finally:
            if created is not None:
                self.guest("wm-x11-screenshots", "remove", created)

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
    """All nine gates; each records pass or fail on its own. The later X11
    gates share one client, so a failed start fails those too. Raises only
    when fixture cleanup is unconfirmed, which would leave the lifecycle's
    own window baseline changed."""
    gates = WmGates(qmp, agent, out, record, read_ppm)
    setup_error = None
    try:
        gates.gate("V-WINDOW-MENU", gates.window_menu)
        gates.gate("V-X11-CLIPBOARD", gates.x11_clipboard)
        gates.gate("V-X11-INPUT-FOCUS", gates.x11_focus)
        gates.gate("V-X11-RESIZE", gates.x11_resize)
        gates.gate("V-X11-DIALOGS", gates.x11_dialogs)
        gates.gate("V-X11-CAPTURE", gates.x11_capture)
        gates.gate("V-X11-ICONIC", gates.x11_iconic)
        gates.gate("V-X11-RESTART", gates.x11_restart)
        gates.gate("V-WORKSPACES-FIXED", gates.workspaces_fixed)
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
