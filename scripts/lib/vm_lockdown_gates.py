"""Installed administrative lockdown gates on the marlin-vm lifecycle boot (#1209, P-ST-05),
and the lock screen's own settings keys (#365, P-ST-11).

Proves installed-image requirements that nested/xvfb tests could not cover alone:

  V-LOCKDOWN-SHOW-PASSWORD  live on the real lock screen's Password entry
                            (GtkPasswordEntry always reports role `password text`,
                            revealed or not, and has no text descendant, so the
                            entry's own role is the masked signal in every state;
                            the reveal itself is the entry's exposed text, one
                            repeated invisible character while masked and clear
                            text once revealed, and that is what the gate waits
                            on. The peek control's label flipping `Show Text` ->
                            `Hide Text` on click is the control's announced
                            state and is reported alongside it, not the reveal
                            proof: a label that never flips while the text
                            reveals is a stale announcement, not a failed
                            reveal):
                            clicking the peek icon reveals the typed text,
                            flipping `disable-show-password` true hides the icon and
                            re-masks text (`password text`) live, clicking the old
                            spot keeps it masked, and resetting restores the icon
                            with its `Show Text` label.
  V-LOCKDOWN-USER-SWITCH    with a second account present (`tuna-zz-switch`) so
                            AccountsService reports HasMultipleUsers=true on seat0:
                            `Switch User…` shows in the power menu and `Log in as
                            another user` shows on the lock screen; flipping
                            `disable-user-switching` true hides both live (even while
                            locked or with the menu open), and resetting restores both.
  V-LOCK-BACKGROUND-COLORS  P-ST-11: org.gnome.desktop.screensaver's
                            picture-options none, primary-color, secondary-color
                            and color-shading-type on the locked framebuffer,
                            dimmed and live, over a magenta desktop whose colours
                            must never show for them.
  V-LOCK-POWER-MENU         P-ST-11: the lock screen's Power offers Suspend
                            alone at the default and Restart… and Power Off… too
                            while restart-enabled is true, live; its rows open by
                            a click and Escape closes them. Suspend is never
                            pressed. Restart… asks on the lock surface and is
                            always cancelled: confirming it, or letting its 60 s
                            run out, would reboot the lane's guest.
  V-LOCKDOWN                after V-LOGOUT, logs back into a fresh session under an
                            administrator-locked dconf system database
                            (`/etc/dconf/profile/user` + `/etc/dconf/db/tuna-vm-lockdown.d/`
                            with `locks/`) locking all six desktop lockdown keys:
                            `gsettings writable` is false and `gsettings set` is refused
                            for every key; `disable-lock-screen` hides Lock Screen and
                            refuses Super+L and `org.gnome.ScreenSaver.Lock`;
                            `disable-log-out` hides Log Out…/Restart…/Power Off… (keeps
                            Suspend) and refuses `CanShutdown`/`Logout`;
                            `disable-user-switching` hides `Switch User…` despite
                            multiple users; `disable-command-line` refuses Alt+F2;
                            `disable-save-to-disk` keeps Shift+Print on clipboard only,
                            refuses the installed `xdg-desktop-portal-gnome` identity on
                            `org.gnome.Shell.Screenshot.Screenshot`, and refuses live
                            screencast starts (`Screencast Failed to Start` and
                            `org.gnome.Shell.Screencast` `AccessDenied`).

Observations are pure functions, tested in scripts/tests/test_vm_lockdown_gates.py.
"""
import os
import time

from vm_desktop_gates import (BLUE, CORNERS, CROSSFADE_SECONDS, GateError, Gates, HEIGHT, RED, WIDTH, YELLOW,
                              inside)
from vm_shell_gates import find_nodes, focused_node, has

GATES = ("V-LOCKDOWN-SHOW-PASSWORD", "V-LOCKDOWN-USER-SWITCH", "V-LOCK-BACKGROUND-COLORS", "V-LOCK-POWER-MENU",
         "V-LOCKDOWN")
# V-LOCK-BACKGROUND-COLORS, as the nested G-LOCK-BACKGROUND-COLORS: points left
# and right of the clock and prompt, below the top bar and inside the bottom
# buttons' 32 px margin; the background is multiplied by crates/wallpaper's
# LOCK_BRIGHTNESS; the tolerance covers a sample's distance from its gradient
# stop and the blur.
LOCK_POINTS = dict(zip(CORNERS, ((10, 80), (10, HEIGHT - 10), (WIDTH - 10, HEIGHT - 10))))
LOCK_BRIGHTNESS, LOCK_TOLERANCE = 0.65, 26
LOCK_COLOR_KEYS = ("primary-color", "secondary-color", "color-shading-type", "picture-options")
POWER_ROWS = ("Suspend", "Restart…", "Power Off…")
CARD_TEXT = "automatically in"
LOCKDOWN_KEYS = (
    "disable-command-line",
    "disable-lock-screen",
    "disable-log-out",
    "disable-save-to-disk",
    "disable-show-password",
    "disable-user-switching",
)


