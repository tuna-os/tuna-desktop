"""Host side of the marlin-vm app-integration boot (V-PICKER, V-INTROSPECT,
V-XWAYLAND, V-MULTI-OUTPUT, V-SWITCH-MONITOR).

Drives real QEMU input and display changes against the guest fixtures in
packaging/marlin/vm-lane (tuna-vm-picker, tuna-vm-introspect-watch,
tuna-vm-sandbox-client and the root probe tuna-vm-app-integration, reached
through tuna-vm-lifecycle's app-* actions; the placed GTK window of
tuna-vm-desktop-gates through its gates-* actions). The guest never synthesizes
input; every click and key below is a QMP input event on the VM's own
USB tablet and keyboard, and every output change is QEMU's own virtio-gpu
scanout hotplug through its D-Bus display (org.qemu.Display1).
"""
import json
import os
import secrets
import subprocess
import time

# Nautilus file chooser typed-location keys: QEMU qcodes for path characters.
QCODES = {"/": "slash", "-": "minus", ".": "dot", "_": ("shift", "minus")}
TOPLEVEL = (1280, 800)
SECOND = (1024, 768)
PICKER_CASES = (("OpenFile", "cancel"), ("OpenFile", "accept"), ("SaveFile", "cancel"), ("SaveFile", "accept"))
# Every gate this boot records, in order.
# The shell's switch-monitor popup: its layer-shell namespace
# (crates/shell-gtk/src/monitor_switch.rs NAMESPACE) and GNOME's choices in
# Meta.MonitorSwitchConfigType order (switchMonitor.js); the last two only
# with a built-in panel.
SWITCH_POPUP = "tuna-monitor-switch"
SWITCH_CHOICES = ("Mirror", "Join Displays", "External Only", "Built-in Only")


class AppError(RuntimeError):
    pass


def type_path(qmp, text):
    for ch in text:
        code = QCODES.get(ch, ch)
        if isinstance(code, tuple):
            qmp.keys(*code)
        else:
            qmp.keys(code)


def wait_for(predicate, timeout, message, interval=0.5):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = predicate()
        if last:
            return last
        time.sleep(interval)
    raise AppError(message)


def center(rect):
    return rect[0] + rect[2] / 2, rect[1] + rect[3] / 2


def inside(point, rect):
    return rect[0] <= point[0] < rect[0] + rect[2] and rect[1] <= point[1] < rect[1] + rect[3]


def exposed_point(parent, dialog, top=40):
    """A point on the parent not covered by the dialog or the top panel."""
    px, py, pw, ph = parent
    for x, y in ((px + 20, py + ph - 20), (px + pw - 20, py + ph - 20), (px + 20, max(py + 20, top)),
                 (px + pw - 20, max(py + 20, top)), (px + pw / 2, py + ph - 10)):
        if (inside((x, y), parent) and not inside((x, y), dialog) and y >= top
                and 0 <= x < TOPLEVEL[0] and 0 <= y < TOPLEVEL[1]):
            return int(x), int(y)
    return None


def contains(outer, inner):
    return (outer[0] <= inner[0] and inner[0] + inner[2] <= outer[0] + outer[2]
            and outer[1] <= inner[1] and inner[1] + inner[3] <= outer[1] + outer[3])


def top_bar_problems(scene, outputs, fullscreen=False):
    """GNOME 51's top bar on a multi-monitor desktop: one panel, across the top
    of the primary output; other outputs get none (layout.js puts panelBox on
    the primary monitor only). With `fullscreen`, a fullscreen window covers
    the primary output and the bar is hidden there (layout.js hides panelBox
    while its monitor is inFullscreen), so no output has one."""
    rows = scene.get("outputs") or []
    panels = [layer["rect"] for layer in scene.get("layers") or [] if layer.get("namespace") == "tuna-panel"]
    primary = [o for o in rows if o.get("primary")]
    if len(rows) != outputs or len(primary) != 1:
        return [f"{len(rows)} outputs ({len(primary)} primary), not {outputs} with one primary"]
    rect = primary[0]["rect"]
    problems = []
    if fullscreen:
        if panels:
            problems.append(f"top bar layers {panels} over the fullscreen window on the primary output {rect}")
        return problems
    if len(panels) != 1 or panels[0][:3] != rect[:3] or not 0 < panels[0][3] < rect[3]:
        problems.append(f"top bar layers {panels} are not one bar across the primary output {rect}")
    for output in rows:
        if not output.get("primary") and any(contains(output["rect"], panel) for panel in panels):
            problems.append(f"a top bar on the secondary output {output['name']}")
    return problems


def placed_window(scene, fixture):
    """The one window carrying the placed fixture's nonce app ID."""
    windows = [w for w in scene.get("windows") or [] if w.get("app_id") == fixture.get("app_id")]
    return windows[0] if len(windows) == 1 else None


def popup_open(scene):
    """The switch-monitor popup's layer surface is mapped."""
    return any(layer.get("namespace") == SWITCH_POPUP for layer in scene.get("layers") or ())


def switch_presses(target, current, has_builtin):
    """How many presses of the binding, Super held, leave `target` selected.

    switchMonitor.js `_initialSelection`: the popup opens on the choice after
    the one in effect, with any other configuration (UNKNOWN, 4) counting as
    after the four; each further press steps forward and wraps."""
    items = SWITCH_CHOICES if has_builtin else SWITCH_CHOICES[:2]
    initial = ((SWITCH_CHOICES.index(current) if current else len(SWITCH_CHOICES)) + 1) % len(items)
    return 1 + (items.index(target) - initial) % len(items)


def mirror_mode(display):
    """mutter's create_for_switch_config_all_mirror: the largest mode size the
    first monitor offers that every monitor offers. GetCurrentState hides
    only modes under 800x600 other than the preferred one, never the
    largest common size of two heads that both offer 1024x768."""
    monitors = display["monitors"]
    best = None
    for width, height in monitors[0]["modes"] if monitors else ():
        if (all([width, height] in m["modes"] for m in monitors[1:])
                and (best is None or width * height > best[0] * best[1])):
            best = [width, height]
    return best