# ---- observations (scripts/tests/test_vm_lockdown_gates.py) ----------------

def password_entry_problems(before, revealed, locked, blocked, restored):
    """Validate the five observations of V-LOCKDOWN-SHOW-PASSWORD.

    GtkPasswordEntry always reports role "password text" and has no text
    descendant, so the entry's own role is the masked signal in every
    state. The reveal is the entry's exposed text going from one repeated
    invisible character to clear text; the peek label flip is the control's
    announced state and is reported alongside it, not the reveal proof. A label
    that never flips while the text reveals is a stale announcement, not a
    failed reveal, so it is not a problem here; the evidence JSON keeps the
    label for every step so a stale one stays visible.
    """
    problems = []
    if not before.get("found") or before.get("text_role") != "password text" or not before.get("peek_showing"):
        problems.append(f"initial lock prompt lacked a masked entry with peek icon: {before}")
    if "show text" not in (before.get("peek_label") or "").lower():
        problems.append(f"initial peek icon lacked its Show Text label: {before}")
    ext = before.get("peek_extents")
    if not (isinstance(ext, list) and len(ext) == 4 and ext[2] > 0 and ext[3] > 0):
        problems.append(f"initial peek icon has invalid extents: {ext}")
    if not before.get("text_masked"):
        problems.append(f"initial entry did not hold masked typed text: {before}")
    if not revealed.get("text_revealed"):
        problems.append(f"clicking peek icon did not reveal password (exposed text stayed masked): {revealed}")
    if revealed.get("text_role") != "password text" or not revealed.get("peek_showing"):
        problems.append(f"revealed entry changed role or lost its peek icon: {revealed}")
    if locked.get("text_role") != "password text" or locked.get("peek_showing") or not locked.get("text_masked"):
        problems.append(f"disable-show-password did not hide icon and re-mask text: {locked}")
    if blocked.get("text_role") != "password text" or blocked.get("peek_showing") or not blocked.get("text_masked"):
        problems.append(f"password revealed while disable-show-password was true: {blocked}")
    if not restored.get("peek_showing") or restored.get("text_role") != "password text" or not restored.get("text_masked"):
        problems.append(f"resetting disable-show-password did not restore masked peek icon: {restored}")
    if "show text" not in (restored.get("peek_label") or "").lower():
        problems.append(f"resetting disable-show-password did not restore the peek icon's Show Text label: {restored}")
    return problems


def dconf_lock_problems(verified):
    """Every desktop lockdown key is locked true and refuses user gsettings writes."""
    problems = []
    if not verified.get("profile_exists") or not verified.get("db_exists"):
        problems.append("dconf profile or compiled system database missing")
    keys = verified.get("keys") or {}
    for key in LOCKDOWN_KEYS:
        info = keys.get(key)
        if not isinstance(info, dict):
            problems.append(f"{key}: missing verification record")
            continue
        if info.get("writable") is not False:
            problems.append(f"{key}: still writable under locked dconf")
        if info.get("value") != "true":
            problems.append(f"{key}: expected true, got {info.get('value')!r}")
        if info.get("set_refused") is not True:
            problems.append(f"{key}: gsettings set was not refused")
    return problems


def lockdown_menu_problems(nodes):
    """Under locked disable-log-out and disable-user-switching, only Suspend remains."""
    problems = []
    for label in ("Log Out…", "Restart…", "Power Off…", "Switch User…"):
        if has(nodes, label, "Top Bar"):
            problems.append(f"{label!r} still showing in the power menu under locked policy")
    if not has(nodes, "Suspend", "Top Bar"):
        problems.append("'Suspend' missing from the power menu under disable-log-out")
    return problems


def lockdown_probes_problems(probes):
    """Validate D-Bus and installed-portal refusals under locked dconf."""
    problems = []
    lock_res = probes.get("screensaver_lock") or {}
    if lock_res.get("rc", 0) == 0:
        problems.append("org.gnome.ScreenSaver.Lock succeeded under disable-lock-screen")
    can_sd = probes.get("can_shutdown") or {}
    if can_sd.get("rc") != 0 or "false" not in (can_sd.get("out") or "").lower():
        problems.append(f"SessionManager.CanShutdown did not answer false: {can_sd}")
    logout_res = probes.get("logout") or {}
    if logout_res.get("rc", 0) == 0:
        problems.append("SessionManager.Logout succeeded under disable-log-out")
    cast_dbus = probes.get("screencast_dbus") or {}
    if cast_dbus.get("rc", 0) == 0 or "AccessDenied" not in (cast_dbus.get("out") or ""):
        problems.append(f"org.gnome.Shell.Screencast.Screencast not refused AccessDenied: {cast_dbus}")
    portal = probes.get("portal_screenshot") or {}
    out = portal.get("output") or ""
    if (portal.get("rc") != 0
            or not out.startswith("error org.freedesktop.DBus.Error.AccessDenied ")
            or "Saving to disk is disabled" not in out):
        problems.append(f"portal Screenshot not refused with Saving to disk is disabled: {portal}")
    if portal.get("file_created"):
        problems.append("refused portal Screenshot created an output file")
    scene = probes.get("scene") or {}
    if scene.get("locked") is not False:
        problems.append("session locked despite disable-lock-screen")
    if scene.get("lock_screen_allowed") is not False:
        problems.append("compositor lock_screen_allowed stayed true under locked dconf")
    return problems


def lockdown_save_to_disk_problems(before, after_shot, after_cast, serial_after_shot, serial_after_cast, notify_nodes):
    """Validate Shift+Print clipboard-only capture and live screencast refusal."""
    problems = []
    if "screenshot kept on the clipboard (disable-save-to-disk)" not in serial_after_shot:
        problems.append("Shift+Print did not log clipboard-only screenshot under disable-save-to-disk")
    if after_shot.get("screenshots") != before.get("screenshots"):
        problems.append("Shift+Print wrote a screenshot file under disable-save-to-disk")
    if before.get("gst_launch"):
        if "screencast did not start: Saving to disk is disabled" not in serial_after_cast:
            problems.append("Screenshot UI screencast start was not refused with Saving to disk is disabled")
        if after_cast.get("screencasts") != before.get("screencasts"):
            problems.append("refused screencast wrote a .webm file")
        if after_cast.get("pipewire_capture_nodes"):
            problems.append(f"refused screencast left PipeWire node(s): {after_cast['pipewire_capture_nodes']}")
        if not has(notify_nodes, "Screencast Failed to Start"):
            problems.append("'Screencast Failed to Start' notification did not appear")
    return problems


# ---- live runners -----------------------------------------------------------

def _focus_and_press(gates, matches, frames=("Top Bar",), limit=40):
    for _ in range(limit):
        dump = gates.guest("gates-a11y", *frames)
        if focused_node(dump["nodes"], matches):
            gates.qmp.keys("ret")
            return dump
        gates.qmp.keys("tab")
        time.sleep(0.1)
    raise GateError("Tab did not focus target control")


def _see(gates, predicate, message, *frames, timeout=15, interval=0.35):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = gates.guest("gates-a11y", *frames)
        if predicate(last["nodes"]):
            return last
        time.sleep(interval)
    gates.save(f"lockdown-see-timeout-{len(gates.log):03d}.json", last)
    raise GateError(message)


def _wait_password(gates, predicate, timeout, message):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = gates.guest("gates-password-entry")
        if predicate(last):
            return last
        time.sleep(0.2)
    gates.save(f"password-timeout-{len(gates.log):03d}.json", {"message": message, "last": last})
    raise GateError(message)