def mirror_problem(display):
    """Why GetCurrentState is not GNOME's Mirror, or None: one primary logical
    monitor at 0,0 showing every monitor at the largest common mode."""
    connectors = sorted(m["connector"] for m in display["monitors"])
    if len(connectors) < 2:
        return f"{len(connectors)} monitor(s), nothing to mirror"
    logical = display["logical"]
    if len(logical) != 1:
        return f"{len(logical)} logical monitors, not one showing every monitor"
    only = logical[0]
    if sorted(only["monitors"]) != connectors:
        return f"the logical monitor shows {sorted(only['monitors'])}, not every monitor {connectors}"
    if (only["x"], only["y"]) != (0, 0) or not only["primary"]:
        return f"the mirrored logical monitor is at {only['x']},{only['y']}, primary {only['primary']}"
    expected = mirror_mode(display)
    wrong = {m["connector"]: m["current"] for m in display["monitors"] if m["current"] != expected}
    if expected is None or wrong:
        return f"monitors not all at the largest common mode {expected}: {wrong}"
    return None


def join_problem(display):
    """Why GetCurrentState is not GNOME's Join Displays, or None: one logical
    monitor per monitor at its preferred mode, the primary first at 0,0 and
    the rest side by side along y 0 (create_monitors_config, linear)."""
    monitors = {m["connector"]: m for m in display["monitors"]}
    if len(monitors) < 2:
        return f"{len(monitors)} monitor(s), nothing to join"
    logical = sorted(display["logical"], key=lambda lm: (lm["x"], lm["y"]))
    shown = sorted(c for lm in logical for c in lm["monitors"])
    if len(logical) != len(monitors) or any(len(lm["monitors"]) != 1 for lm in logical) or shown != sorted(monitors):
        return f"logical monitors {[lm['monitors'] for lm in logical]}, not one per monitor {sorted(monitors)}"
    if not logical[0]["primary"] or sum(bool(lm["primary"]) for lm in logical) != 1:
        return f"primary {[lm['primary'] for lm in logical]}: not the first monitor alone"
    x = 0
    for lm in logical:
        monitor = monitors[lm["monitors"][0]]
        if (lm["x"], lm["y"]) != (x, 0):
            return f"{monitor['connector']} at {lm['x']},{lm['y']}, not beside the previous at {x},0"
        if monitor["current"] is None or monitor["current"] != monitor["preferred"]:
            return f"{monitor['connector']} at {monitor['current']}, not its preferred {monitor['preferred']}"
        width, height = monitor["current"]
        x += round((height if lm["transform"] % 2 else width) / lm["scale"])
    return None