def _unlock_session(gates):
    """Unlock the fixture session with the test password if currently locked."""
    if gates.state()["scene"].get("locked") is False:
        return
    gates.qmp.keys("esc")
    time.sleep(0.5)
    gates.qmp.click(WIDTH // 2, HEIGHT * 3 // 4)
    time.sleep(0.8)
    gates.qmp.type_text("tuna")
    gates.qmp.keys("ret")
    gates.wait(lambda v: v["scene"].get("locked") is False, 20, "session did not unlock with test password")


def _open_power_menu(gates):
    gates.qmp.keys("meta_l", "s")
    _see(gates, lambda n: has(n, "Power Off Menu", "Top Bar"), "Super+S did not show quick settings", "Top Bar")
    _focus_and_press(gates, lambda n: n.get("name") == "Power Off Menu", frames=("Top Bar",))
    return _see(gates, lambda n: has(n, "Suspend", "Top Bar"), "Power Off Menu did not open", "Top Bar")


def _run_show_password(gates):
    try:
        gates.qmp.keys("meta_l", "l")
        gates.wait(lambda v: v["scene"].get("locked") is True, 15, "Super+L did not lock session")
        time.sleep(0.8)
        gates.qmp.click(WIDTH // 2, HEIGHT * 3 // 4)
        _wait_password(
            gates,
            lambda s: s.get("found") and s.get("peek_showing"),
            15,
            "lock screen Password entry with peek icon did not appear",
        )
        gates.qmp.type_text("secret")
        time.sleep(0.3)
        before = gates.guest("gates-password-entry")
        ext = before.get("peek_extents") or [0, 0, 0, 0]
        if len(ext) == 4 and ext[2] > 0 and ext[3] > 0:
            gates.qmp.click(ext[0] + ext[2] // 2, ext[1] + ext[3] // 2)
        revealed = _wait_password(
            gates,
            lambda s: s.get("text_revealed") is True,
            10,
            "clicking peek icon did not reveal password",
        )
        gates.guest("gates-lockdown-setting", "set", "disable-show-password", "true")
        locked = _wait_password(
            gates,
            lambda s: s.get("text_role") == "password text" and not s.get("peek_showing"),
            10,
            "disable-show-password did not hide peek icon and re-mask text live",
        )
        if len(ext) == 4 and ext[2] > 0 and ext[3] > 0:
            gates.qmp.click(ext[0] + ext[2] // 2, ext[1] + ext[3] // 2)
            time.sleep(0.4)
        blocked = gates.guest("gates-password-entry")
        gates.guest("gates-lockdown-setting", "reset", "disable-show-password")
        restored = _wait_password(
            gates,
            lambda s: s.get("peek_showing") and s.get("text_role") == "password text",
            10,
            "resetting disable-show-password did not restore peek icon",
        )
        evidence = {"before": before, "revealed": revealed, "locked": locked, "blocked": blocked, "restored": restored}
        gates.save("show-password.json", evidence)
        problems = password_entry_problems(before, revealed, locked, blocked, restored)
        if problems:
            raise GateError("; ".join(problems))
        label_note = ""
        if "hide text" not in (revealed.get("peek_label") or "").lower():
            label_note = " (peek label stayed on Show Text while the text revealed; stale announcement, see show-password.json)"
        return ("real lock screen Password entry revealed on peek click, re-masked and hid peek icon live "
                "under disable-show-password, stayed masked on click, and restored on reset "
                f"(lockdown-gates/show-password.json){label_note}")
    finally:
        try:
            gates.guest("gates-lockdown-setting", "reset", "disable-show-password")
        finally:
            _unlock_session(gates)


def _run_user_switch(gates):
    try:
        fixture = gates.guest("gates-switch-user-fixture", "start", timeout=30)
        if not fixture.get("has_multiple_users"):
            raise GateError(f"AccountsService did not report HasMultipleUsers: {fixture}")

        # 1. Power menu Switch User… row appears with multiple users, hides live when locked down, restores on reset.
        menu_open = _open_power_menu(gates)
        if not has(menu_open["nodes"], "Switch User…", "Top Bar"):
            raise GateError("Switch User… missing from power menu with multiple users")
        gates.guest("gates-lockdown-setting", "set", "disable-user-switching", "true")
        menu_locked = _see(gates, lambda n: not has(n, "Switch User…", "Top Bar"),
                           "disable-user-switching did not hide Switch User… live in open power menu", "Top Bar")
        gates.guest("gates-lockdown-setting", "reset", "disable-user-switching")
        menu_restored = _see(gates, lambda n: has(n, "Switch User…", "Top Bar"),
                             "resetting disable-user-switching did not restore Switch User… live", "Top Bar")
        gates.qmp.keys("esc")
        time.sleep(0.4)

        # 2. Unlock dialog "Log in as another user" follows disable-user-switching live while locked.
        gates.qmp.keys("meta_l", "l")
        gates.wait(lambda v: v["scene"].get("locked") is True, 15, "Super+L did not lock session")
        time.sleep(0.8)
        gates.qmp.click(WIDTH // 2, HEIGHT * 3 // 4)
        lock_shown = _see(gates, lambda n: has(n, "Log in as another user", "Lock Screen"),
                          "'Log in as another user' missing on lock screen", "Lock Screen")
        gates.guest("gates-lockdown-setting", "set", "disable-user-switching", "true")
        lock_hidden = _see(gates, lambda n: not has(n, "Log in as another user", "Lock Screen"),
                           "disable-user-switching did not hide 'Log in as another user' live while locked",
                           "Lock Screen")
        gates.guest("gates-lockdown-setting", "reset", "disable-user-switching")
        lock_restored = _see(gates, lambda n: has(n, "Log in as another user", "Lock Screen"),
                             "resetting disable-user-switching did not restore 'Log in as another user' live",
                             "Lock Screen")
        gates.save("user-switch.json", {
            "fixture": fixture,
            "menu_open": len(menu_open["nodes"]),
            "menu_locked": len(menu_locked["nodes"]),
            "menu_restored": len(menu_restored["nodes"]),
            "lock_shown": find_nodes(lock_shown["nodes"], "Log in as another user", "Lock Screen"),
            "lock_hidden": len(lock_hidden["nodes"]),
            "lock_restored": find_nodes(lock_restored["nodes"], "Log in as another user", "Lock Screen"),
        })
        return ("with second account tuna-zz-switch (HasMultipleUsers=true), power menu Switch User… and "
                "lock-screen 'Log in as another user' both hide live under disable-user-switching and restore "
                "on reset (lockdown-gates/user-switch.json)")
    finally:
        try:
            gates.guest("gates-lockdown-setting", "reset", "disable-user-switching")
        finally:
            try:
                _unlock_session(gates)
            finally:
                gates.qmp.keys("esc")
                gates.guest("gates-switch-user-fixture", "stop", timeout=30)


def _wake_lock(gates):
    """Real pointer motion, off the controls: it lights off the lock's black
    lightbox and keeps the idle blank of gnome-settings-daemon away. Two
    points, as one of them may be where the pointer already is."""
    gates.move(WIDTH // 2, HEIGHT // 2)
    gates.move(WIDTH // 2 + 4, HEIGHT // 2)


def _lock_lit(gates):
    """Lock by Super+L and wait out the manual lock's fade to black: motion
    before the fade begins does not stop it, so the pointer moves only after."""
    def phase(value):
        return (value["scene"].get("manual_fade") or {}).get("phase")
    gates.qmp.keys("meta_l", "l")
    gates.wait(lambda v: v["scene"].get("locked") is True, 15, "Super+L did not lock session")
    gates.wait(lambda v: phase(v) in ("lit", "off"), 10, "the manual lock's fade never settled")
    _wake_lock(gates)
    gates.wait(lambda v: phase(v) == "off", 5, "moving the pointer did not light off the lock's black")


def _still_locked(gates, when):
    if gates.state()["scene"].get("locked") is not True:
        raise GateError(f"the session did not stay locked {when}")


def _run_lock_background_colors(gates):
    """The nested G-LOCK-BACKGROUND-COLORS on the installed session."""
    desktop = gates.guest("gates-appearance", "get")
    lock = gates.guest("gates-screensaver", "get")
    evidence = {"desktop": desktop, "lock": lock, "points": LOCK_POINTS}

    def lock_keys(**values):
        for key, value in values.items():
            gates.guest("gates-screensaver", "set", key.replace("_", "-"), value)

    def painted(label, colors, message):
        _wake_lock(gates)
        want = {name: tuple(round(channel * LOCK_BRIGHTNESS) for channel in color)
                for name, color in zip(CORNERS, colors)}
        gates.painted(evidence, f"lock-{label}", LOCK_POINTS, want, message, LOCK_TOLERANCE)
        _still_locked(gates, f"through {label}")
    try:
        # The lock screen clears to the desktop's colour until its own is ready.
        gates.set_appearance(primary_color="#ff00ff", secondary_color="#ff00ff", color_shading_type="solid",
                             picture_options="none")
        _lock_lit(gates)
        lock_keys(color_shading_type="solid", primary_color="#ff0000", picture_options="none")
        painted("solid", (RED, RED, RED), "solid shading did not paint the lock's primary-color red")
        lock_keys(secondary_color="#00ff00")
        time.sleep(CROSSFADE_SECONDS)  # nothing should repaint: leave a wrong one time to show
        painted("solid-secondary", (RED, RED, RED), "secondary-color changed a solid lock background")
        lock_keys(primary_color="#ffff00")
        painted("solid-primary", (YELLOW, YELLOW, YELLOW), "a live primary-color change did not repaint yellow")
        lock_keys(primary_color="#ff0000", secondary_color="#0000ff", color_shading_type="horizontal")
        painted("horizontal", (RED, RED, BLUE), "horizontal shading did not run red to blue from left to right")
        lock_keys(color_shading_type="vertical")
        painted("vertical", (RED, BLUE, BLUE), "vertical shading did not run red to blue from top to bottom")
    finally:
        gates.save("lock-background-colors.json", evidence)
        gates.unwind(*[lambda key=key: gates.guest("gates-screensaver", "restore", key) for key in LOCK_COLOR_KEYS],
                     *[lambda key=key: gates.guest("gates-appearance", "set", key, desktop[key])
                       for key in LOCK_COLOR_KEYS],
                     lambda: _unlock_session(gates))
    restored = {"desktop": gates.guest("gates-appearance", "get"), "lock": gates.guest("gates-screensaver", "get")}
    if restored != {"desktop": desktop, "lock": lock}:
        raise GateError(f"the background settings did not come back: {restored}")
    return ("on the installed framebuffer, locked throughout over a magenta desktop, the lock screen without a picture "
            "paints its own primary-color dimmed under solid shading and ignores secondary-color, a live primary-color "
            "change repaints, and horizontal and vertical shading run between its two colours on their own axis "
            "(lockdown-gates/background-lock-*.png, lock-background-colors.json)")


def _card_up(nodes):
    return any(CARD_TEXT in (n.get("name") or "") for n in nodes)


def _lock_click(gates, dump, name):
    """Click the lock screen's control `name` where AT-SPI says it is. A lock
    surface covers the output from its origin, so window extents are screen ones."""
    for node in find_nodes(dump["nodes"], name, "Lock Screen"):
        x, y, w, h = node["extents"]
        point = (x + w // 2, y + h // 2)
        if w > 0 and h > 0 and inside(point, (0, 0, WIDTH, HEIGHT)):
            gates.qmp.click(*point)
            return
    raise GateError(f"{name!r} has no usable extents on the lock screen")


def _cancel_card(gates):
    """Escape, which cancels the end-session confirmation wherever it is
    drawn, until none shows."""
    for _ in range(5):
        gates.qmp.keys("esc")
        time.sleep(0.5)
        if not _card_up(gates.guest("gates-a11y")["nodes"]):
            return
    raise GateError("an end-session confirmation is still counting down")


def _run_lock_power_menu(gates):
    """The nested G-LOCK-POWER-MENU's rows and Cancel on the installed session.
    Suspend is never pressed: it would put the lane's guest to sleep."""
    evidence = {"original": gates.guest("gates-screensaver", "get")}
    if evidence["original"]["restart-enabled"] != "false":
        raise GateError("restart-enabled is not at its default, false")
    asked = False  # Restart… was pressed and its confirmation is not known to be gone

    def see(label, predicate, message, timeout=15):
        # Every wait is on the lock screen: an empty tree must not pass for a hidden control.
        dump = _see(gates, lambda n: has(n, "Lock Screen", "Lock Screen") and predicate(n), message,
                    "Lock Screen", timeout=timeout)
        evidence[label] = dump["nodes"]
        return dump

    def rows(nodes):
        return [row for row in POWER_ROWS if has(nodes, row, "Lock Screen")]

    def closed(dump_nodes):
        return has(dump_nodes, "Power", "Lock Screen") and not rows(dump_nodes)

    def only_suspend(label, shown, when):
        """Open the rows from `shown`, find Suspend alone, close them by Escape."""
        _wake_lock(gates)
        _lock_click(gates, shown, "Power")
        see(f"{label}-open", lambda n: rows(n) == ["Suspend"], f"{when} did not offer Suspend alone")
        gates.qmp.keys("esc")
        see(f"{label}-escape", closed, "Escape left the power rows showing")
        _still_locked(gates, "after Escape")

    def cancel_if_asked():
        if asked:
            _cancel_card(gates)
    try:
        _lock_lit(gates)
        default = see("default", closed, "Power, with its rows closed, did not show with restart-enabled at its default")
        only_suspend("default", default, "restart-enabled at its default")
        gates.guest("gates-screensaver", "set", "restart-enabled", "true")
        shown = see("enabled", closed, "restart-enabled true did not leave Power, with its rows closed")
        _wake_lock(gates)
        _lock_click(gates, shown, "Power")
        see("open", lambda n: rows(n) == list(POWER_ROWS), "restart-enabled true did not add Restart… and Power Off… to the rows")
        gates.frame("lock-power-rows")
        gates.qmp.keys("esc")
        escaped = see("escape", closed, "Escape left the power rows showing")
        _still_locked(gates, "after Escape")
        _wake_lock(gates)
        _lock_click(gates, escaped, "Power")
        opened = see("reopened", lambda n: rows(n) == list(POWER_ROWS), "the power rows did not reopen")
        asked = True
        _lock_click(gates, opened, "Restart…")
        card = see("confirmation", lambda n: any("will restart automatically in" in (x.get("name") or "") for x in n)
                   and has(n, "Cancel", "Lock Screen"), "Restart… showed no confirmation on the lock screen")
        gates.frame("lock-power-confirm")
        _lock_click(gates, card, "Cancel")
        see("cancelled", lambda n: not _card_up(n), "Cancel left the confirmation up", timeout=10)
        asked = False
        _still_locked(gates, "after Cancel")
        gates.guest("gates-screensaver", "restore", "restart-enabled")
        reset = see("reset", closed, "Power did not stay after restart-enabled was reset")
        only_suspend("reset", reset, "restart-enabled reset")
        _still_locked(gates, "after the reset")
    finally:
        # A confirmation that comes late, or outlives the lock, moves to the
        # desktop with its countdown: look again once unlocked.
        gates.unwind(cancel_if_asked,
                     lambda: gates.guest("gates-screensaver", "restore", "restart-enabled"),
                     lambda: _unlock_session(gates),
                     cancel_if_asked,
                     lambda: gates.save("lock-power-menu.json", evidence))
    return ("on the installed lock screen Power offers Suspend alone by default, and restart-enabled adds Restart… and "
            "Power Off… live; a click opens the rows, Escape closes them, and Restart… counts down on the lock surface "
            "until Cancel takes it away, the session locked throughout; Suspend is not pressed "
            "(lockdown-gates/lock-power-*.png, lock-power-menu.json)")


def run_live(qmp, agent, out, record, read_ppm):
    """Run live Session 1 lockdown gates (peek icon, user switching and the lock screen's own keys)."""
    gates = Gates(qmp, agent, out, record, read_ppm, name="lockdown-gates")
    gates.gate("V-LOCKDOWN-SHOW-PASSWORD", lambda: _run_show_password(gates))
    gates.gate("V-LOCKDOWN-USER-SWITCH", lambda: _run_user_switch(gates))
    gates.gate("V-LOCK-BACKGROUND-COLORS", lambda: _run_lock_background_colors(gates))
    gates.gate("V-LOCK-POWER-MENU", lambda: _run_lock_power_menu(gates))
    gates.save("live-steps.json", gates.log)


def run_locked_dconf(qmp, agent_path, out, serial_path, record, read_ppm, *,
                     await_login, read_text, drm_re, shell_re, guest_agent_cls):
    """After V-LOGOUT, boot a fresh GDM session under an administrator-locked dconf
    system database and prove all six lockdown keys and live refusals (V-LOCKDOWN)."""
    agent = guest_agent_cls(agent_path)
    gates = Gates(qmp, agent, out, record, read_ppm, name="lockdown-gates")
    installed_dconf = False
    created_user = False
    try:
        def body():
            nonlocal installed_dconf, created_user
            verified = gates.guest("gates-dconf-lockdown", "install", timeout=150)
            installed_dconf = True
            problems = dconf_lock_problems(verified)
            if problems:
                raise GateError("; ".join(problems))

            # Log back in as tuna-test through the real GDM greeter so the entire
            # desktop session starts under the locked system dconf profile.
            offset = len(read_text(serial_path))
            qmp.keys("esc")
            time.sleep(1.5)
            qmp.keys("ret")
            time.sleep(2.0)
            qmp.type_text("tuna")
            qmp.keys("ret")
            started, login_info = await_login(agent, time.monotonic() + 60)
            if not started:
                raise GateError(f"GDM re-login under locked dconf did not start Tuna Desktop: {login_info}")
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline:
                chunk = read_text(serial_path)[offset:]
                if drm_re.search(chunk) and shell_re.search(chunk):
                    break
                time.sleep(1)
            else:
                raise GateError("re-logged session never printed drm output and keybindings lines")
            time.sleep(6)
            qmp.keys("esc")
            time.sleep(2)

            # Second account so Switch User… would otherwise appear in the power menu.
            fixture = gates.guest("gates-switch-user-fixture", "start", timeout=30)
            created_user = True
            if not fixture.get("has_multiple_users"):
                raise GateError(f"AccountsService did not report HasMultipleUsers under locked dconf: {fixture}")

            # 1. Verify dconf locks inside the live session.
            session_verified = gates.guest("gates-dconf-lockdown", "verify", timeout=150)
            problems.extend(dconf_lock_problems(session_verified))

            # 2. disable-lock-screen: Lock Screen hidden in Quick Settings, Super+L refused,
            #    idle_timeout_ms disabled (>1e18).
            qmp.keys("meta_l", "s")
            qs = _see(gates, lambda n: has(n, "Power Off Menu", "Top Bar"),
                      "Super+S did not open quick settings under locked dconf", "Top Bar")
            if has(qs["nodes"], "Lock Screen", "Top Bar"):
                problems.append("Lock Screen button still showing under locked disable-lock-screen")
            _focus_and_press(gates, lambda n: n.get("name") == "Power Off Menu", frames=("Top Bar",))
            menu = _see(gates, lambda n: has(n, "Suspend", "Top Bar"),
                        "Power Off Menu did not open under locked dconf", "Top Bar")
            problems.extend(lockdown_menu_problems(menu["nodes"]))
            qmp.keys("esc")
            time.sleep(0.5)

            lock_offset = len(read_text(serial_path))
            qmp.keys("meta_l", "l")
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                if "lock shortcut refused by administrator policy" in read_text(serial_path)[lock_offset:]:
                    break
                time.sleep(0.25)
            else:
                problems.append("Super+L was not refused by administrator policy under locked dconf")

            # 3. disable-command-line: Alt+F2 refused.
            cmd_offset = len(read_text(serial_path))
            qmp.keys("alt", "f2")
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                if "run dialog refused by administrator policy" in read_text(serial_path)[cmd_offset:]:
                    break
                time.sleep(0.25)
            else:
                problems.append("Alt+F2 was not refused by administrator policy under locked dconf")
            if has(gates.guest("gates-a11y")["nodes"], "Run a Command"):
                problems.append("Run a Command dialog opened under locked disable-command-line")

            # 4. D-Bus & portal refusals (ScreenSaver.Lock, SessionManager, Screencast D-Bus,
            #    installed xdg-desktop-portal-gnome Screenshot refusal).
            probes = gates.guest("gates-lockdown-probes", timeout=40)
            problems.extend(lockdown_probes_problems(probes))

            # 5. disable-save-to-disk: Shift+Print clipboard-only & live Screenshot UI screencast refusal.
            media_before = gates.guest("gates-media-state", timeout=20)
            shot_offset = len(read_text(serial_path))
            qmp.keys("shift", "sysrq")
            deadline = time.monotonic() + 12
            while time.monotonic() < deadline:
                if "screenshot kept on the clipboard (disable-save-to-disk)" in read_text(serial_path)[shot_offset:]:
                    break
                time.sleep(0.25)
            time.sleep(0.8)
            serial_after_shot = read_text(serial_path)[shot_offset:]
            media_after_shot = gates.guest("gates-media-state", timeout=20)

            serial_after_cast = ""
            media_after_cast = media_after_shot
            notify_nodes = []
            if media_before.get("gst_launch"):
                cast_offset = len(read_text(serial_path))
                qmp.keys("ctrl", "shift", "alt", "r")
                _see(gates, lambda n: has(n, "Capture", "Screenshot"),
                     "Ctrl+Shift+Alt+R did not open Screenshot UI in screencast mode", "Screenshot")
                qmp.keys("ret")
                deadline = time.monotonic() + 12
                while time.monotonic() < deadline:
                    if "screencast did not start: Saving to disk is disabled" in read_text(serial_path)[cast_offset:]:
                        break
                    time.sleep(0.25)
                time.sleep(0.8)
                serial_after_cast = read_text(serial_path)[cast_offset:]
                media_after_cast = gates.guest("gates-media-state", timeout=20)
                if has(gates.guest("gates-a11y", "Top Bar")["nodes"], "Stop Screencast", "Top Bar"):
                    problems.append("Stop Screencast indicator showed under locked disable-save-to-disk")
                qmp.keys("meta_l", "v")
                try:
                    notify_dump = _see(gates, lambda n: has(n, "Screencast Failed to Start"),
                                       "'Screencast Failed to Start' notification did not appear", timeout=8)
                    notify_nodes = notify_dump["nodes"]
                except GateError:
                    notify_nodes = gates.guest("gates-a11y")["nodes"]
                qmp.keys("esc")

            problems.extend(lockdown_save_to_disk_problems(
                media_before, media_after_shot, media_after_cast,
                serial_after_shot, serial_after_cast, notify_nodes,
            ))

            gates.save("locked-dconf.json", {
                "verified": session_verified,
                "probes": probes,
                "media_before": media_before,
                "media_after_shot": media_after_shot,
                "media_after_cast": media_after_cast,
            })
            if problems:
                raise GateError("; ".join(problems))
            return ("administrator-locked dconf system database (/etc/dconf/db/tuna-vm-lockdown.d + locks/) "
                    "locks all 6 lockdown keys (non-writable, gsettings set refused), hides Lock Screen/"
                    "Log Out…/Restart…/Power Off…/Switch User…, keeps Suspend, refuses Super+L, "
                    "ScreenSaver.Lock, Alt+F2, installed portal org.gnome.Shell.Screenshot, and live "
                    "screencasts, while keeping Shift+Print clipboard-only (lockdown-gates/locked-dconf.json)")

        gates.gate("V-LOCKDOWN", body)
    finally:
        try:
            if created_user:
                agent.run("gates-switch-user-fixture", "stop", timeout=30)
        finally:
            try:
                if installed_dconf:
                    agent.run("gates-dconf-lockdown", "remove", timeout=30)
            finally:
                gates.save("locked-steps.json", gates.log)
                agent.close()