class Lane:
    def __init__(self, qmp, connect, out, record, display_bus):
        self.qmp, self.connect, self.out, self.record = qmp, connect, out, record
        self.display_bus = display_bus
        self.agent = connect()
        self.evidence = os.path.join(out, "app-integration")
        os.makedirs(self.evidence, exist_ok=True)
        self.log = []

    def close(self):
        if self.agent is not None:
            self.agent.close()
        with open(os.path.join(self.evidence, "steps.json"), "w") as stream:
            json.dump(self.log, stream, indent=2)

    def app(self, action, *args, timeout=60):
        try:
            value = self.agent.run(action, *args, timeout=timeout)
        except (OSError, RuntimeError, ValueError) as error:
            # A timed-out guest-exec poisons the channel; reconnect once.
            try:
                self.agent.close()
            except (OSError, RuntimeError):
                pass
            self.agent = self.connect()
            raise AppError(f"{action}: {error}") from error
        self.log.append({"action": action, "args": list(args), "result": value, "t": time.time()})
        for key in ("app_error", "gates_error"):
            if isinstance(value, dict) and key in value:
                raise AppError(f"{action}: {value[key]}")
        return value

    def save(self, name, value):
        with open(os.path.join(self.evidence, name), "w") as stream:
            json.dump(value, stream, indent=2)

    def frame(self, name):
        self.qmp.frame(os.path.join(self.evidence, name))

    # ---- QEMU D-Bus display: virtio-gpu scanout hotplug -----------------
    def set_head(self, head, width, height, x=0, y=0):
        """org.qemu.Display1.Console.SetUIInfo: what a real display client
        sends when a monitor window appears/resizes; zero size disconnects."""
        mm = (int(width * 0.264), int(height * 0.264)) if width else (0, 0)
        result = subprocess.run(
            ["gdbus", "call", "--address", self.display_bus, "--dest", "org.qemu",
             "--object-path", f"/org/qemu/Display1/Console_{head}",
             "--method", "org.qemu.Display1.Console.SetUIInfo",
             str(mm[0]), str(mm[1]), str(x), str(y), str(width), str(height)],
            capture_output=True, text=True, timeout=10)
        self.log.append({"action": "qemu-set-ui-info", "head": head, "size": [width, height],
                         "returncode": result.returncode, "stderr": result.stderr[-400:], "t": time.time()})
        if result.returncode:
            raise AppError(f"SetUIInfo head {head}: {result.stderr.strip()[-300:]}")

    # ---- V-PICKER ------------------------------------------------------
    def picker_state(self, role, key):
        return self.app("app-picker-state", role, key)

    def run_picker(self, role):
        """Four Nautilus outcomes for one caller role; returns failures list."""
        failures = []
        bystander_key, caller_key = secrets.token_hex(8), secrets.token_hex(8)
        bystander = self.app("app-picker-start", "bystander", bystander_key, timeout=90)
        caller = self.app("app-picker-start", role, caller_key, timeout=90)
        evidence = {"role": role, "bystander_start": bystander, "caller_start": caller, "cases": []}
        try:
            evidence["requested"] = [1100, 700]
            # GTK publishes its allocation on its next 50 ms tick after map.
            settled = wait_for(lambda: (lambda s: s if min(s["client"]["allocation"]) > 1 else None)(
                self.picker_state(role, caller_key)), 10, f"{role} caller never allocated")
            client, window = settled["client"], settled["window"]
            evidence["settled"] = settled
            if role == "gtk3" and (client.get("toolkit") != "gtk3"
                                   or not isinstance(client.get("gtk_version"), list)
                                   or client["gtk_version"][0] != 3):
                failures.append(f"gtk3 caller did not run GTK 3: toolkit={client.get('toolkit')}, version={client.get('gtk_version')}")
            # The X11 caller draws no title bar of its own (a GTK 4 window
            # without a custom one), so as under Mutter the frames client
            # frames it (P-WM-10): the managed rectangle is the requested
            # client size grown by the frame's visible borders.
            managed = list(window["rect"][2:])
            if role == "x11":
                left, right, top, bottom = window.get("x11_frame_extents") or (0, 0, 0, 0)
                if not window.get("x11_framed") or top <= 0:
                    failures.append(f"x11 caller not framed: framed {window.get('x11_framed')}, extents {window.get('x11_frame_extents')}")
                managed = [managed[0] - left - right, managed[1] - top - bottom]
                # A 1100x700 frame covers more than 80% of the 1280x768 work
                # area, so as under Mutter (maybe_automaximize, place.c) it
                # opens maximized: the frame fills the work area and the
                # client fills the frame. Either that or a floating caller
                # at the requested size passes; anything else fails.
                work = [0, 32, TOPLEVEL[0], TOPLEVEL[1] - 32]
                maximized = list(window["rect"]) == work
                size_ok = managed == client["allocation"] and (managed == [1100, 700] or maximized)
            else:
                size_ok = managed == [1100, 700] and client["allocation"] == [1100, 700]
            if not size_ok:
                failures.append(f"{role} caller size: managed {window['rect'][2:]} (client {managed}), GTK {client['allocation']}")
            for method, outcome in PICKER_CASES:
                case = self.picker_case(role, caller_key, bystander_key, method, outcome)
                evidence["cases"].append(case)
                if case["failures"]:
                    failures.extend(f"{role} {method} {outcome}: {f}" for f in case["failures"])
        finally:
            for r, key in ((role, caller_key), ("bystander", bystander_key)):
                try:
                    self.app("app-picker-stop", r, key)
                except AppError as error:
                    failures.append(f"{r} stop: {error}")
            self.save(f"picker-{role}.json", evidence)
        return failures

    def picker_case(self, role, key, bystander_key, method, outcome):
        token = secrets.token_hex(6)
        case = {"method": method, "outcome": outcome, "token": token, "failures": []}
        fail = case["failures"].append
        before = self.picker_state(role, key)
        quiet = self.picker_state("bystander", bystander_key)["client"]
        parent = before["window"]
        if parent is None or before["scene"]["focused"] != parent["id"]:
            fail("caller not focused before the case")
            return case
        armed = self.app("app-picker-arm", role, key, method, token)
        case["armed"] = armed
        px, py = (int(v) for v in center(parent["rect"]))
        self.qmp.click(px, py)

        def dialog():
            state = self.picker_state(role, key)
            if state["client"]["clicks"] != before["client"]["clicks"] + 1:
                return None
            children = [w for w in state["scene"]["windows"]
                        if w.get("parent_window_id") == parent["id"] and w["id"] != parent["id"]]
            if len(children) == 1 and state["scene"]["focused"] == children[0]["id"]:
                return state, children[0]
            return None
        try:
            opened, child = wait_for(dialog, 30, "Nautilus dialog did not map as the focused child of the caller")
        except AppError as error:
            fail(str(error))
            case["failure_state"] = self.picker_state(role, key)
            self.frame(f"picker-{role}-{method}-{outcome}-nodialog.png")
            self.qmp.keys("esc")
            return case
        time.sleep(1.5)  # let Nautilus finish its first layout before input
        settled = self.picker_state(role, key)
        child = next((w for w in settled["scene"]["windows"] if w["id"] == child["id"]), child)
        case["dialog"] = child
        self.frame(f"picker-{role}-{method}-{outcome}-dialog.png")
        pc, dc = center(parent["rect"]), center(child["rect"])
        case["center_offset"] = [dc[0] - pc[0], dc[1] - pc[1]]
        if abs(dc[0] - pc[0]) > 2:
            fail(f"dialog not horizontally centred on its parent: offset {case['center_offset']}")
        point = exposed_point(parent["rect"], child["rect"])
        case["exposed_parent_point"] = point
        if point is not None:
            self.qmp.click(*point)
            time.sleep(1)
            blocked = self.picker_state(role, key)
            if blocked["client"]["clicks"] != opened["client"]["clicks"]:
                fail("click on the exposed parent reached the caller under its modal dialog")
            if blocked["scene"]["focused"] != child["id"]:
                fail("click on the exposed parent took focus from the modal dialog")
        if outcome == "cancel":
            self.qmp.keys("esc")
        elif method == "OpenFile":
            # Nautilus type-ahead selects the file in the current (home)
            # folder; Enter then activates Select.
            type_path(self.qmp, os.path.basename(armed["destination"]))
            time.sleep(1.5)
            self.qmp.keys("ret")
        else:
            self.qmp.keys("ret")

        def responded():
            state = self.picker_state(role, key)
            if len(state["client"]["responses"]) > len(before["client"]["responses"]):
                return state
            return None
        try:
            after = wait_for(responded, 30, "portal Response never reached the caller")
        except AppError as error:
            fail(str(error))
            self.frame(f"picker-{role}-{method}-{outcome}-noresponse.png")
            self.qmp.keys("esc")
            return case
        response = after["client"]["responses"][-1]
        case["response"] = response
        name = os.path.basename(armed["destination"])
        if outcome == "cancel":
            if response["response"] != 1 or response["uris"]:
                fail(f"cancel answered {response['response']} with {response['uris']}")
        else:
            if response["response"] != 0 or len(response["uris"]) != 1 or not response["uris"][0].endswith("/" + name):
                fail(f"accept answered {response['response']} with {response['uris']}")
            if method == "SaveFile":
                written = self.app("app-picker-file", role, key, token)
                case["saved"] = written
                if not written["exists"] or written["content"] != f"tuna-vm-picker {key} {token}\n":
                    fail("the granted SaveFile destination was not written by the caller")

        def restored():
            state = self.picker_state(role, key)
            if (state["scene"]["focused"] == parent["id"]
                    and all(w["id"] != child["id"] for w in state["scene"]["windows"])):
                return state
            return None
        try:
            back = wait_for(restored, 15, "focus did not return to the caller after the dialog closed")
        except AppError as error:
            fail(str(error))
            return case
        self.qmp.keys("a")
        self.qmp.click(px, py)
        time.sleep(1)
        final = self.picker_state(role, key)
        quiet_after = self.picker_state("bystander", bystander_key)["client"]
        case["keys"] = [back["client"]["keys"], final["client"]["keys"]]
        case["clicks"] = [back["client"]["clicks"], final["client"]["clicks"]]
        if final["client"]["keys"] != back["client"]["keys"] + 1 or final["client"]["clicks"] != back["client"]["clicks"] + 1:
            fail("keyboard/pointer input did not reach the caller after the dialog closed")
        if (quiet_after["clicks"], quiet_after["keys"]) != (quiet["clicks"], quiet["keys"]):
            fail("the unrelated bystander received input during the case")
        if final["client"]["errors"]:
            fail(f"caller errors: {final['client']['errors']}")
        return case

    # ---- V-PICKER-LOCKED -----------------------------------------------
    def run_picker_locked(self, role):
        """A modal Nautilus dialog across a session lock: while locked, real
        input reaches neither the caller nor changes the dialog's parentage;
        after the owner's `loginctl unlock-session` the dialog is still the
        focused modal child, cancels with a real Escape and input returns."""
        failures = []
        bystander_key, caller_key = secrets.token_hex(8), secrets.token_hex(8)
        self.app("app-picker-start", "bystander", bystander_key, timeout=90)
        caller = self.app("app-picker-start", role, caller_key, timeout=90)
        evidence = {"role": role, "caller_start": caller}
        locked = False
        try:
            fail = failures.append
            token = secrets.token_hex(6)
            before = self.picker_state(role, caller_key)
            parent = before["window"]
            self.app("app-picker-arm", role, caller_key, "OpenFile", token)
            px, py = (int(v) for v in center(parent["rect"]))
            self.qmp.click(px, py)

            def dialog():
                state = self.picker_state(role, caller_key)
                children = [w for w in state["scene"]["windows"] if w.get("parent_window_id") == parent["id"]]
                if len(children) == 1 and state["scene"]["focused"] == children[0]["id"]:
                    return state, children[0]
                return None
            opened, child = wait_for(dialog, 30, f"{role}: Nautilus dialog did not map as the focused child")
            time.sleep(1.5)
            evidence["opened"] = opened
            self.app("lock-session")
            locked = True
            wait_for(lambda: self.picker_state(role, caller_key)["scene"]["locked"], 15,
                     f"{role}: session never locked")
            time.sleep(1)
            during = self.picker_state(role, caller_key)
            evidence["locked_state"] = during
            self.frame(f"picker-locked-{role}-locked.png")
            # Real input on the exposed parent and the keyboard, while locked.
            point = exposed_point(parent["rect"], child["rect"])
            self.qmp.click(*(point or (px, py)))
            self.qmp.keys("a")
            time.sleep(1)
            after_input = self.picker_state(role, caller_key)
            evidence["locked_input_state"] = after_input
            if (after_input["client"]["clicks"], after_input["client"]["keys"]) != (
                    opened["client"]["clicks"], opened["client"]["keys"]):
                fail(f"{role}: real input reached the caller while the session was locked")
            if len(after_input["client"]["responses"]) != len(before["client"]["responses"]):
                fail(f"{role}: the picker answered while the session was locked")
            self.app("unlock-session")
            locked = False
            wait_for(lambda: not self.picker_state(role, caller_key)["scene"]["locked"], 15,
                     f"{role}: session never unlocked")

            def still_modal():
                state = self.picker_state(role, caller_key)
                kids = [w for w in state["scene"]["windows"] if w.get("parent_window_id") == parent["id"]]
                if len(kids) == 1 and kids[0]["id"] == child["id"] and state["scene"]["focused"] == child["id"]:
                    return state
                return None
            wait_for(still_modal, 15, f"{role}: the dialog is not the focused modal child after unlock")
            self.frame(f"picker-locked-{role}-unlocked.png")
            self.qmp.keys("esc")

            def answered():
                state = self.picker_state(role, caller_key)
                if (len(state["client"]["responses"]) > len(before["client"]["responses"])
                        and state["scene"]["focused"] == parent["id"]):
                    return state
                return None
            done = wait_for(answered, 30, f"{role}: no Response and focus return after unlock")
            response = done["client"]["responses"][-1]
            if response["response"] != 1 or response["uris"]:
                fail(f"{role}: cancel after unlock answered {response['response']} with {response['uris']}")
            self.qmp.keys("a")
            self.qmp.click(px, py)
            time.sleep(1)
            final = self.picker_state(role, caller_key)
            if (final["client"]["keys"] != done["client"]["keys"] + 1
                    or final["client"]["clicks"] != done["client"]["clicks"] + 1):
                fail(f"{role}: input did not reach the caller after unlock and cancel")
            if final["client"]["errors"]:
                fail(f"{role}: caller errors: {final['client']['errors']}")
        except AppError as error:
            failures.append(str(error))
        finally:
            if locked:
                try:
                    self.app("unlock-session")
                except AppError as error:
                    failures.append(f"{role} unlock cleanup: {error}")
            for r, key in ((role, caller_key), ("bystander", bystander_key)):
                try:
                    self.app("app-picker-stop", r, key)
                except AppError as error:
                    failures.append(f"{r} stop: {error}")
            self.save(f"picker-locked-{role}.json", evidence)
        return failures

    # ---- V-INTROSPECT ScreenSize ----------------------------------------
    @staticmethod
    def layout_size(layout):
        """Mutter 51 meta_monitor_manager whole-display size: the union of
        logical monitor rectangles (logical layout mode)."""
        boxes = []
        for lm in layout["logical"]:
            if not lm["mode"]:
                continue
            w, h = lm["mode"]
            if lm["transform"] % 2:
                w, h = h, w
            boxes.append((lm["x"], lm["y"], lm["x"] + round(w / lm["scale"]), lm["y"] + round(h / lm["scale"])))
        if not boxes:
            return [0, 0]
        return [max(b[2] for b in boxes) - min(b[0] for b in boxes), max(b[3] for b in boxes) - min(b[1] for b in boxes)]

    def run_screen_size(self, multi):
        """V-INTROSPECT-SCREEN failures; V-MULTI-OUTPUT's go to `multi`."""
        failures = []
        key = secrets.token_hex(8)
        placed = {"key": secrets.token_hex(8)}
        multi_steps = {}
        watch = self.app("app-introspect-start", key)
        initial = watch["initial"]
        steps = {"initial": initial}
        if initial["size"] != self.layout_size(initial["layout"]) or initial["size"] != list(TOPLEVEL):
            failures.append(f"initial ScreenSize {initial['size']} vs layout {self.layout_size(initial['layout'])}")
        seen = 0

        def change(predicate, message):
            nonlocal seen

            def arrived():
                value = self.app("app-introspect-state", key)
                fresh = value["changes"][seen:]
                hit = [c for c in fresh if c.get("layout") and predicate(c)]
                return (value, hit[-1]) if hit else None
            value, record = wait_for(arrived, 45, message, interval=1)
            seen = len(value["changes"])
            return record
        try:
            steps["drm_before"] = self.app("app-drm-state")
            self.app("app-drm-watch")
            self.set_head(1, *SECOND, x=TOPLEVEL[0], y=0)
            plugged = change(lambda c: len(c["layout"]["logical"]) == 2,
                             "no ScreenSize change for the hotplugged second output")
            steps["drm_plugged"] = self.app("app-drm-state")
            steps["hotplug"] = plugged
            self.frame("introspect-hotplug.png")
            placed = self.multi_output_plugged(multi, multi_steps, placed["key"])
            if plugged["size"] != self.layout_size(plugged["layout"]):
                failures.append(f"hotplug ScreenSize {plugged['size']} vs union {self.layout_size(plugged['layout'])}")
            primary = [lm for lm in plugged["layout"]["logical"] if lm["primary"]]
            if plugged["size"] == (primary[0]["mode"] if primary else None):
                failures.append("hotplug ScreenSize is the primary monitor, not the whole display")
            second = next(lm for lm in plugged["layout"]["logical"] if lm["mode"] == list(SECOND))
            connector = second["monitors"][0]
            rotated_value = self.app("app-rotate", connector, 1)
            steps["rotate_applied"] = rotated_value
            rotated = change(lambda c: any(lm["transform"] == 1 for lm in c["layout"]["logical"]),
                             "no ScreenSize change for rotating the second output")
            steps["rotate"] = rotated
            self.frame("introspect-rotated.png")
            if rotated["size"] != self.layout_size(rotated["layout"]) or rotated["size"] == plugged["size"]:
                failures.append(f"rotated ScreenSize {rotated['size']} vs union {self.layout_size(rotated['layout'])}")
            self.set_head(1, 0, 0)
            unplugged = change(lambda c: len(c["layout"]["logical"]) == 1,
                               "no ScreenSize change for unplugging the second output")
            steps["unplug"] = unplugged
            self.multi_output_unplugged(multi, multi_steps, placed)
            if unplugged["size"] != list(TOPLEVEL):
                failures.append(f"unplugged ScreenSize {unplugged['size']}")
            final = self.app("app-introspect-state", key)
            steps["notifications"] = [c["size"] for c in final["changes"]]
            sizes = [initial["size"], *steps["notifications"]]
            repeats = [i for i in range(1, len(sizes)) if sizes[i] == sizes[i - 1]]
            if repeats:
                failures.append(f"PropertiesChanged repeated an unchanged ScreenSize: {sizes}")
            if final["errors"]:
                failures.append(f"watcher errors: {final['errors']}")
        except (AppError, StopIteration, KeyError) as error:
            failures.append(f"{type(error).__name__}: {error}")
            try:
                steps["failure_state"] = self.app("app-introspect-state", key)
            except AppError:
                pass
            # Guest kernel's view: did the virtio-gpu event light the
            # connector and raise a DRM HOTPLUG uevent the compositor missed?
            try:
                steps["drm_failure"] = drm = self.app("app-drm-state")
                lit = sorted(name for name, c in drm["connectors"].items() if c["status"] == "connected")
                failures.append(f"guest DRM: connected {lit}, {drm['hotplug_uevents']} HOTPLUG uevents")
            except (AppError, KeyError, TypeError):
                pass
        finally:
            try:
                self.app("app-introspect-stop", key)
            except AppError as error:
                failures.append(f"watcher stop: {error}")
            try:
                multi_steps["stop"] = self.app("gates-stop", placed["key"])
            except AppError as error:
                multi.append(f"placed window stop: {error}")
            self.save("introspect-screen-size.json", steps)
            self.save("multi-output.json", multi_steps)
        if not multi_steps.get("unplugged"):
            multi.append("the hotplug run never reached the unplugged desktop")
        return failures

    # ---- V-MULTI-OUTPUT -------------------------------------------------
    def outputs_settled(self, key, outputs, extra=lambda value: [], timeout=20,
                        fullscreen=lambda value: False):
        """Poll the compositor's snapshot until the top bar and `extra` hold;
        the last observation and its problems on timeout. `fullscreen` says
        whether a fullscreen window covers the primary output there."""
        deadline = time.monotonic() + timeout
        while True:
            value = self.app("gates-state", key)
            problems = top_bar_problems(value["scene"], outputs, fullscreen(value)) + extra(value)
            if not problems or time.monotonic() > deadline:
                return value, problems
            time.sleep(0.5)

    def multi_output_plugged(self, failures, steps, key):
        """The hotplugged desktop: GNOME's one top bar stays on the primary
        output, and a GTK window fullscreened on the new output fills it."""
        placed = {"key": key}
        try:
            value, problems = self.outputs_settled(key, 2)
            steps["plugged"] = value["scene"]
            failures.extend(f"hotplugged: {p}" for p in problems)
            second = next(o for o in value["scene"]["outputs"] or [] if not o.get("primary"))
            steps["placed_start"] = self.app("gates-start", "placed", key, second["name"], timeout=60)

            def filled(current):
                fixture = current["fixtures"].get("placed") or {}
                window = placed_window(current["scene"], fixture)
                if window is None or window["rect"] != second["rect"] or not fixture.get("fullscreen"):
                    return [f"placed window {window and window['rect']} does not fill {second['name']} {second['rect']}"]
                return []
            value, problems = self.outputs_settled(key, 2, filled)
            steps["placed"] = value
            failures.extend(problems)
            if not problems:
                placed["window"] = placed_window(value["scene"], value["fixtures"]["placed"])["id"]
        except (AppError, StopIteration, KeyError, TypeError) as error:
            failures.append(f"hotplugged: {type(error).__name__}: {error}")
        return placed

    def multi_output_unplugged(self, failures, steps, placed):
        """After the unplug the window that was on the unplugged output
        survives on the remaining one. It stays fullscreen there, as in
        Mutter, so the top bar is hidden while it fills the output; a window
        that left fullscreen leaves the bar shown."""
        def rehomed(current):
            if "window" not in placed:
                return []
            window = placed_window(current["scene"], current["fixtures"].get("placed") or {})
            primary = [o["rect"] for o in current["scene"]["outputs"] or [] if o.get("primary")]
            if window is None or window["id"] != placed["window"] or not current["fixtures"]["placed"]["alive"]:
                return ["the window on the unplugged output did not survive"]
            if not primary or not contains(primary[0], window["rect"]):
                return [f"the window from the unplugged output is at {window['rect']}, off the remaining output"]
            return []
        def covers_primary(current):
            fixture = current["fixtures"].get("placed") or {}
            window = placed_window(current["scene"], fixture)
            primary = [o["rect"] for o in current["scene"]["outputs"] or [] if o.get("primary")]
            return bool(fixture.get("fullscreen") and window and primary and window["rect"] == primary[0])
        try:
            value, problems = self.outputs_settled(placed["key"], 1, rehomed, fullscreen=covers_primary)
            steps["unplugged"] = value
            failures.extend(f"unplugged: {p}" for p in problems)
        except (AppError, KeyError, TypeError) as error:
            failures.append(f"unplugged: {type(error).__name__}: {error}")

    # ---- V-XWAYLAND -----------------------------------------------------
    def run_xwayland(self):
        """The first X11 client starts Xwayland on demand, the session then
        publishes DISPLAY, and the X11 window maps, takes focus and input."""
        failures = []
        key = secrets.token_hex(8)
        steps = {"before": self.app("app-x11-state")}
        before = steps["before"]
        try:
            if before["xwayland"] or before["x11_ready"]:
                failures.append(f"Xwayland ran before any X11 client: {before}")
            if not before["x11_display"]:
                failures.append("the compositor reserved no X11 display")
            # Waits for the X11 window to map and take focus.
            started = steps["started"] = self.app("app-picker-start", "x11", key, timeout=90)
            after = steps["after"] = self.app("app-x11-state")
            if not after["xwayland"] or after["x11_ready"] is not True:
                failures.append(f"no ready Xwayland after the X11 client mapped: {after}")
            if after["env_display"] != before["x11_display"]:
                failures.append(f"session DISPLAY {after['env_display']} is not the reserved {before['x11_display']}")
            window, client = started["window"], started["client"]
            if window.get("x11_window_id") != client["xid"]:
                failures.append(f"the focused window is not the client's X11 window {client['xid']}")
            self.qmp.keys("a")
            self.qmp.click(*(int(v) for v in center(window["rect"])))
            steps["input"] = wait_for(lambda: (lambda s: s if s["client"]["keys"] == client["keys"] + 1
                                               and s["client"]["clicks"] == client["clicks"] + 1 else None)(
                self.picker_state("x11", key)), 10, "a key and a click never reached the X11 client")
        except (AppError, KeyError, TypeError) as error:
            failures.append(f"{type(error).__name__}: {error}")
        finally:
            try:
                self.app("app-picker-stop", "x11", key)
            except AppError as error:
                failures.append(f"x11 client stop: {error}")
            self.save("xwayland.json", steps)
        return failures

    # ---- V-INTROSPECT sandbox identity --------------------------------
    def run_sandbox(self):
        failures = []
        app = "org.tuna.VmSandbox"
        steps = {}
        try:
            steps["install"] = self.app("app-flatpak-install", timeout=400)
            steps["baseline"] = self.app("app-background")
            if app in steps["baseline"]["apps"]:
                failures.append("sandbox app already reported before launch")
            steps["forged_launch"] = self.app("app-flatpak-forged")
            wait_for(lambda: any(not c["flatpak_info"] for c in self.app("app-flatpak-processes")["clients"]),
                     20, "forged unsandboxed client did not start")
            time.sleep(3)
            steps["forged"] = self.app("app-background")
            steps["forged_scene"] = self.app("app-scene")
            if not any(w.get("app_id") == app for w in steps["forged_scene"]["windows"]):
                failures.append("forged client claiming the app ID never mapped")
            if app in steps["forged"]["apps"]:
                failures.append("Background.GetAppState trusted a forged, unsandboxed app ID")
            steps["sandboxed_launch"] = self.app("app-flatpak-sandboxed")
            wait_for(lambda: any(c["flatpak_info"] for c in self.app("app-flatpak-processes")["clients"]),
                     60, "Flatpak-sandboxed client did not start")
            steps["sandboxed"] = wait_for(lambda: (lambda v: v if app in v["apps"] else None)(self.app("app-background")),
                                          30, "Background.GetAppState never reported the sandboxed app")
            if steps["sandboxed"]["apps"][app] not in (1, 2):
                failures.append(f"sandboxed app state {steps['sandboxed']['apps'][app]} is not running/active")
            steps["stop"] = self.app("app-flatpak-stop")
            steps["stopped"] = wait_for(lambda: (lambda v: v if app not in v["apps"] else None)(self.app("app-background")),
                                        30, "sandboxed app still reported after it exited")
        except AppError as error:
            failures.append(str(error))
        finally:
            try:
                self.app("app-flatpak-stop")
            except AppError:
                pass
            self.save("introspect-sandbox.json", steps)
        return failures

    # ---- V-SWITCH-MONITOR ------------------------------------------------
    def key(self, name, down):
        """One QEMU keyboard event: a key held down or released."""
        self.qmp.cmd("input-send-event", events=[{"type": "key", "data": {
            "down": down, "key": {"type": "qcode", "data": name}}}])
        time.sleep(0.05)

    def switch_to(self, target, current, has_builtin, steps):
        """Hold Super, press P until `target` is selected, check the popup is
        up, release Super (the choice applies on the modifier's release) and
        wait for GetCurrentState to show it. Returns failures."""
        problem = mirror_problem if target == "Mirror" else join_problem
        presses = switch_presses(target, current, has_builtin)
        record = {"target": target, "after": current, "presses": presses}
        steps.append(record)
        held = False
        try:
            self.key("meta_l", True)
            held = True
            self.key("p", True)
            self.key("p", False)
            try:
                opened = wait_for(lambda: (lambda s: s if popup_open(s) else None)(self.app("app-scene")),
                                  10, f"Super+P did not open the switch-monitor popup for {target}")
            except AppError as error:
                record["no_popup"] = self.app("app-scene")
                self.frame(f"switch-monitor-{target.split()[0].lower()}-nopopup.png")
                return [str(error)]
            record["popup"] = [layer for layer in opened["layers"] if layer["namespace"] == SWITCH_POPUP]
            for _ in range(presses - 1):
                self.key("p", True)
                self.key("p", False)
            time.sleep(0.6)  # past POPUP_DELAY, so the frame shows it
            self.frame(f"switch-monitor-{target.split()[0].lower()}-popup.png")
            if not popup_open(self.app("app-scene")):
                return [f"the switch-monitor popup closed before Super was released ({target})"]
        finally:
            if held:
                self.key("meta_l", False)
        last = {}

        def applied():
            scene, display = self.app("app-scene"), self.app("app-display")
            last.update(scene=scene, display=display, problem=problem(display))
            if popup_open(scene) or last["problem"]:
                return None
            return scene, display
        try:
            scene, display = wait_for(applied, 30, f"{target} never applied", interval=1)
        except AppError as error:
            record["failure"] = last
            self.frame(f"switch-monitor-{target.split()[0].lower()}-unapplied.png")
            return [f"{error}: {last.get('problem') or 'the popup stayed open'}"]
        record["applied"] = display
        self.frame(f"switch-monitor-{target.split()[0].lower()}.png")
        if scene["display_config"]["awaiting_confirmation"]:
            return [f"{target} asks to keep the changes; the popup applies a temporary configuration"]
        return []

    def run_switch_monitor(self):
        failures = []
        steps = []
        evidence = {"steps": steps}
        try:
            self.set_head(1, *SECOND, x=TOPLEVEL[0], y=0)
            evidence["plugged"] = wait_for(
                lambda: (lambda d: d if len(d["monitors"]) == 2 and len(d["logical"]) == 2 else None)(
                    self.app("app-display")),
                45, "the hotplugged second output never joined the layout", interval=1)
            # The compositor tells the shell it may switch on the same tick.
            time.sleep(1)
            builtin = any(m["builtin"] for m in evidence["plugged"]["monitors"])
            # The hotplug layout is no switch choice: Mirror first, then back.
            failures = self.switch_to("Mirror", None, builtin, steps)
            if not failures:
                failures = self.switch_to("Join Displays", "Mirror", builtin, steps)
        except (AppError, KeyError, TypeError) as error:
            failures.append(f"{type(error).__name__}: {error}")
        finally:
            try:
                self.set_head(1, 0, 0)
                evidence["unplugged"] = wait_for(
                    lambda: (lambda d: d if len(d["monitors"]) == 1 else None)(self.app("app-display")),
                    45, "the second output never left the layout", interval=1)
            except AppError as error:
                failures.append(f"unplug: {error}")
            self.save("switch-monitor.json", evidence)
        return failures



GATES = ("V-XWAYLAND", "V-PICKER", "V-GTK3-PORTAL", "V-PICKER-LOCKED", "V-INTROSPECT-SCREEN", "V-MULTI-OUTPUT",
         "V-INTROSPECT-SANDBOX", "V-SERVICE-BOUNDARY", "V-SWITCH-MONITOR")


def boundary_problems(report):
    """Failures in one tuna-vm-service-boundary report. A forged name that the
    bus refused or that was already owned never ran its capture controls; it is
    recorded as such and is not a pass for that name's acquired case."""
    problems = []
    expected = {"org.freedesktop.impl.portal.desktop.gnome", "org.gnome.Settings.GlobalShortcutsProvider",
                "org.gnome.Nautilus"}
    if not report.get("uid"):
        problems.append("the boundary client ran as root")
    baseline = report.get("baseline") or []
    if len(baseline) != 7:
        problems.append(f"{len(baseline)} of 7 baseline denial controls ran")
    problems.extend(f"{row.get('call')} was not denied: {row.get('error')}" for row in baseline if not row.get("denied"))
    if not (report.get("ordinary") or {}).get("ok"):
        problems.append(f"two ordinary tagged displays did not complete wl_display.sync: {report.get('ordinary')}")
    forged = {row.get("name"): row for row in report.get("forged") or []}
    if set(forged) != expected:
        problems.append(f"forged-name cases {sorted(forged)} are not exactly {sorted(expected)}")
    for name, row in forged.items():
        if "outcome" not in row:
            problems.append(f"{name}: no recorded acquisition outcome")
        for control in row.get("controls_while_owned") or []:
            if not control.get("denied"):
                problems.append(f"{name}: owning it let {control.get('call')} through")
        if row.get("acquired") and len(row.get("controls_while_owned") or []) != 7:
            problems.append(f"{name}: acquired but its controls did not all run")
    return problems


def run(qmp, connect, out, record, display_bus):
    lane = Lane(qmp, connect, out, record, display_bus)
    try:
        lane.save("env.json", lane.app("app-env"))
        # First: no X11 client may have run before it.
        xwayland = lane.run_xwayland()
        record("V-XWAYLAND", not xwayland,
               "; ".join(xwayland)[:900] if xwayland else
               "no Xwayland before the first X11 client; a GDK_BACKEND=x11 GTK app starts it on demand, the "
               "session publishes the reserved DISPLAY, and its X11 window maps, takes focus and receives a key "
               "and a click (app-integration/xwayland.json)")
        failures = []
        for role in ("x11", "wayland"):
            try:
                failures.extend(lane.run_picker(role))
            except AppError as error:
                failures.append(f"{role}: {error}")
        record("V-PICKER", not failures,
               "; ".join(failures)[:900] if failures else
               "X11 and native Wayland GTK callers: 1100x700 allocation, Nautilus OpenFile/SaveFile "
               "cancel/accept centred modal children, exposed-parent clicks blocked, focus and input "
               "returned to the caller, bystander untouched (app-integration/picker-*.json)")
        gtk3 = []
        try:
            gtk3.extend(lane.run_picker("gtk3"))
        except AppError as error:
            gtk3.append(f"gtk3: {error}")
        record("V-GTK3-PORTAL", not gtk3,
               "; ".join(gtk3)[:900] if gtk3 else
               "GTK 3 Wayland caller: 1100x700 allocation, Nautilus OpenFile/SaveFile "
               "cancel/accept centred modal children, exposed-parent clicks blocked, focus and input "
               "returned to the caller, bystander untouched (app-integration/picker-gtk3.json)")
        locked = []
        for role in ("x11", "wayland"):
            try:
                locked.extend(lane.run_picker_locked(role))
            except AppError as error:
                locked.append(f"{role}: {error}")
        record("V-PICKER-LOCKED", not locked,
               "; ".join(locked)[:900] if locked else
               "X11 and native Wayland callers with an open Nautilus dialog: after loginctl lock-session real "
               "pointer and key input reaches neither the caller nor answers the picker; after unlock-session "
               "the dialog is still the focused modal child, Escape answers 1 and input returns "
               "(app-integration/picker-locked-*.json)")
        multi = []
        size = lane.run_screen_size(multi)
        sandbox = lane.run_sandbox()
        record("V-INTROSPECT-SCREEN", not size,
               "; ".join(size)[:900] if size else
               "Introspect ScreenSize equals the union of Mutter logical monitors and notifies once per "
               "change across virtio-gpu hotplug, rotation and unplug (app-integration/introspect-screen-size.json)")
        record("V-MULTI-OUTPUT", not multi,
               "; ".join(multi)[:900] if multi else
               "virtio-gpu hotplug: GNOME's one top bar stays across the primary output and none on the new one; "
               "a GTK window fullscreened on the new output fills it and survives its unplug on the remaining "
               "output, where the top bar hides while it is fullscreen (app-integration/multi-output.json)")
        record("V-INTROSPECT-SANDBOX", not sandbox,
               "; ".join(sandbox)[:900] if sandbox else
               "xdg-desktop-portal-gnome Background.GetAppState reports the Flatpak-sandboxed app, not an "
               "unsandboxed client claiming its app ID, and drops it on exit (app-integration/introspect-sandbox.json)")
        try:
            report = lane.app("app-service-boundary", timeout=120)
            lane.save("service-boundary.json", report)
            boundary = boundary_problems(report)
            acquired = sorted(r["name"] for r in report.get("forged", []) if r.get("acquired"))
            outcomes = ", ".join(f"{r['name']}={r.get('outcome')}" for r in report.get("forged", []))
        except AppError as error:
            boundary, acquired, outcomes = [str(error)], [], ""
        record("V-SERVICE-BOUNDARY", not boundary,
               "; ".join(boundary)[:900] if boundary else
               "the session user's ordinary app is denied typed ServiceChannel bootstrap (roles 1-3) and "
               "Introspect, ScreenCast, Screenshot and Screencast; two ordinary tagged displays complete "
               f"wl_display.sync; forged-name outcomes recorded: {outcomes}; names actually acquired "
               f"{acquired or 'none'}, each re-run against all capture controls (app-integration/service-boundary.json)")
        switch = lane.run_switch_monitor()
        record("V-SWITCH-MONITOR", not switch,
               "; ".join(switch)[:900] if switch else
               "with a hotplugged second head, real Super+P opens the shell's switch-monitor popup; P pressed "
               "until Mirror is selected and Super released applies Mirror (GetCurrentState: one logical "
               "monitor, both heads at the largest common mode), then Super+P applies Join Displays (side by "
               "side at their preferred modes), with no confirmation asked (app-integration/switch-monitor.json)")
    finally:
        lane.close()
