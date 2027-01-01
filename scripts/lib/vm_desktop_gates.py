"""Installed desktop gates on the marlin-vm lifecycle boot.

The installed-image proof of rows the nested session already passes:

  V-CURSOR             P-IN-03  a GTK entry's text cursor shape, cursor-size
                                48 live (redrawn scaled by 48/24 as Mutter
                                does), and locate-pointer's ripple at the
                                pointer after a lone Ctrl tap
  V-APP-POPOVER        P-WM-06  an app's menu popover (an xdg_popup) opens on
                                a click and an outside click on another
                                client dismisses it; that press is consumed
  V-WINDOW-BUTTONS     P-WM-05  GTK's own maximize, restore, minimize and
                                close title buttons; Alt+Tab restores
  V-MINIMIZE-ANIMATION P-AN-03  GNOME 51's minimize: with the overview
                                closed, Super+H runs the 400 ms minimize
                                (times the session's
                                GNOME_SHELL_SLOWDOWN_FACTOR) frame by frame to
                                the monitor's leading corner, not the dash
                                icon published earlier; with the overview open
                                the window's own minimize request completes at
                                once with no frame (GNOME's _shouldAnimate);
                                activation runs each restore
  V-MOTION-POLICY      P-AN-01  GNOME's motion preferences applied live in the
                                running session: full motion minimizes with
                                fade and movement, reduced motion fades in
                                place and restores at once, animations off
                                minimizes at once with no frame, and full
                                animates again
  V-TRAY               P-TR-01  a StatusNotifierItem shows in the top bar with
                                its tooltip, a click opens its menu, and it
                                leaves when the item exits
  V-A11Y-CLIENT        P-A11Y-05 an external GTK client (a separate process,
                                reading Gtk.Settings) follows the session's
                                enable-animations preference live, false then
                                true, in step with the compositor's own state
  V-A11Y-RESTART       P-A11Y-05 the always-shown accessibility menu and a row
                                toggled in it outlive one shell restart (Alt+F2
                                `r`), windows untouched; a GTK3 client then
                                follows enable-animations as V-A11Y-CLIENT's does
  V-A11Y-FOCUS         P-A11Y-05 keyboard-focus-visible-timeout through GTK's own
                                gtk-keyboard-focus-visible-timeout property:
                                Ctrl+Alt+Tab, Tab and Shift+Tab light exactly the
                                focused top bar control, and the fill clears at
                                3 s by default, at 2 and 5 s when set and never
                                at 0, live, with keyboard focus kept
  V-NIGHT-LIGHT        P-DS-01 an installed framebuffer's 2700 K Night Light
                                pixels against GNOME 51's colord reference
  V-BACKGROUND-COLORS  P-ST-11 the desktop background's primary-color,
                                secondary-color and color-shading-type on
                                framebuffer pixels of an empty workspace:
                                hidden by the image's own opaque picture, then
                                solid, horizontal and vertical without one,
                                repainted live; every original is restored
  V-BACKGROUND-PLACEMENT  P-ST-08 one PNG at the six picture-options that
                                draw a picture, told apart by framebuffer
                                pixels, then an SVG centered and zoomed
  V-BACKGROUND-SLIDESHOW  P-ST-08 a GNOME XML slideshow over that PNG and SVG
                                follows the guest's clock through one whole
                                cycle: still, blend, still, blend and still
                                again; a malformed XML paints primary-color
  V-BACKGROUND-CLOCK-STEP P-ST-08 the guest's wall clock stepped into another
                                slide of a long-slide XML slideshow, and back,
                                changes the desktop at once
  V-CLOSE-DIALOG       P-WM-11 a Wayland window that answers its pings gets no
                                "not responding" dialog; held with SIGSTOP it
                                does, Wait hides it and leaves the app, it
                                comes back, and Force Quit ends the app

The guest probe packaging/marlin/vm-lane/tuna-vm-desktop-gates (gates-*
actions through tuna-vm-lifecycle) launches real GTK clients and the nested
proof's StatusNotifierItem stub as the session user, and reads their state
files, the compositor's state snapshot and the shell's AT-SPI tree. Every
pointer move, click and key below is a QMP input event on the VM's own tablet
and keyboard; the guest never synthesizes input.
"""
import json
import importlib.machinery
import importlib.util
import os
import secrets
import sys
import threading
import time

from vm_strip_acceptance import exposed_point

_PIXELS_LOADER = importlib.machinery.SourceFileLoader(
    "tuna_night_light_pixels",
    os.path.join(os.path.dirname(__file__), "tuna-night-light-pixels.py"),
)
_PIXELS_SPEC = importlib.util.spec_from_loader(_PIXELS_LOADER.name, _PIXELS_LOADER)
_PIXELS = importlib.util.module_from_spec(_PIXELS_SPEC)
_PIXELS_LOADER.exec_module(_PIXELS)

GATES = ("V-CURSOR", "V-APP-POPOVER", "V-WINDOW-BUTTONS", "V-MINIMIZE-ANIMATION", "V-MOTION-POLICY",
         "V-TRAY", "V-A11Y-CLIENT", "V-A11Y-RESTART", "V-A11Y-FOCUS", "V-NIGHT-LIGHT",
         "V-BACKGROUND-COLORS", "V-BACKGROUND-PLACEMENT", "V-BACKGROUND-SLIDESHOW",
         "V-BACKGROUND-CLOCK-STEP", "V-CLOSE-DIALOG")
WIDTH, HEIGHT = 1280, 800
# GNOME Shell 51 windowManager.js MINIMIZE_WINDOW_ANIMATION_TIME.
MINIMIZE_MS = 400
# The compositor's `motion_policy` for (enable-animations, reduced-motion).
MOTION_SETTINGS = {"full": ("true", "no-preference"), "fade-only": ("true", "reduce"),
                   "off": ("false", "no-preference")}
# A watch in which nothing animates only ends at its timeout.
INSTANT_WATCH_SECONDS = 3
# org.gnome.mutter check-alive-timeout's default.
CHECK_ALIVE_SECONDS = 5
CLOSE_DIALOG_LAYER = "tuna-close-dialog"
FORCE_QUIT, WAIT = "Force Quit", "Wait"
WORKSPACE_POPUP_LAYER = "tuna-workspace-popup"
# V-BACKGROUND-COLORS: where it samples, and the nested G-WALLPAPER-COLORS'
# tolerance, which covers a sample's distance from its gradient stop.
CORNERS = ("upper-left", "bottom-left", "bottom-right")
COLOR_TOLERANCE, SAME_TOLERANCE = 40, 6
# A wallpaper change repaints asynchronously, over a 1 s crossfade.
REPAINT_SECONDS, CROSSFADE_SECONDS = 20, 2
RED, BLUE, YELLOW = (255, 0, 0), (0, 0, 255), (255, 255, 0)
BACKGROUND_KEYS = ("primary-color", "secondary-color", "color-shading-type", "picture-uri", "picture-uri-dark",
                   "picture-options")
# V-BACKGROUND-PLACEMENT and V-BACKGROUND-SLIDESHOW: the guest probe's square
# fixture pictures, a border round four quadrants, on a magenta primary-color.
GREEN, WHITE, BLACK, MAGENTA = (0, 255, 0), (255, 255, 255), (0, 0, 0), (255, 0, 255)
PICTURE_SIZE, PICTURE_BORDER = 320, 40
PARTS = ("upper-left", "upper-right", "bottom-left", "bottom-right", "border")
PICTURES = {"day.png": dict(zip(PARTS, (RED, GREEN, BLUE, YELLOW, WHITE))),
            "night.svg": dict(zip(PARTS, (BLUE, YELLOW, RED, GREEN, BLACK)))}
# Desktop points, and the part of the picture GNOME (Mutter 51
# meta-background.c get_texture_area) shows there; None is primary-color.
# On one output spanned covers the same rectangle as stretched.
PICTURE_POINTS = {"left edge": (50, 330), "top": (600, 60), "left of the middle": (400, 330),
                  "middle": (560, 330), "lower right": (880, 620)}
PLACEMENT_PARTS = {
    "centered": (None, None, None, "upper-left", None),
    "scaled": (None, "border", "upper-left", "upper-left", "bottom-right"),
    "stretched": ("border", "border", "upper-left", "upper-left", "bottom-right"),
    "wallpaper": ("upper-right", "upper-left", "upper-right", "upper-left", "upper-left"),
    "zoom": ("border", "upper-left", "upper-left", "upper-left", "bottom-right"),
    "spanned": ("border", "border", "upper-left", "upper-left", "bottom-right"),
}
# The slideshow: day, a blend to night, night, a blend back. What is on screen
# may trail the clock by a resample, a decode and the 1 s picture crossfade.
STATIC_SECONDS, BLEND_SECONDS, LAG_SECONDS = 15, 20, 5
CYCLE_SECONDS = 2 * (STATIC_SECONDS + BLEND_SECONDS)
# V-BACKGROUND-CLOCK-STEP: day holds for STEP_STATIC_SECONDS, so STEP_SECONDS
# forward lands in night long before the slide could end by itself. The panel
# clock's redraw, which makes the compositor re-sample, the decode and the
# crossfade all fit the deadline.
STEP_STATIC_SECONDS, STEP_SECONDS, STEP_DEADLINE_SECONDS = 300, 400, 10
# The oldest the slideshow may be when stepped: any older, and the step's
# deadline could reach the blend from night back to day.
STEP_MAX_AGE_SECONDS = 2 * STEP_STATIC_SECONDS + BLEND_SECONDS - STEP_SECONDS - STEP_DEADLINE_SECONDS
# What one cycle must show in this order: the least and most share of night.
STAGES = (("day", 0, 0.1), ("day-to-night", 0.3, 0.7), ("night", 0.9, 1), ("night-to-day", 0.3, 0.7),
          ("day-again", 0, 0.1))
TRAY_TITLE, TRAY_ROW = "Tuna Desktop Tray Probe", "Open Probe"
A11Y_MENU, A11Y_ROW = "Accessibility", "Visual Alerts"
RUN_DIALOG_LAYER = "tuna-run-dialog"
# V-A11Y-FOCUS: each setting and the seconds its fill shows, None for ever; -1
# is GTK's own default (gtkwindow.c DEFAULT_VISIBLE_FOCUS_DURATION).
FOCUS_PROPERTY = "gtk-keyboard-focus-visible-timeout"
FOCUS_CASES = (("default", -1, 3), ("two", 2, 2), ("five", 5, 5), ("forever", 0, None))
ACTIVITIES, CLOCK, SYSTEM = "Activities", "Date and Time", "System"
FOCUS_FILL = 0.17  # style.css: the focused panel button is white at 17%
FOCUS_ONSET_SECONDS, FOREVER_SECONDS = 2, 8
# g_timeout_add_seconds lands every timer of a process on one sub-second phase:
# N seconds take from N - 0.25 to N + 0.75. The windows of 2 and 3 s only
# touch. A measurement that is not clearly in or out is taken again.
FOCUS_EARLY, FOCUS_LATE, FOCUS_MARGIN = 0.15, 0.85, 0.15
FOCUS_ATTEMPTS = 4


class GateError(RuntimeError):
    pass


# ---- observations (scripts/tests/test_vm_desktop_gates.py) -----------------

def inside(point, rect):
    return rect[0] <= point[0] < rect[0] + rect[2] and rect[1] <= point[1] < rect[1] + rect[3]


def fixture_window(scene, fixture):
    """The one compositor window carrying the fixture's nonce app ID."""
    rows = [w for w in scene.get("windows") or [] if w.get("app_id") == fixture.get("app_id")]
    return rows[0] if len(rows) == 1 else None


def widget_point(rect, bounds):
    """A widget's centre on screen: the compositor's window-geometry origin
    plus GTK's window-relative bounds. Refuses a point outside the window or
    the output."""
    if not bounds or bounds[2] <= 0 or bounds[3] <= 0:
        raise GateError("the widget has no allocated bounds")
    point = (rect[0] + bounds[0] + bounds[2] // 2, rect[1] + bounds[1] + bounds[3] // 2)
    if not inside(point, rect) or not inside(point, (0, 0, WIDTH, HEIGHT)):
        raise GateError(f"widget centre {point} is outside window {rect} or the output")
    return point


def primary_output(scene):
    outputs = [o for o in scene.get("outputs") or [] if o.get("primary")]
    if len(outputs) != 1:
        raise GateError(f"no single primary output: {scene.get('outputs')}")
    return outputs[0]


def panel_layers(scene):
    return [layer for layer in scene.get("layers") or [] if layer.get("namespace") == "tuna-panel"]


def top_bar(scene, output):
    """The shell's top bar on `output`: one tuna-panel layer across its top."""
    rect = output["rect"]
    bars = [layer["rect"] for layer in panel_layers(scene)
            if layer["rect"][:3] == rect[:3] and 0 < layer["rect"][3] < rect[3]]
    return bars[0] if len(bars) == 1 else None


def work_area(scene):
    """Mutter's work area of the primary output: below the top bar."""
    output = primary_output(scene)["rect"]
    bar = top_bar(scene, primary_output(scene))
    if bar is None:
        raise GateError("the top bar is not one full-width layer on the primary output")
    return [output[0], output[1] + bar[3], output[2], output[3] - bar[3]]


def cursor_shows(cursor, name):
    """The compositor draws the client's requested named shape (cursor-shape-v1)."""
    if not isinstance(cursor, dict):
        return False
    return cursor.get("kind") == "named" and cursor.get("name") == name and cursor.get("source") == "client"


def cursor_rescaled(before, after, name, size):
    """`cursor-size` changed to `size` redraws the shape scaled by size/old,
    as Mutter does. The drawn logical size need not equal the theme size: a
    scalable (SVG) theme's canvas may be larger than its nominal size, as
    Adwaita's text cursor is (a 32 px canvas at nominal 24), so compare the
    drawn size with the one before the change (within a pixel of rounding)."""
    if not (cursor_shows(before, name) and cursor_shows(after, name)) or after.get("size") != size:
        return False
    old, new = before.get("size"), after.get("logical")
    was = before.get("logical")
    if not (isinstance(old, int) and old > 0 and isinstance(was, list) and isinstance(new, list)
            and len(was) == 2 and len(new) == 2):
        return False
    k = size / old
    return all(abs(n - w * k) <= 1 for n, w in zip(new, was)) and new != was


def ripple_problems(watch, pointer):
    """GNOME's locate-pointer after one lone Ctrl tap: exactly one more
    ripple, drawn at the pointer over new frames, then finished."""
    problems = []
    final = ((watch.get("scene") or {}).get("cursor") or {}).get("locate_pointer") or {}
    before = watch.get("baseline_locate_count")
    if type(before) is not int or final.get("count") != before + 1:
        problems.append(f"ripple count went {before} -> {final.get('count')}, not one more")
    if final.get("active") is not False:
        problems.append("the ripple never finished")
    drawn = [s for s in watch.get("samples") or [] if s.get("active") and isinstance(s.get("at"), list)]
    if not drawn:
        problems.append("no in-flight ripple frame was observed")
    elif pointer is None or not all(abs(s["at"][i] - pointer[i]) <= 1 for s in drawn for i in (0, 1)):
        problems.append(f"ripples at {[s['at'] for s in drawn][:3]}, pointer at {pointer}")
    if len({s.get("frames") for s in drawn}) < 2:
        problems.append("the ripple drew fewer than two distinct frames")
    return problems


def minimize_ms(scene):
    """GNOME's 400 ms minimize as the session runs it: St's adjustAnimationTime
    multiplies it by GNOME_SHELL_SLOWDOWN_FACTOR, which the compositor reports
    as `animation_slowdown` (TunaOS images set 0.8)."""
    factor = scene.get("animation_slowdown")
    if not isinstance(factor, (int, float)) or factor <= 0:
        factor = 1.0
    return round(MINIMIZE_MS * factor)


def transition_problems(watch, window, effect):
    """GNOME's minimize (or its restore) for `window`, started by the lane's
    own input: history records it, at least two distinct in-flight frames were
    observed, it ran the 400 ms duration scaled by the session's slow-down
    factor, and it ended."""
    problems = []
    scene = watch.get("scene") or {}
    expected = minimize_ms(scene)
    life = scene.get("window_lifecycle") or {}
    since = watch.get("baseline_at_ms")
    rows = [h for h in life.get("history") or [] if h.get("window") == window
            and h.get("effect") == effect and (h.get("at_ms") or 0) > since]
    if not any(str(h.get("outcome", "")).startswith("started") for h in rows):
        problems.append(f"no {effect} started for the window")
    samples = watch.get("samples") or []
    if len(samples) < 2:
        problems.append(f"{len(samples)} in-flight {effect} frame(s) observed, not at least two")
    if any(s.get("duration_ms") != expected for s in samples):
        problems.append(f"{effect} durations {sorted({s.get('duration_ms') for s in samples})}, not {expected} ms")
    entry = "minimizing" if effect == "minimize" else "restoring"
    if any(run.get("window") == window for run in life.get(entry) or []):
        problems.append(f"the {effect} never finished")
    if effect == "minimize":
        completed = [h for h in rows if h.get("outcome") == "completed"]
        if not completed or any(h.get("duration_ms") != expected for h in completed):
            problems.append(f"no {expected} ms minimize completed: {rows}")
        if window not in (scene.get("minimized") or []):
            problems.append("the window is not minimized afterwards")
        alphas = [s.get("alpha") for s in samples]
        if alphas and not any(isinstance(a, (int, float)) and 0 < a < 1 for a in alphas):
            problems.append(f"no partially faded frame: alphas {alphas[:6]}")
    elif window in (scene.get("minimized") or []):
        problems.append("the window is still minimized afterwards")
    return problems


def instant_problems(watch, window, overview_open=True):
    """GNOME 51's minimize with the overview open: windowManager.js 51.1
    `_shouldAnimate()` is false while `Main.overview.visible &&
    !Main.overview.closing`, so `_minimizeWindow` calls
    `shellwm.completed_minimize` at once. The window ends minimized with no
    minimize started and no frame drawn, toward its dash icon or anywhere.
    Animations off does the same with the overview closed
    (`overview_open=False`)."""
    problems = []
    overview = "open" if overview_open else "closed"
    scene = watch.get("scene") or {}
    life = scene.get("window_lifecycle") or {}
    since = watch.get("baseline_at_ms")
    started = [h for h in life.get("history") or [] if h.get("window") == window
               and h.get("effect") == "minimize" and (h.get("at_ms") or 0) > since
               and str(h.get("outcome", "")).startswith("started")]
    if started:
        problems.append(f"a minimize animation started with the overview {overview}: {started}")
    samples = watch.get("samples") or []
    if samples:
        problems.append(f"{len(samples)} minimize frame(s) drawn with the overview {overview}, not none")
    if any(run.get("window") == window for run in life.get("minimizing") or []):
        problems.append(f"a minimize is still running with the overview {overview}")
    if bool(scene.get("overview_open")) is not overview_open:
        problems.append(f"the overview was not {overview}")
    if window not in (scene.get("minimized") or []):
        problems.append("the window is not minimized afterwards")
    return problems


def motion_minimize_problems(watch, window, level, undisturbed):
    """One minimize under motion policy `level`, overview closed.
    `undisturbed` is the window's `buffer_rect` before it: the lifecycle's
    `rect` is the whole drawn buffer, client shadows included, not the frame."""
    scene = watch.get("scene") or {}
    problems = []
    if scene.get("motion_policy") != level:
        problems.append(f"the motion policy is {scene.get('motion_policy')!r}, not {level!r}")
    if level == "off":
        return problems + instant_problems(watch, window, overview_open=False)
    problems += transition_problems(watch, window, "minimize")
    moved = [s.get("rect") for s in watch.get("samples") or [] if s.get("rect") != undisturbed]
    if level == "full" and not moved:
        problems.append(f"full motion never moved or scaled the window from {undisturbed}")
    if level == "fade-only" and moved:
        problems.append(f"reduced motion moved or scaled the window from {undisturbed}: {moved[:3]}")
    return problems


def instant_restore_problems(watch, window, original):
    """GNOME 51's restore under reduced motion: the window is back at its
    rectangle with no restore started and no frame drawn."""
    problems = []
    scene = watch.get("scene") or {}
    life = scene.get("window_lifecycle") or {}
    since = watch.get("baseline_at_ms")
    started = [h for h in life.get("history") or [] if h.get("window") == window
               and h.get("effect") == "unminimize" and (h.get("at_ms") or 0) > since
               and str(h.get("outcome", "")).startswith("started")]
    if started:
        problems.append(f"a restore animation started: {started}")
    samples = watch.get("samples") or []
    if samples:
        problems.append(f"{len(samples)} restoring frame(s) drawn, not none")
    if any(run.get("window") == window for run in life.get("restoring") or []):
        problems.append("a restore is still running")
    if window in (scene.get("minimized") or []):
        problems.append("the window is still minimized afterwards")
    rects = [w.get("rect") for w in scene.get("windows") or [] if w.get("id") == window]
    if rects != [original]:
        problems.append(f"the restored window is at {rects}, not {original}")
    return problems


def minimize_target(samples):
    """The one destination this minimize's frames were drawn toward, or None."""
    targets = {tuple(s.get("icon") or ()) for s in samples}
    if len(targets) != 1:
        return None
    target = list(targets.pop())
    return target if len(target) == 4 else None


def window_output(scene, rect):
    """The one output holding the window's centre."""
    centre = (rect[0] + rect[2] / 2, rect[1] + rect[3] / 2)
    outputs = [o for o in scene.get("outputs") or [] if inside(centre, o["rect"])]
    if len(outputs) != 1:
        raise GateError(f"the window {rect} is not on one output: {scene.get('outputs')}")
    return outputs[0]


def leading_corner(output):
    """GNOME 51's destination for a window without icon geometry, which is
    every Wayland window (windowManager.js _minimizeWindow, 1183-1201: Mutter
    sets icon geometry only from X11 _NET_WM_ICON_GEOMETRY): the monitor's
    upper leading corner at scale 0. The lane's session runs C.UTF-8, left
    to right."""
    x, y = output["rect"][:2]
    return [x, y, 0, 0]


def published_dash_icon(scene, window, output):
    """The window's icon rectangle the overview's dash published
    (`dash_icon_targets`): a real rectangle in the bottom half of the output,
    or None."""
    rows = [list(row[1:]) for row in scene.get("dash_icon_targets") or [] if row and row[0] == window]
    if len(rows) != 1 or len(rows[0]) != 4 or rows[0][2] <= 0 or rows[0][3] <= 0:
        return None
    icon = rows[0]
    centre = (icon[0] + icon[2] / 2, icon[1] + icon[3] / 2)
    rect = output["rect"]
    if not inside(centre, rect) or centre[1] < rect[1] + rect[3] / 2:
        return None
    return icon


def target_problems(samples, expected, what):
    """The minimize went to `expected` and only there."""
    target = minimize_target(samples)
    if target != expected:
        drawn = sorted({tuple(s.get("icon") or ()) for s in samples})[:3]
        return [f"the minimize went toward {drawn}, not {what} {expected}"]
    return []


def changed_pixels(left, right, rect):
    """Pixels of `rect` that differ by more than 24 in any channel."""
    if left[:2] != right[:2]:
        raise GateError("frame dimensions changed")
    width, height = left[:2]
    x, y, w, h = rect
    changed = 0
    for row in range(max(0, y), min(height, y + h)):
        for column in range(max(0, x), min(width, x + w)):
            offset = (row * width + column) * 3
            changed += max(abs(a - b) for a, b in zip(left[2][offset:offset + 3], right[2][offset:offset + 3])) > 24
    return changed


class _PixelFrame:
    def __init__(self, frame):
        self.width, self.height, self.pixels = frame
        self.size = (self.width, self.height)

    def getpixel(self, point):
        x, y = point
        offset = (y * self.width + x) * 3
        return tuple(self.pixels[offset:offset + 3])


def near_color(pixel, want, tolerance):
    return all(abs(a - b) <= tolerance for a, b in zip(pixel, want))


def background_problems(seen, want, tolerance):
    """Each sampled point's pixel against the colour it should show."""
    return [f"{name} is {seen[name]}, not within {tolerance} of {want[name]}"
            for name in want if not near_color(seen[name], want[name], tolerance)]


def part_color(name, part):
    return MAGENTA if part is None else PICTURES[name][part]


def picture_color(name, column, row):
    """The fixture picture's own colour at one of its pixels."""
    if not all(PICTURE_BORDER <= at < PICTURE_SIZE - PICTURE_BORDER for at in (column, row)):
        return PICTURES[name]["border"]
    half = PICTURE_SIZE / 2
    return PICTURES[name][PARTS[2 * (row >= half) + (column >= half)]]


def placement_colors(name, placement):
    return {point: part_color(name, part)
            for point, part in zip(PICTURE_POINTS, PLACEMENT_PARTS[placement], strict=True)}


def night_share(phase):
    """How much of the night picture shows `phase` seconds into a cycle."""
    phase %= CYCLE_SECONDS
    if phase < STATIC_SECONDS + BLEND_SECONDS:
        return max(0.0, (phase - STATIC_SECONDS) / BLEND_SECONDS)
    return min(1.0, (CYCLE_SECONDS - phase) / BLEND_SECONDS)


def slideshow_colors(share, placement="zoom"):
    day, night = placement_colors("day.png", placement), placement_colors("night.svg", placement)
    return {point: tuple(round(a + (b - a) * share) for a, b in zip(day[point], night[point])) for point in day}


def slideshow_problems(seen, earliest, latest, placement="zoom"):
    """The frame shows the slideshow at some moment from LAG_SECONDS before
    `earliest` up to `latest`, both in seconds since its start."""
    phase = max(0.0, earliest - LAG_SECONDS)
    while phase < latest:
        if not background_problems(seen, slideshow_colors(night_share(phase), placement), COLOR_TOLERANCE):
            return []
        phase += 0.25
    want = slideshow_colors(night_share(latest), placement)
    problems = background_problems(seen, want, COLOR_TOLERANCE)
    return problems and [f"{latest:.1f} s into the slideshow the desktop is not where the clock is: "
                         + "; ".join(problems)]


def shown_share(seen):
    """The night picture's share by the middle point, red to blue."""
    return seen["middle"][2] / 255


def empty_workspace(scene):
    """The first workspace from the active one on that has no window."""
    home, used = scene["active_workspace"], {window.get("workspace") for window in scene["windows"]}
    return next(n for n in range(home, home + len(used) + 1) if n not in used)


def clear_point(scene, columns, rows):
    """The first point of `columns` x `rows` where only the desktop is drawn:
    40 px clear of every window of the active workspace (its shadow), and
    clear of the pointer and of every layer surface but one that covers the
    whole output, which draws nothing on an idle desktop."""
    output = primary_output(scene)["rect"]
    covers = [(window["rect"], 40) for window in scene.get("windows") or []
              if window.get("workspace") in (None, scene.get("active_workspace"))]
    covers += [(layer["rect"], 8) for layer in scene.get("layers") or [] if not contains(layer["rect"], output)]
    if scene.get("pointer_position"):
        covers.append(([*scene["pointer_position"], 1, 1], 40))
    grown = [(x - pad, y - pad, w + 2 * pad, h + 2 * pad) for (x, y, w, h), pad in covers]
    for x in columns:
        for y in rows:
            if inside((x, y), output) and not any(inside((x, y), rect) for rect in grown):
                return (x, y)
    raise GateError(f"no desktop point is clear of {[rect for rect, _ in covers]}")


def corner_points(scene):
    """A desktop point in three corners, each within a tenth of the output of
    its edges: enough to tell a horizontal gradient from a vertical one."""
    left, right = range(10, 120, 10), range(WIDTH - 10, WIDTH - 120, -10)
    top, bottom = range(42, 112, 10), range(HEIGHT - 10, HEIGHT - 80, -10)
    return {"upper-left": clear_point(scene, left, top), "bottom-left": clear_point(scene, left, bottom),
            "bottom-right": clear_point(scene, right, bottom)}


def cursor_visible(frame, region, tolerance=3):
    """Whether any pixel of a cursor sample differs from its background."""
    pixels = _PixelFrame(frame)
    x, y, w, h = region["rect"]
    return any(
        max(abs(channel - expected)
            for channel, expected in zip(pixels.getpixel((column, row)), region["background"])) > tolerance
        for row in range(y, y + h)
        for column in range(x, x + w))


def night_light_pixel_problems(neutral, warm, regions, *, kelvin=2700, tolerance=3):
    """Compare installed window and cursor pixels with GNOME 51's reference."""
    if neutral[:2] != warm[:2]:
        return ["frame dimensions changed"]
    width, height = neutral[:2]
    if (len(neutral[2]) != width * height * 3 or len(warm[2]) != width * height * 3
            or not isinstance(regions, (list, tuple))):
        return ["invalid pixel frame or sample rectangle"]
    kinds = {region.get("kind") for region in regions if isinstance(region, dict)}
    if not {"window", "cursor"} <= kinds:
        return ["GNOME 51 pixel comparison requires window and cursor samples"]
    try:
        _PIXELS.verify_regions(
            _PixelFrame(neutral),
            _PixelFrame(warm),
            regions,
            kelvin,
            tolerance=tolerance,
            required_kinds=frozenset(("window", "cursor")),
        )
    except (AssertionError, IndexError, KeyError, TypeError, ValueError) as error:
        return [f"installed pixels differ from the GNOME 51 reference: {error!r}"]
    for region in regions:
        if region["kind"] != "cursor":
            continue
        background = region.get("background")
        if not isinstance(background, (list, tuple)) or len(background) != 3:
            return ["cursor sample has no known fixture background"]
        if not cursor_visible(neutral, region, tolerance):
            return ["installed framebuffer cursor sample contains no visible cursor pixels"]
    return []


def clip(rect):
    x0, y0 = max(0, rect[0]), max(0, rect[1])
    x1, y1 = min(WIDTH, rect[0] + rect[2]), min(HEIGHT, rect[1] + rect[3])
    return [x0, y0, max(0, x1 - x0), max(0, y1 - y0)]


def a11y_client_problems(value, gtk=None):
    """The guest's two preference flips: each must have reached the external
    client's toolkit and the compositor, in the order set. `gtk` is the major
    version that client must have run."""
    if gtk is not None and (not isinstance(value, dict) or value.get("gtk") != gtk):
        return [f"the external client is not a GTK {gtk} one"]
    steps = value.get("steps") if isinstance(value, dict) else None
    if not isinstance(steps, list) or [s.get("set") for s in steps] != ["false", "true"]:
        return ["the guest did not report the false-then-true preference flips"]
    problems = []
    for step in steps:
        want = step["set"] == "true"
        if step.get("client") is not want:
            problems.append(f"the external client reported {step.get('client')!r} after {step['set']}")
        if step.get("compositor") is not want:
            problems.append(f"the compositor reported {step.get('compositor')!r} after {step['set']}")
    return problems


def baseline_after_restarts(before, restarts):
    """The lifecycle's inventory baseline with the shell process each reported
    restart replaced. Only that exact old shell becomes that exact new one, so
    any other change of process still differs from the baseline."""
    processes = list(before["processes"])
    for restart in restarts:
        old = [p for p in processes if p["executable"] == "tuna-shell-gtk"
               and all(p[key] == value for key, value in restart["old"].items())]
        if len(old) != 1:
            raise RuntimeError("the restarted shell was not the lifecycle baseline's")
        processes.remove(old[0])
        processes.append({**old[0], **restart["new"]})
    return {**before, "processes": sorted(processes, key=lambda p: p["pid"])}


def tray_nodes(observed, name):
    return [n for n in observed.get("nodes") or [] if n.get("name") == name]


def contains(outer, inner):
    ox, oy, ow, oh = outer
    ix, iy, iw, ih = inner
    return ox <= ix and oy <= iy and ix + iw <= ox + ow and iy + ih <= oy + oh


def tray_point(observed, scene):
    """The tray item's centre on screen."""
    return bar_button_point([n for n in tray_nodes(observed, TRAY_TITLE) if n.get("showing")], scene)


def bar_button_rect(nodes, scene):
    """The rectangle on screen of the top bar button these nodes describe: the top bar layer's origin plus the
    button's window-relative AT-SPI extents (Wayland exposes no global ones).
    GTK's MenuButton exposes the item twice under one name (the outer
    `button` and its inner `toggle button`); those nest and count as one
    item, the innermost. Two items that don't nest are refused."""
    items = [n for n in nodes if len(n.get("extents") or ()) == 4]
    bar = top_bar(scene, primary_output(scene))
    if not items or bar is None:
        return None
    inner = min(items, key=lambda n: n["extents"][2] * n["extents"][3])
    if not all(contains(n["extents"], inner["extents"]) for n in items):
        return None
    x, y, w, h = inner["extents"]
    centre = (bar[0] + x + w // 2, bar[1] + y + h // 2)
    return [bar[0] + x, bar[1] + y, w, h] if w > 0 and h > 0 and inside(centre, bar) else None


def bar_button_point(nodes, scene):
    """That button's centre, where it is clicked."""
    rect = bar_button_rect(nodes, scene)
    return rect and (rect[0] + rect[2] // 2, rect[1] + rect[3] // 2)


def focus_level(reference, image, rect):
    """How much of the focus fill a top bar button shows, per channel: 0 as in
    the unlit `reference`, 1 at white 17%. The median over a strip in the middle
    half of its width, above the label or icons: the clock's text never
    reaches it."""
    if tuple(reference[:2]) != (WIDTH, HEIGHT) or tuple(image[:2]) != (WIDTH, HEIGHT):
        raise GateError(f"the framebuffer is {image[:2]}, not {(WIDTH, HEIGHT)}")
    x, y, w, h = rect
    if w < 24 or h < 20:
        raise GateError(f"a top bar button at {rect} is too small to sample")
    before, now, level = _PixelFrame(reference), _PixelFrame(image), []
    points = [(column, row) for row in range(y + 2, y + 6) for column in range(x + w // 4, x + w - w // 4)]
    for channel in range(3):
        shares = []
        for point in points:
            dark = before.getpixel(point)[channel]
            if dark > 128:
                raise GateError(f"the unlit top bar is not dark at {point}: {before.getpixel(point)}")
            shares.append((now.getpixel(point)[channel] - dark) / (FOCUS_FILL * (255 - dark)))
        level.append(round(sorted(shares)[len(shares) // 2], 2))
    return level


def fill_shows(level):
    return min(level) >= 0.5


def unlit(level):
    return max(level) <= 0.2


def focus_verdict(run, seconds):
    """One key's timeline against a timeout of `seconds`, None for ever:
    (pass, fail or again, why, [least, most] seconds the fill showed).

    A frame shows the screen at some moment between its `start` and `end`. So
    the fill showed for at least the time from the end of its first lit frame
    to the start of its last, and for at most the time from the key to the end
    of the first unlit one. A slow capture only widens that; a span too wide
    to judge is `again`, never a pass or a fail."""
    target, samples = run["target"], run["samples"]
    for sample in samples:
        others = [name for name, level in sample["levels"].items() if name != target and not unlit(level)]
        if others:
            return "fail", f"{', '.join(others)} lit while {target} was the focused control", None
    lit = [sample for sample in samples if fill_shows(sample["levels"][target])]
    if not lit:
        return "fail", f"{target} showed no focus fill within {FOCUS_ONSET_SECONDS} s", None
    if any(max(sample["levels"][target]) > 1.3 for sample in lit):
        return "fail", f"{target} is brighter than white at 17%: not the focus fill", None
    first = lit[0]
    after = samples[samples.index(first):]
    dark = next((n for n, sample in enumerate(after) if not fill_shows(sample["levels"][target])), None)
    if dark is None:
        shown = round(after[-1]["start"] - first["end"], 3)
        if seconds is None:
            if shown >= FOREVER_SECONDS:
                return "pass", f"{target} still lit after {shown} s", [shown, None]
            return "again", f"{target} was watched for {shown} s only", [shown, None]
        return "fail", f"{target}'s fill never cleared: still lit after {shown} s, not {seconds} s", [shown, None]
    span = [round(max(0.0, after[dark - 1]["start"] - first["end"]), 3), round(after[dark]["end"] - run["key"], 3)]
    if seconds is None:
        return "fail", f"{target}'s fill cleared at {span[0]} to {span[1]} s with a timeout of 0", span
    least, most = seconds - FOCUS_EARLY, seconds + FOCUS_LATE
    if least <= span[0] and span[1] <= most:
        return "pass", f"{target} cleared at {span[0]} to {span[1]} s", span
    for missed, what in ((span[1] < least - FOCUS_MARGIN, "early"), (span[0] > most + FOCUS_MARGIN, "late")):
        if missed:
            return "fail", f"{target}'s fill cleared too {what}: at {span[0]} to {span[1]} s, not {seconds} s", span
    return "again", f"{target}'s fill cleared at {span[0]} to {span[1]} s: not clearly {seconds} s", span


def named(nodes, name):
    return [n for n in nodes if n.get("name") == name]


def run_dialog_open(value):
    return any(layer.get("namespace") == RUN_DIALOG_LAYER for layer in value["scene"].get("layers") or [])


def window_mapped(scene, ident):
    return any(w.get("id") == ident for w in scene.get("windows") or [])


def close_dialogs(scene):
    """The rectangles of the shell's shown close dialogs."""
    return [layer["rect"] for layer in scene.get("layers") or [] if layer.get("namespace") == CLOSE_DIALOG_LAYER]


def responsive_problems(samples, ident):
    """No dialog over a window that answers its pings, sampled for longer than
    check-alive-timeout."""
    problems = []
    if not samples or samples[-1]["t"] - samples[0]["t"] <= CHECK_ALIVE_SECONDS:
        problems.append(f"the responsive window was not watched for more than {CHECK_ALIVE_SECONDS} s")
    if any(close_dialogs(s["scene"]) for s in samples):
        problems.append("a close dialog showed for a window that answers its pings")
    if not all(window_mapped(s["scene"], ident) for s in samples):
        problems.append("the responsive window did not stay mapped")
    return problems


def close_dialog_nodes(nodes, app_id):
    """The dialog's card and buttons by name, without their inner labels."""
    title = f"\u201c{app_id}\u201d Is Not Responding"
    found = {}
    for name in (title, FORCE_QUIT, WAIT):
        rows = [n for n in nodes if n.get("name") == name and n.get("role") != "label"
                and len(n.get("extents") or ()) == 4 and n["extents"][2] > 0 and n["extents"][3] > 0]
        if len(rows) == 1:
            found[name] = rows[0]["extents"]
    return title, found


def close_dialog_problems(nodes, scene, app_id):
    """One dialog is up, for this app, with GNOME's two buttons."""
    title, found = close_dialog_nodes(nodes, app_id)
    problems = [f"the close dialog does not show one {name!r}" for name in (title, FORCE_QUIT, WAIT)
                if name not in found]
    layers = close_dialogs(scene)
    if len(layers) != 1:
        problems.append(f"{len(layers)} close dialog layers, not one")
    return problems


def close_dialog_point(nodes, scene, app_id, button):
    """A button's centre on screen. GTK's origins depend on its version
    (4.14 reports a widget's content box, 4.22 leaves out its ancestors'
    padding), so, as G-CLOSE-DIALOG does, place the button by its size against
    the edges of the card, which is centered in its layer."""
    problems = close_dialog_problems(nodes, scene, app_id)
    if problems:
        raise GateError("; ".join(problems))
    title, found = close_dialog_nodes(nodes, app_id)
    layer, card, target = close_dialogs(scene)[0], found[title], found[button]
    row = (found[FORCE_QUIT], found[WAIT])
    left, right = min(b[0] for b in row), max(b[0] + b[2] for b in row)
    padding = (card[2] - (right - left)) / 2
    point = (int(layer[0] + (layer[2] - card[2]) / 2 + padding + target[0] - left + target[2] / 2),
             int(layer[1] + (layer[3] + card[3]) / 2 - padding - target[3] / 2))
    if not inside(point, layer) or not inside(point, (0, 0, WIDTH, HEIGHT)):
        raise GateError(f"{button} at {point} is outside the dialog {layer} or the output")
    return point


def waited_problems(scene, ident, process):
    """Wait hid the dialog and left the hung app as it was."""
    problems = []
    if close_dialogs(scene):
        problems.append("Wait left the close dialog up")
    if process != "T":
        problems.append(f"after Wait the hung app's process is {process!r}, not still stopped (T)")
    if not window_mapped(scene, ident):
        problems.append("Wait closed the hung window")
    return problems


def force_quit_problems(scene, ident, process):
    """Force Quit ended the app: its process, its window and the dialog. A
    zombie has ended; the fixture's launcher has yet to reap it."""
    problems = []
    if process not in ("Z", "gone"):
        problems.append(f"Force Quit left the hung app's process running ({process})")
    if window_mapped(scene, ident):
        problems.append("the hung window stayed after Force Quit")
    if close_dialogs(scene):
        problems.append("the close dialog stayed after Force Quit")
    return problems


# ---- the gates on a live guest ---------------------------------------------

class Gates:
    def __init__(self, qmp, agent, out, record, read_ppm, name="desktop-gates"):
        self.qmp, self.agent, self.record, self.read_ppm = qmp, agent, record, read_ppm
        self.evidence = os.path.join(out, name)
        os.makedirs(self.evidence, exist_ok=True)
        self.key = secrets.token_hex(16)
        self.log = []
        self.recorded = set()
        self.shell_restarts = []  # deliberate ones: baseline_after_restarts

    def guest(self, action, *args, timeout=40):
        value = self.agent.run(action, *args, timeout=timeout)
        self.log.append({"action": action, "args": [str(a) for a in args], "result": value, "t": time.time()})
        if isinstance(value, dict) and "gates_error" in value:
            raise GateError(f"{action}: {value['gates_error']}")
        return value

    def state(self):
        return self.guest("gates-state", self.key)

    def wait(self, predicate, timeout, message):
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            last = self.state()
            if predicate(last):
                return last
            time.sleep(0.15)
        self.save(f"timeout-{len(self.log):03d}.json", {"message": message, "last": last})
        raise GateError(message)

    def watched(self, effect, target, act, seconds=6, request=None):
        """Arm the guest's state-file watcher, then send `act`'s real input.
        With `request`, the watcher itself triggers that fixture's own
        minimize request once armed (`act` then sends nothing)."""
        box = {}

        def watch():
            try:
                box["value"] = self.guest("gates-watch", self.key, effect, target, seconds,
                                          *([request] if request else []), timeout=seconds + 20)
            except Exception as error:  # re-raised on the lane's thread below
                box["error"] = error
        thread = threading.Thread(target=watch, daemon=True)
        thread.start()
        time.sleep(1.0)
        act()
        thread.join(seconds + 25)
        if thread.is_alive() or "error" in box:
            raise GateError(f"{effect} watch failed: {box.get('error', 'still running')}")
        return box["value"]

    def save(self, name, value):
        with open(os.path.join(self.evidence, name), "w") as stream:
            json.dump(value, stream, indent=2)

    def frame(self, label):
        self.qmp.frame(os.path.join(self.evidence, f"{label}.png"))
        return self.grab(label)

    def grab(self, label):
        """The framebuffer now, without the PNG `frame` keeps as evidence."""
        ppm = os.path.join(self.evidence, f"{label}.ppm")
        self.qmp.cmd("screendump", filename=ppm, format="ppm")
        image = self.read_ppm(ppm)
        os.remove(ppm)
        return image

    def move(self, x, y):
        self.qmp.cmd("input-send-event", events=[
            {"type": "abs", "data": {"axis": "x", "value": int(x * 32767 / WIDTH)}},
            {"type": "abs", "data": {"axis": "y", "value": int(y * 32767 / HEIGHT)}}])
        time.sleep(0.15)

    def pixels(self, label, points):
        """A fresh frame's pixel at each named point."""
        image = self.frame(label)
        if tuple(image[:2]) != (WIDTH, HEIGHT):
            raise GateError(f"the framebuffer is {image[:2]}, not {(WIDTH, HEIGHT)}")
        frame = _PixelFrame(image)
        return {name: frame.getpixel(point) for name, point in points.items()}

    def set_appearance(self, **values):
        """Background or interface keys, `_` for `-`, one after another."""
        for key, value in values.items():
            self.guest("gates-appearance", "set", key.replace("_", "-"), value)

    def to_workspace(self, target):
        """Super+Page keys, one workspace at a time, until `target` is active
        and the switcher popup has gone."""
        while (active := self.state()["scene"]["active_workspace"]) != target:
            step = active + (1 if target > active else -1)
            self.qmp.keys("meta_l", "pgdn" if target > active else "pgup")
            self.wait(lambda v, step=step: v["scene"]["active_workspace"] == step, 10,
                      f"Super+Page keys did not reach workspace {step}")
        return self.popup_gone()

    def popup_gone(self):
        return self.wait(lambda v: not any(layer.get("namespace") == WORKSPACE_POPUP_LAYER
                                           for layer in v["scene"].get("layers") or []), 10,
                         "the workspace switcher popup stayed")

    def unwind(self, *steps):
        """Every cleanup step, whatever the ones before it did. For `finally`:
        a failed step fails the gate, but never hides the gate's own failure."""
        primary, errors = sys.exc_info()[1], []
        for step in steps:
            try:
                step()
            except Exception as error:  # noqa: BLE001 - the steps after it still run
                errors.append(f"{type(error).__name__}: {error}")
        if errors:
            self.log.append({"action": "unwind", "errors": errors, "t": time.time()})
            if primary is None:
                raise GateError("cleanup failed: " + "; ".join(errors))

    def gate(self, name, body, *args):
        try:
            detail = body(*args)
        except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
            self.record(name, False, f"{type(error).__name__}: {error}"[:900])
            self.recorded.add(name)
            return False
        finally:
            self.settle()
        self.record(name, True, detail)
        self.recorded.add(name)
        return True

    def settle(self):
        """Put the desktop back the way every gate starts from, whatever the
        last one left: the overview closed and no fixture window minimized.
        Then one failing gate (say, one that stops with the overview open and
        the main window minimized) cannot fail the gates after it. Never
        raises: a desktop it cannot settle is logged in steps.json, and the
        next gate reports what it finds."""
        try:
            value = self.state()
            if value["scene"].get("overview_open"):
                self.qmp.keys("esc")
                value = self.wait(lambda v: not v["scene"]["overview_open"], 10,
                                  "settle: Escape did not close the overview")
            for role in ("main", "bystander"):
                fixture = value["fixtures"].get(role)
                window = fixture and fixture_window(value["scene"], fixture)
                if not window or window["id"] not in (value["scene"].get("minimized") or []):
                    continue
                ident = window["id"]
                # Alt+Tab activates the most recent other window, minimized
                # ones included, and so restores it.
                self.qmp.keys("alt", "tab")
                value = self.wait(lambda v, ident=ident: ident not in (v["scene"].get("minimized") or []), 10,
                                  f"settle: Alt+Tab did not restore the minimized {role} fixture")
        except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
            self.log.append({"action": "settle", "error": f"{type(error).__name__}: {error}", "t": time.time()})

    # Window lookups on one gates-state result.
    def main(self, value):
        fixture = value["fixtures"].get("main")
        window = fixture and fixture_window(value["scene"], fixture)
        if not window:
            raise GateError("the main fixture window is gone")
        return fixture, window

    def bystander(self, value):
        fixture = value["fixtures"]["bystander"]
        window = fixture_window(value["scene"], fixture)
        if not window:
            raise GateError("the bystander window is gone")
        return fixture, window

    def focus_main(self):
        """Bring the main fixture back to the front. A click cannot: once the
        maximized bystander was clicked it covers the main window, which is
        then the most recent other app, so Alt+Tab activates and raises it."""
        value = self.state()
        _, window = self.main(value)
        ident = window["id"]
        if value["scene"]["focused"] == ident:
            return value
        self.qmp.keys("alt", "tab")
        return self.wait(lambda v: v["scene"]["focused"] == ident
                         and (v["scene"]["stacking"] or [ident])[-1] == ident, 10,
                         "Alt+Tab did not bring the main fixture back to the front")

    # ---- V-CURSOR ------------------------------------------------------
    def cursor(self, original):
        value = self.state()
        fixture, window = self.main(value)
        _, bystander = self.bystander(value)
        entry = widget_point(window["rect"], fixture["bounds"]["entry"])
        self.move(*entry)
        self.wait(lambda v: cursor_shows(v["scene"]["cursor"], "text"), 10,
                  "hovering the GTK entry never drew the client's text cursor shape")
        self.move(*exposed_point(bystander["rect"], [window["rect"]]))
        self.wait(lambda v: cursor_shows(v["scene"]["cursor"], "default"), 10,
                  "leaving the entry for another client never drew its default shape")
        self.move(*entry)
        before = self.wait(lambda v: cursor_shows(v["scene"]["cursor"], "text"), 10,
                           "returning to the entry never drew the text shape again")["scene"]["cursor"]
        self.guest("gates-settings", "set", "48", "false")
        sized = self.wait(lambda v: cursor_rescaled(before, v["scene"]["cursor"], "text", 48), 10,
                          f"cursor-size 48 did not redraw the text shape scaled from {before.get('size')} px")
        self.save("cursor-48.json", {"before": before, "after": sized["scene"]["cursor"]})
        self.guest("gates-settings", "set", original["cursor-size"], "true")
        located = self.wait(lambda v: ((v["scene"]["cursor"] or {}).get("locate_pointer") or {}).get("enabled") is True
                            and not v["scene"]["cursor"]["locate_pointer"].get("active"), 10,
                            "locate-pointer true never reached the compositor")
        ripple = self.watched("locate", 0, lambda: self.qmp.keys("ctrl"))
        self.save("cursor-locate.json", ripple)
        problems = ripple_problems(ripple, located["scene"]["pointer_position"])
        if problems:
            raise GateError("; ".join(problems))
        theme = sized["scene"]["cursor"].get("image_theme")
        return (f"GTK entry's cursor-shape text drawn from theme {theme}, the other client's default; "
                f"cursor-size 48 redraws it scaled by 48/{before.get('size')} live; a lone Ctrl tap ripples once at the pointer "
                f"over {len(ripple['samples'])} observed frames and finishes (desktop-gates/cursor-*.json)")

    # ---- V-APP-POPOVER --------------------------------------------------
    def popover(self):
        value = self.focus_main()
        fixture, window = self.main(value)
        _, bystander = self.bystander(value)
        mx, my = widget_point(window["rect"], fixture["bounds"]["menu"])
        # Below the menu button, where GTK places the popover with its
        # painted swatch: the label sits at the window's top left and the
        # entry at its bottom, both outside this region.
        region = clip([mx - 130, my + 20, 260, 120])
        before = self.frame("popover-closed")
        shows = fixture["popover_shows"]
        self.qmp.click(mx, my)
        self.wait(lambda v: v["fixtures"]["main"]["popover_visible"]
                  and v["fixtures"]["main"]["popover_shows"] == shows + 1, 10,
                  "clicking the app's menu button did not show its popover")
        time.sleep(0.5)
        drawn = changed_pixels(before, self.frame("popover-open"), region)
        guard = [mx - 260, my - 10, 520, 420]
        outside = exposed_point(bystander["rect"], [window["rect"], guard])
        presses = self.state()["fixtures"]["bystander"]["presses"]
        self.qmp.click(*outside)
        closed = self.wait(lambda v: not v["fixtures"]["main"]["popover_visible"], 10,
                           "a click outside the popover, on another client, did not dismiss it")
        time.sleep(0.5)
        settled = self.state()
        residue = changed_pixels(before, self.frame("popover-dismissed"), region)
        _, after_window = self.main(settled)
        consumed = settled["fixtures"]["bystander"]["presses"] == presses
        # Control: the same point does reach that client once nothing is open.
        self.qmp.click(*outside)
        reached = self.wait(lambda v: v["fixtures"]["bystander"]["presses"] == presses + 1, 10,
                            "a second click on the other client never reached it")
        self.save("popover.json", {"menu": [mx, my], "region": region, "outside": outside, "drawn": drawn,
                                   "residue": residue, "closed": closed, "settled": settled,
                                   "reached": reached["fixtures"]["bystander"]})
        area = region[2] * region[3]
        problems = []
        if drawn < area // 10:
            problems.append(f"the open popover changed only {drawn}/{area} pixels below its button")
        if residue > area // 100:
            problems.append(f"{residue}/{area} pixels still differ after dismissal")
        if not consumed:
            problems.append("the dismissing press reached the other client")
        if after_window["rect"] != window["rect"] or after_window["id"] != window["id"]:
            problems.append("the app window changed while its popover was dismissed")
        if problems:
            raise GateError("; ".join(problems))
        return (f"the app's menu popover (xdg_popup) opens on a click ({drawn}/{area} pixels drawn below the "
                "button) and a click on another client dismisses it without reaching that client; the next "
                "click there does (desktop-gates/popover.json, popover-*.png)")

    # ---- V-WINDOW-BUTTONS (maximize, restore, minimize, Alt+Tab) ----------
    def buttons(self):
        value = self.focus_main()
        fixture, window = self.main(value)
        original, ident = window["rect"], window["id"]
        if fixture["size"] != original[2:]:
            raise GateError(f"GTK's window size {fixture['size']} is not the compositor's window geometry {original}")
        area = work_area(value["scene"])
        self.qmp.click(*widget_point(original, fixture["bounds"]["maximize"]))
        maxed = self.wait(lambda v: v["fixtures"]["main"]["maximized"] and v["fixtures"]["main"]["size"] == area[2:]
                          and self.main(v)[1]["rect"] == area, 10,
                          f"the maximize button did not fill the work area {area}")
        fixture, window = self.main(maxed)
        self.qmp.click(*widget_point(window["rect"], fixture["bounds"]["maximize"]))
        self.wait(lambda v: not v["fixtures"]["main"]["maximized"] and v["fixtures"]["main"]["size"] == original[2:]
                  and self.main(v)[1]["rect"] == original, 10,
                  f"the restore button did not return the window to {original}")
        restored = self.state()
        fixture, window = self.main(restored)
        self.qmp.click(*widget_point(window["rect"], fixture["bounds"]["minimize"]))
        self.wait(lambda v: ident in (v["scene"]["minimized"] or []) and v["scene"]["focused"] != ident, 10,
                  "the minimize button did not minimize the window")
        self.qmp.keys("alt", "tab")
        self.wait(lambda v: ident not in (v["scene"]["minimized"] or []) and v["scene"]["focused"] == ident
                  and self.main(v)[1]["rect"] == original, 10,
                  "Alt+Tab did not restore and focus the minimized window at its rectangle")
        return original, area

    def close(self):
        value = self.focus_main()
        fixture, window = self.main(value)
        self.qmp.click(*widget_point(window["rect"], fixture["bounds"]["close"]))
        gone = self.wait(lambda v: not v["fixtures"]["main"]["alive"]
                         and fixture_window(v["scene"], fixture) is None, 15,
                         "the close button did not close the window and end the app")
        self.save("window-buttons.json", gone)

    # ---- V-MINIMIZE-ANIMATION --------------------------------------------
    def open_dash(self, ident):
        """Super, until the overview's dash is on screen and has published
        the window's icon rectangle (GNOME's Dash._updateIconGeometry)."""
        self.qmp.keys("meta_l")

        def shown(v):
            scene = v["scene"]
            if not scene["overview_open"] or not any(layer.get("namespace") == "tuna-shell-dash"
                                                     for layer in scene["layers"] or []):
                return False
            rect = self.main(v)[1]["rect"]
            return published_dash_icon(scene, ident, window_output(scene, rect)) is not None
        self.wait(shown, 10, "Super did not show the overview's dash with the window's icon")
        time.sleep(1.5)
        return self.state()

    def restore_problems(self, back, ident, original):
        problems = transition_problems(back, ident, "unminimize")
        final = self.main(back)[1] if back["fixtures"].get("main") else None
        if final is None or final["rect"] != original:
            problems.append(f"the restored window is at {final and final['rect']}, not {original}")
        return problems

    def minimize(self):
        """GNOME 51's minimize for a Wayland window (#894), in both states of
        the overview, each with its own restore. Overview closed: the 400 ms
        animation to the monitor's leading corner (GNOME never sets icon
        geometry on Wayland). Overview open, its dash on screen: no animation
        at all, as windowManager.js 51.1 `_shouldAnimate()` is false there."""
        value = self.state()
        if value["scene"].get("animations_enabled") is not True:
            raise GateError("animations are off in the installed session")
        value = self.focus_main()
        _, window = self.main(value)
        ident, original = window["id"], window["rect"]
        output = window_output(value["scene"], original)
        corner = leading_corner(output)

        # Dash hidden: the icon it published while shown must not be used.
        self.open_dash(ident)
        self.qmp.keys("esc")
        self.wait(lambda v: not v["scene"]["overview_open"], 10, "Escape did not close the overview")
        time.sleep(0.6)
        value = self.focus_main()
        hidden_icon = published_dash_icon(value["scene"], ident, output)
        if hidden_icon is None:
            raise GateError("the window's dash icon was not published once the dash was hidden")
        gone = self.watched("minimize", ident, lambda: self.qmp.keys("meta_l", "h"))
        self.save("minimize.json", gone)
        problems = transition_problems(gone, ident, "minimize")
        problems += target_problems(gone["samples"], corner, "the leading corner, the dash hidden (not its icon "
                                    f"{hidden_icon}):")
        if problems:
            raise GateError("; ".join(problems))
        back = self.watched("unminimize", ident, lambda: self.qmp.keys("alt", "tab"))
        self.save("unminimize.json", back)
        problems = self.restore_problems(back, ident, original)
        if problems:
            raise GateError("; ".join(problems))

        # Overview open, its dash on screen with the window's icon: GNOME 51
        # animates nothing. windowManager.js 51.1 `_shouldAnimate()` is false
        # while `Main.overview.visible && !Main.overview.closing`, so
        # `_minimizeWindow` completes the window's own minimize request at once,
        # with no frame toward the dash icon or anywhere else.
        value = self.open_dash(ident)
        icon = published_dash_icon(value["scene"], ident, output)
        if icon is None:
            raise GateError("the window's dash icon is not published with the dash on screen")
        requests = value["fixtures"]["main"]["minimize_requests"]
        docked = self.watched("minimize", ident, lambda: None, request="main")
        self.save("minimize-dash.json", docked)
        problems = instant_problems(docked, ident)
        if docked["fixtures"]["main"]["minimize_requests"] != requests + 1:
            problems.append("the window never asked to be minimized")
        if problems:
            raise GateError("; ".join(problems))
        # Its preview in the open overview brings it back (as G-WINDOW-MENU)
        # and the overview closes onto it.
        settled = self.wait(lambda v: v["scene"]["overview_open"] and (v["scene"]["overview_progress"] or 0) >= 1
                            and any(p.get("id") == ident for p in v["scene"]["previews"] or []), 10,
                            "the overview did not show the minimized window's preview")
        x, y, w, h = next(p["rect"] for p in settled["scene"]["previews"] if p.get("id") == ident)
        picked = self.watched("unminimize", ident, lambda: self.qmp.click(x + w // 2, y + h // 2))
        self.save("unminimize-dash.json", picked)
        closed = self.wait(lambda v: not v["scene"]["overview_open"] and v["scene"]["focused"] == ident, 10,
                           "picking the minimized window's preview did not close the overview onto it")
        final = self.main(closed)[1]
        if ident in (closed["scene"].get("minimized") or []) or final["rect"] != original:
            raise GateError(f"the preview left the window minimized or at {final['rect']}, not {original}")
        return (f"GNOME 51's minimize: with the overview closed, Super+H runs the 400 ms minimize frame by frame to "
                f"the leading corner {corner}, not the published dash icon {hidden_icon} "
                f"({len(gone['samples'])} frames), and Alt+Tab restores it over {len(back['samples'])} frames; with "
                f"the overview open (dash icon {icon} on screen), the window's own minimize request minimizes it at "
                "once with no frame drawn (_shouldAnimate), and its overview preview restores it to its rectangle "
                f"({len(picked['samples'])} restore frames) (desktop-gates/minimize*.json, unminimize*.json)")

    # ---- V-MOTION-POLICY --------------------------------------------------
    def set_motion(self, *values):
        applied = self.guest("gates-motion", "set", *values)
        if (applied["enable-animations"], applied["reduced-motion"]) != values:
            raise GateError(f"the motion settings read back {applied}, not {values}")

    def motion_minimize(self, level, name):
        """Apply `level` live, then minimize the main window with Super+H.
        Returns its ID, its rectangle and the number of frames observed."""
        self.set_motion(*MOTION_SETTINGS[level])
        self.wait(lambda v: v["scene"].get("motion_policy") == level, 10,
                  f"the compositor's motion policy never reached {level!r}")
        _, window = self.main(self.focus_main())
        ident, buffer = window["id"], window.get("buffer_rect")
        if not buffer:
            raise GateError("the main window has no buffer rectangle")
        gone = self.watched("minimize", ident, lambda: self.qmp.keys("meta_l", "h"),
                            seconds=INSTANT_WATCH_SECONDS if level == "off" else 6)
        self.save(f"{name}.json", {"undisturbed": buffer, "watch": gone})
        problems = motion_minimize_problems(gone, ident, level, buffer)
        if problems:
            raise GateError(f"{name}: " + "; ".join(problems))
        return ident, window["rect"], len(gone["samples"])

    def motion_restore(self, ident, original):
        """Alt+Tab, until the window is back and no restore runs."""
        self.qmp.keys("alt", "tab")
        self.wait(lambda v: ident not in (v["scene"].get("minimized") or []) and v["scene"]["focused"] == ident
                  and self.main(v)[1]["rect"] == original
                  and not any(run.get("window") == ident for run in
                              (v["scene"].get("window_lifecycle") or {}).get("restoring") or []), 10,
                  f"Alt+Tab did not restore the window to {original}")

    def motion(self):
        """GNOME's motion preferences, each applied to the running session."""
        original = self.guest("gates-motion", "get")
        try:
            ident, rect, full = self.motion_minimize("full", "motion-full")
            self.motion_restore(ident, rect)

            ident, rect, reduced = self.motion_minimize("fade-only", "motion-reduced")
            back = self.watched("unminimize", ident, lambda: self.qmp.keys("alt", "tab"),
                                seconds=INSTANT_WATCH_SECONDS)
            self.save("motion-reduced-restore.json", back)
            problems = instant_restore_problems(back, ident, rect)
            if problems:
                raise GateError("motion-reduced-restore: " + "; ".join(problems))

            ident, rect, _ = self.motion_minimize("off", "motion-off")
            self.motion_restore(ident, rect)

            ident, rect, again = self.motion_minimize("full", "motion-full-again")
            self.motion_restore(ident, rect)
        finally:
            self.set_motion(original["enable-animations"], original["reduced-motion"])
        return (f"the motion preferences apply live to Super+H: full fades and moves the window over {full} frames, "
                f"reduced motion fades it in place over {reduced} frames and restores it at once, animations off "
                f"minimizes it at once with no frame, and full animates again over {again} frames "
                "(compositor state, desktop-gates/motion-*.json)")

    # ---- V-TRAY ---------------------------------------------------------
    def tray(self):
        self.guest("gates-tray-start", self.key)
        shown = self.wait_tray(lambda o: tray_point(o, o["scene"]) is not None, "never showed in the top bar")
        item = tray_nodes(shown, TRAY_TITLE)[0]
        point = tray_point(shown, shown["scene"])
        before = self.frame("tray-shown")
        self.qmp.click(*point)
        opened = self.wait_tray(lambda o: any(n["showing"] for n in tray_nodes(o, TRAY_ROW)),
                                "a click on the item did not open its menu")
        menu = self.frame("tray-menu")
        self.qmp.keys("esc")
        self.wait_tray(lambda o: not any(n["showing"] for n in tray_nodes(o, TRAY_ROW)),
                       "Escape left the item's menu open")
        self.guest("gates-tray-stop", self.key)
        gone = self.wait_tray(lambda o: not tray_nodes(o, TRAY_TITLE) and not o["stub"],
                              "stayed in the top bar after the item exited")
        self.save("tray.json", {"shown": shown, "point": point, "opened": opened, "gone": gone})
        drawn = changed_pixels(before, menu, clip([point[0] - 200, point[1] + 12, 400, 200]))
        problems = []
        if not item.get("tooltip"):
            problems.append("the item showed without its tooltip")
        if item.get("toplevel") != "Top Bar":
            problems.append(f"the item is in {item.get('toplevel')!r}, not the top bar")
        if drawn < 400:
            problems.append(f"the open menu changed only {drawn} pixels below the item")
        if problems:
            raise GateError("; ".join(problems))
        return (f"a StatusNotifierItem shows in the top bar at {list(point)} with its tooltip, a click opens "
                f"its menu ({drawn} pixels drawn), Escape closes it, and it leaves when the item exits "
                "(desktop-gates/tray.json, tray-*.png)")

    # ---- V-A11Y-CLIENT --------------------------------------------------
    def a11y_client(self):
        value = self.guest("gates-a11y-client", self.key, timeout=120)
        self.save("a11y-client.json", value)
        problems = a11y_client_problems(value)
        if problems:
            raise GateError("; ".join(problems))
        return ("an external GTK client's Gtk.Settings followed enable-animations false then true live, "
                "and the compositor's animations_enabled agreed after each change "
                "(desktop-gates/a11y-client.json)")

    # ---- V-A11Y-RESTART -------------------------------------------------
    def wait_guest(self, action, args, predicate, timeout, message):
        """Poll a guest read that may itself fail while the shell restarts."""
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            try:
                last = self.guest(action, *args, timeout=60)
                if predicate(last):
                    return last
            except GateError as error:
                last = {"error": str(error)}
            time.sleep(0.3)
        self.save(f"timeout-{len(self.log):03d}.json", {"message": message, "last": last})
        raise GateError(message)

    def wait_bar(self, predicate, message, timeout=30):
        return self.wait_guest("gates-a11y", ["Top Bar"], lambda o: predicate(o["nodes"]), timeout, message)

    def wait_menu_key(self, name, want, message):
        return self.wait_guest("gates-a11y-menu", ["get"], lambda v: v[name] == want, 10, message)

    def open_a11y_menu(self, when):
        """Click the indicator, then Tab to the row. Returns its node."""
        shown = self.wait_bar(lambda nodes: named(nodes, A11Y_MENU),
                              f"the accessibility indicator did not show {when}")
        point = bar_button_point(named(shown["nodes"], A11Y_MENU), shown["scene"])
        if point is None:
            raise GateError(f"the accessibility indicator is not one top bar button {when}")
        self.qmp.click(*point)
        opened = self.wait_bar(lambda nodes: named(nodes, A11Y_ROW),
                               f"a click on the indicator did not open its menu {when}")
        for _ in range(16):
            rows = [n for n in named(opened["nodes"], A11Y_ROW) if n["focused"]]
            if len(rows) == 1:
                return rows[0]
            self.qmp.keys("tab")
            time.sleep(0.3)
            opened = self.guest("gates-a11y", "Top Bar", timeout=60)
        raise GateError(f"Tab never reached {A11Y_ROW} in the accessibility menu {when}")

    def close_a11y_menu(self):
        self.qmp.keys("esc")
        self.wait_bar(lambda nodes: not named(nodes, A11Y_ROW), "Escape left the accessibility menu open")

    def dismiss_a11y(self):
        """Whatever a failed step left open: the run dialog or the menu."""
        if run_dialog_open(self.state()):
            self.qmp.keys("esc")
            self.wait(lambda v: not run_dialog_open(v), 10, "Escape left the run dialog open")
        if named(self.guest("gates-a11y", "Top Bar", timeout=60)["nodes"], A11Y_ROW):
            self.close_a11y_menu()

    def restart_shell(self):
        """Alt+F2, r, Return: GNOME's internal restart command."""
        before = self.guest("gates-shell")
        if len(before["shells"]) != 1 or before["shells"][0]["pid"] != before["supervised"]:
            raise GateError(f"not one supervised shell before the restart: {before}")
        self.qmp.keys("alt", "f2")
        self.wait(run_dialog_open, 10, "Alt+F2 did not open the run dialog")
        time.sleep(1)  # its fade, and the entry's focus
        self.qmp.keys("r")
        self.qmp.keys("ret")
        after = self.wait_guest(
            "gates-shell", [], lambda v: len(v["shells"]) == 1 and v["shells"] != before["shells"]
            and v["shells"][0]["pid"] == v["supervised"], 30, "Alt+F2 r did not restart the shell")
        self.shell_restarts.append({"old": before["shells"][0], "new": after["shells"][0]})
        if after["restarts_used"] != before["restarts_used"]:
            raise GateError(f"the restart spent the crash budget: {before} -> {after}")

    def a11y_restart(self):
        original = self.guest("gates-a11y-menu", "get")
        evidence = {"original": original}
        try:
            for name in original:
                self.guest("gates-a11y-menu", "set", name, "false")
            self.wait_bar(lambda nodes: nodes and not named(nodes, A11Y_MENU),
                          "the accessibility indicator shows with always-show off and no feature on")
            self.guest("gates-a11y-menu", "set", "always-show", "true")
            evidence["row"] = self.open_a11y_menu("before the restart")
            if evidence["row"]["checked"]:
                raise GateError(f"{A11Y_ROW} is checked with visual-bell off")
            self.qmp.keys("spc")
            self.wait_menu_key("visual-bell", "true", f"Space on {A11Y_ROW} did not set visual-bell")
            self.frame("a11y-menu-before-restart")
            self.close_a11y_menu()

            windows = sorted(w["id"] for w in self.state()["scene"]["windows"])
            self.restart_shell()
            evidence["restart"] = self.shell_restarts[-1]
            evidence["kept"] = self.guest("gates-a11y-menu", "get")
            if evidence["kept"] != {"always-show": "true", "visual-bell": "true"}:
                raise GateError(f"always-show or visual-bell did not persist: {evidence['kept']}")
            evidence["restarted_row"] = self.open_a11y_menu("after the restart")
            self.frame("a11y-menu-after-restart")
            if not evidence["restarted_row"]["checked"]:
                raise GateError(f"the restarted menu shows {A11Y_ROW} unchecked")
            now = sorted(w["id"] for w in self.state()["scene"]["windows"])
            if now != windows:
                raise GateError(f"the open windows changed across the restart: {windows} -> {now}")
            self.qmp.keys("spc")
            self.wait_menu_key("visual-bell", "false", f"the restarted menu's {A11Y_ROW} did not clear visual-bell")
            self.close_a11y_menu()
            # The preference alone still holds the indicator up, until it goes.
            self.wait_bar(lambda nodes: named(nodes, A11Y_MENU),
                          "always-show did not keep the restarted shell's indicator up")
            self.guest("gates-a11y-menu", "set", "always-show", "false")
            self.wait_bar(lambda nodes: nodes and not named(nodes, A11Y_MENU),
                          "the restarted shell's indicator did not follow always-show off")

            evidence["gtk3"] = self.guest("gates-a11y-client", self.key, "3.0", timeout=120)
            problems = a11y_client_problems(evidence["gtk3"], gtk=3)
            if problems:
                raise GateError("; ".join(problems))
        finally:
            self.save("a11y-restart.json", evidence)
            self.unwind(self.dismiss_a11y,
                        *[lambda name=name: self.guest("gates-a11y-menu", "set", name, original[name])
                          for name in original])
        old, new = evidence["restart"]["old"]["pid"], evidence["restart"]["new"]["pid"]
        return (f"always-show-universal-access-status shows the accessibility menu and Space checks {A11Y_ROW}; "
                f"Alt+F2 r restarts the shell once ({old} -> {new}) with every window kept, and its menu shows again, "
                "the row still checked, and follows both settings live; an external GTK3 client followed "
                "enable-animations false then true with the compositor (desktop-gates/a11y-restart.json, "
                "a11y-menu-*.png)")

    # ---- V-A11Y-FOCUS ---------------------------------------------------
    def bar_sample(self, run, reference, rects, label=None):
        """One frame's fill levels, timed on this clock before and after its
        capture; kept as a PNG when it has a label."""
        start = time.monotonic()
        image = self.frame(label) if label else self.grab("a11y-focus-sample")
        sample = {"start": start, "end": time.monotonic(),
                  "levels": {name: focus_level(reference, image, rect) for name, rect in rects.items()}}
        run["samples"].append(sample)
        return sample

    def focus_run(self, run, seconds, chord, reference, rects):
        """Press `chord` and follow the fill until it clears, or long enough to
        say that it does not."""
        label, target = f"a11y-focus-{run['case']}", run["target"]
        before = self.bar_sample({"samples": []}, reference, rects, f"{label}-before")
        shown = [name for name, level in before["levels"].items() if not unlit(level)]
        if shown:
            raise GateError(f"{', '.join(shown)} lit before {'+'.join(chord)}")
        if run["phase"] is not None:
            # GTK's timers end on one sub-second phase. A key 0.45 s past it
            # keeps the time shown clear of where that rounding jumps.
            time.sleep((run["phase"] + 0.45 - time.monotonic()) % 1)
        run["key"] = time.monotonic()
        self.qmp.keys(*chord)
        lit = None
        while True:
            sample = self.bar_sample(run, reference, rects)
            shows = fill_shows(sample["levels"][target])
            if lit is None and shows:
                lit = sample["end"]
                self.bar_sample(run, reference, rects, f"{label}-lit")
            elif lit is None and sample["end"] - run["key"] > FOCUS_ONSET_SECONDS:
                break
            elif lit is not None and (not shows or sample["start"] - lit
                                      >= (FOREVER_SECONDS if seconds is None else seconds + 2)):
                break
            time.sleep(0.03)
        self.frame(f"{label}-end")

    def bar_focus(self, message):
        """The names of the top bar controls AT-SPI reports focused."""
        nodes = self.wait_bar(bool, message)["nodes"]
        return sorted({n["name"] for n in nodes if n["focused"]})

    def leave_bar(self):
        self.qmp.keys("esc")
        self.wait_bar(lambda nodes: nodes and not any(n["focused"] for n in nodes),
                      "Escape did not return the keyboard from the top bar")

    def restore_focus_timeout(self, original):
        value = self.guest("gates-a11y-focus", "restore")
        if value["timeout"] != original:
            raise GateError(f"keyboard-focus-visible-timeout is {value['timeout']}, not the original {original}")

    def a11y_focus(self):
        toolkit = self.guest("gates-a11y-focus", "get")
        evidence = {"toolkit": toolkit, "runs": []}
        spans = {}
        try:
            if toolkit["property"] is not True:
                raise GateError(f"GTK {toolkit['gtk']} has no {FOCUS_PROPERTY} property: "
                                "this image would only test the shell's fallback timer")
            shell = self.guest("gates-shell")["shells"]
            self.move(1200, 780)  # a hovered button has the same fill
            bar = self.wait_bar(lambda nodes: all(named(nodes, name) for name in (ACTIVITIES, CLOCK, SYSTEM)),
                                "the top bar does not show its three buttons")
            rects = {name: bar_button_rect(named(bar["nodes"], name), bar["scene"])
                     for name in (ACTIVITIES, CLOCK, SYSTEM)}
            evidence["rects"] = rects
            if None in rects.values():
                raise GateError(f"a top bar control is not one button: {rects}")
            time.sleep(1)  # the hover fill fades
            reference = self.frame("a11y-focus-reference")

            target, phase = None, None
            for case, value, seconds in FOCUS_CASES:
                self.guest("gates-a11y-focus", "set", value)
                time.sleep(0.5)
                for _ in range(FOCUS_ATTEMPTS):
                    target, chord = {None: (ACTIVITIES, ("ctrl", "alt", "tab")), ACTIVITIES: (CLOCK, ("tab",)),
                                     CLOCK: (ACTIVITIES, ("shift", "tab"))}[target]
                    run = {"case": case, "timeout": value, "target": target, "chord": chord, "phase": phase,
                           "samples": []}
                    evidence["runs"].append(run)
                    self.focus_run(run, seconds, chord, reference, rects)
                    run["verdict"], run["why"], run["seconds"] = verdict, why, span = focus_verdict(run, seconds)
                    if verdict == "fail":
                        raise GateError(f"timeout {value}: {why}")
                    run["focused"] = self.bar_focus("the top bar's AT-SPI tree did not answer")
                    if run["focused"] != [target]:
                        raise GateError(f"timeout {value}: AT-SPI reports keyboard focus on {run['focused']}, "
                                        f"not only {target}, at the end of its fill")
                    if span[1] is not None:
                        phase = run["samples"][-1]["start"]  # the first unlit frame
                    if verdict == "pass":
                        spans[case] = span
                        break
                else:
                    raise GateError(f"timeout {value}: captures too slow to time the fill in {FOCUS_ATTEMPTS} "
                                    f"tries, the last: {why}")
            now = self.guest("gates-shell")["shells"]
            if now != shell:
                raise GateError(f"the shell restarted during the gate: {shell} -> {now}")
        finally:
            self.save("a11y-focus.json", evidence)
            self.unwind(self.leave_bar, lambda: self.restore_focus_timeout(toolkit["timeout"]))
        return (f"GTK {toolkit['gtk']} has {FOCUS_PROPERTY}; Ctrl+Alt+Tab, Tab and Shift+Tab light exactly the "
                "focused top bar control, and with no shell restart its fill clears after "
                + ", ".join(f"{least} to {most} s ({case})" for case, (least, most) in spans.items() if most)
                + f" and is still lit after {spans['forever'][0]} s at 0, with keyboard focus kept "
                "(desktop-gates/a11y-focus.json, a11y-focus-*.png)")

    def night_light(self):
        original = self.guest("gates-night-light", "get")
        cursor_moved = False
        # The untinted cursor may be on the cursor plane (#1931), which QEMU's
        # screendump leaves out. At 6495 K the renderer draws it, with gains
        # that change no 8-bit value by a whole level; a step under 10 K also
        # applies at once.
        near_neutral = 6495
        try:
            fixture = self.guest("gates-start", "night-light", self.key)
            self.guest("gates-night-light", "set", "false", "6500")
            value = self.wait_night_light(False, 6500)
            window = fixture_window(value["scene"], fixture["fixture"])
            if window is None:
                raise GateError("the Night Light pixel fixture window did not map")
            rect = window["rect"]
            sample = [rect[0] + rect[2] // 2 - 8, rect[1] + rect[3] // 2 - 8, 16, 16]
            cursor_point = (rect[0] + rect[2] // 2 + 32, rect[1] + rect[3] // 2)
            if not inside(cursor_point, rect):
                raise GateError(f"cursor sample point {cursor_point} is outside the fixture window {rect}")
            self.move(*cursor_point)
            cursor_moved = True
            pointer = self.state().get("scene", {}).get("pointer_position")
            if (not isinstance(pointer, (list, tuple)) or len(pointer) != 2
                    or any(type(value) not in (int, float) for value in pointer)):
                raise GateError(f"the compositor did not report the Night Light cursor position: {pointer}")
            regions = [
                {"name": "fixture-window", "kind": "window", "rect": sample,
                 "baseline": [204, 102, 51]},
                {"name": "rendered-cursor", "kind": "cursor",
                 "rect": [round(pointer[0]) + 2, round(pointer[1]) + 2, 12, 12],
                 "background": [204, 102, 51]},
            ]
            self.guest("gates-night-light", "set", "true", str(near_neutral))
            self.guest("gates-night-light", "preview")
            self.wait_night_light(True, near_neutral)
            deadline = time.monotonic() + 5
            neutral = self.frame("night-light-neutral")
            while not cursor_visible(neutral, regions[1]) and time.monotonic() < deadline:
                time.sleep(0.3)
                neutral = self.frame("night-light-neutral")
            self.guest("gates-night-light", "set", "true", "2700")
            self.guest("gates-night-light", "preview")
            self.wait_night_light(True, 2700)
            warm = self.frame("night-light-warm")
            problems = night_light_pixel_problems(neutral, warm, regions)
            self.save("night-light.json", {"reference": "GNOME 51 colord Planckian blackbody at 2700 K",
                                           "regions": regions, "problems": problems})
            if problems:
                raise GateError("; ".join(problems))
            return ("the installed framebuffer's Night Light tint matches GNOME 51's colord "
                    "2700 K blackbody within 3 levels in the window and cursor "
                    "(desktop-gates/night-light-*.png)")
        finally:
            try:
                self.guest("gates-night-light", "set", str(original["enabled"]).lower(),
                           str(original["temperature"]))
                self.wait_night_light(original["active"], original["current_temperature"])
            finally:
                if cursor_moved:
                    self.move(1200, 780)

    def painted(self, evidence, label, points, want, message, tolerance=COLOR_TOLERANCE):
        """Wait for the desktop to show `want` at `points`."""
        deadline = time.monotonic() + REPAINT_SECONDS
        while True:
            seen = evidence[label] = self.pixels(f"background-{label}", points)
            problems = background_problems(seen, want, tolerance)
            if not problems:
                return seen
            if time.monotonic() >= deadline:
                raise GateError(f"{message}: " + "; ".join(problems))
            time.sleep(0.5)

    # ---- V-BACKGROUND-COLORS --------------------------------------------
    def background_colors(self):
        """The nested G-WALLPAPER-COLORS on the installed session. Windows
        cover the first workspace (the maximized bystander, the lifecycle's
        own), so it samples on the first empty one."""
        original = self.guest("gates-appearance", "get")
        scene = self.state()["scene"]
        home, empty = scene["active_workspace"], empty_workspace(scene)
        evidence = {"original": original}

        def painted(label, want, message, tolerance=COLOR_TOLERANCE):
            return self.painted(evidence, label, points, want, message, tolerance)

        def unchanged(label, before, message):
            # Nothing should repaint: leave a wrong one its crossfade to show.
            time.sleep(CROSSFADE_SECONDS)
            seen = evidence[label] = self.pixels(f"background-{label}", points)
            problems = background_problems(seen, before, SAME_TOLERANCE)
            if problems:
                raise GateError(f"{message}: " + "; ".join(problems))

        def corners(upper_left, bottom_left, bottom_right):
            return dict(zip(CORNERS, (upper_left, bottom_left, bottom_right)))
        try:
            points = evidence["points"] = corner_points(self.to_workspace(empty)["scene"])
            time.sleep(1)  # the switch's slide and the popup's fade
            first = evidence["picture"] = self.pixels("background-picture", points)
            try:
                self.set_appearance(primary_color="#ff00ff")
                unchanged("picture-over-primary", first, "primary-color showed over the image's opaque picture")
                self.set_appearance(color_shading_type="solid", primary_color="#ff0000", picture_options="none")
                message = "solid shading did not paint primary-color red"
                painted("solid", corners(RED, RED, RED), message)
                # Within tolerance is not the end of the crossfade: later
                # frames are compared with the finished colour (run
                # 52944432753 kept (217, 2, 6), then saw (255, 0, 0)).
                time.sleep(CROSSFADE_SECONDS)
                solid = painted("solid", corners(RED, RED, RED), message)
                self.set_appearance(secondary_color="#00ff00")
                unchanged("solid-secondary", solid, "secondary-color changed a solid background")
                self.set_appearance(primary_color="#ffff00")
                painted("solid-primary", corners(YELLOW, YELLOW, YELLOW),
                        "a live primary-color change did not repaint yellow")
                self.set_appearance(primary_color="#ff0000", secondary_color="#0000ff",
                                    color_shading_type="horizontal")
                painted("horizontal", corners(RED, RED, BLUE),
                        "horizontal shading did not run red to blue from left to right")
                self.set_appearance(color_shading_type="vertical")
                painted("vertical", corners(RED, BLUE, BLUE),
                        "vertical shading did not run red to blue from top to bottom")
            finally:
                self.unwind(*[lambda key=key: self.guest("gates-appearance", "set", key, original[key])
                              for key in BACKGROUND_KEYS])
            painted("restored", first, "restoring the settings did not bring the first picture back", SAME_TOLERANCE)
        finally:
            self.save("background-colors.json", evidence)
            self.unwind(lambda: self.to_workspace(home))
        return ("on the installed framebuffer the image's opaque picture hides primary-color; without a picture, solid "
                "shading paints primary-color and ignores secondary-color, a live primary-color change repaints, "
                "horizontal and vertical shading run between the two colours on their own axis, and restoring the "
                "settings brings the first picture back (desktop-gates/background-*.png, background-colors.json)")

    # ---- V-BACKGROUND-PLACEMENT, V-BACKGROUND-SLIDESHOW ------------------
    def with_pictures(self, label, body):
        """Run `body(uris, evidence)` over an empty workspace with the
        fixture's pictures in place, then put everything back: the settings,
        the first picture's pixels, the files and the workspace."""
        original = self.guest("gates-appearance", "get")
        scene = self.state()["scene"]
        home, evidence = scene["active_workspace"], {"original": original, "points": PICTURE_POINTS}
        try:
            uris = self.guest("gates-wallpaper", "start", self.key)["uris"]
            shown = self.to_workspace(empty_workspace(scene))["scene"]
            for x, y in PICTURE_POINTS.values():
                clear_point(shown, [x], [y])
            time.sleep(1)  # the switch's slide and the popup's fade
            first = evidence["before"] = self.pixels(f"background-{label}-before", PICTURE_POINTS)
            try:
                self.set_appearance(primary_color="#ff00ff", color_shading_type="solid")
                body(uris, evidence)
            finally:
                self.unwind(*[lambda key=key: self.guest("gates-appearance", "set", key, original[key])
                              for key in BACKGROUND_KEYS])
            self.painted(evidence, f"{label}-restored", PICTURE_POINTS, first,
                         "restoring the settings did not bring the first picture back", SAME_TOLERANCE)
        finally:
            self.save(f"background-{label}.json", evidence)
            self.unwind(lambda: self.guest("gates-wallpaper", "stop", self.key), lambda: self.to_workspace(home))

    def set_picture(self, uri):
        """Both keys: whichever the session's colour scheme reads."""
        self.set_appearance(picture_uri=uri, picture_uri_dark=uri)

    def background_placement(self):
        def body(uris, evidence):
            for name, placements in (("day.png", PLACEMENT_PARTS), ("night.svg", ("centered", "zoom"))):
                self.set_picture(uris[name])
                for placement in placements:
                    self.set_appearance(picture_options=placement)
                    self.painted(evidence, f"{name.replace('.', '-')}-{placement}", PICTURE_POINTS,
                                 placement_colors(name, placement), f"{name} is not drawn {placement}")
        self.with_pictures("placement", body)
        return ("on the installed framebuffer a 320 px PNG is drawn centered, scaled, stretched, tiled, zoomed and "
                "spanned where GNOME places it on this one output (spanned as stretched), with primary-color where it "
                "does not reach, and an SVG of that size centered and zoomed; the first picture comes back "
                "(desktop-gates/background-placement.json, background-*.png)")

    def background_slideshow(self):
        def body(uris, evidence):
            self.set_appearance(picture_options="zoom")
            show = evidence["slideshow"] = self.guest("gates-wallpaper", "slideshow", self.key)
            self.set_picture(show["uri"])
            samples = evidence["samples"] = []
            self.painted(evidence, "slideshow-first", PICTURE_POINTS, slideshow_colors(0),
                         "the slideshow did not start with its day picture")
            deadline = time.monotonic() + CYCLE_SECONDS + STATIC_SECONDS + LAG_SECONDS

            def phase():
                return self.guest("gates-wallpaper", "clock", self.key)["now"] - show["start"]
            before = phase()
            for stage, least, most in STAGES:
                while True:
                    seen = self.pixels(f"background-slideshow-{stage}", PICTURE_POINTS)
                    after = phase()
                    samples.append({"stage": stage, "from": before, "to": after, "seen": seen})
                    problems = slideshow_problems(seen, before, after)
                    if problems:
                        raise GateError("; ".join(problems))
                    before = after
                    if least <= shown_share(seen) <= most:
                        break
                    if time.monotonic() >= deadline:
                        raise GateError(f"one cycle of the slideshow never showed {stage}")
                    time.sleep(0.5)
            self.set_picture(uris["cut.xml"])
            self.painted(evidence, "slideshow-malformed", PICTURE_POINTS, dict.fromkeys(PICTURE_POINTS, MAGENTA),
                         "a malformed XML slideshow did not fall back to primary-color")
        self.with_pictures("slideshow", body)
        return (f"on the installed framebuffer a {CYCLE_SECONDS} s GNOME XML slideshow follows the guest's clock for a "
                f"whole cycle, within {LAG_SECONDS} s: its PNG day, a blend, its SVG night, a blend back and day "
                "again; a malformed XML paints primary-color, and the first picture comes back "
                "(desktop-gates/background-slideshow.json, background-slideshow-*.png)")

    # ---- V-BACKGROUND-CLOCK-STEP ----------------------------------------
    def background_clock_step(self):
        def body(uris, evidence):
            day, night = slideshow_colors(0), slideshow_colors(1)

            def followed(label, want, message, *step):
                """Step the clock, then wait that little while for `want`."""
                begun = time.monotonic()
                evidence[f"{label}-clock"] = self.guest("gates-clock", *step)
                while True:
                    seen = evidence[label] = self.pixels(f"background-{label}", PICTURE_POINTS)
                    evidence[f"{label}-seconds"] = time.monotonic() - begun
                    problems = background_problems(seen, want, COLOR_TOLERANCE)
                    if evidence[f"{label}-seconds"] <= STEP_DEADLINE_SECONDS and not problems:
                        return
                    if evidence[f"{label}-seconds"] >= STEP_DEADLINE_SECONDS:
                        raise GateError(f"{message} within {STEP_DEADLINE_SECONDS} s: " + "; ".join(problems))
                    time.sleep(0.5)
            self.set_appearance(picture_options="zoom")
            show = evidence["slideshow"] = self.guest("gates-wallpaper", "step-slideshow", self.key)
            self.set_picture(show["uri"])
            self.painted(evidence, "step-day", PICTURE_POINTS, day, "the slideshow did not start with its day picture")
            # Stepped, night must still hold for the whole deadline.
            age = self.guest("gates-wallpaper", "clock", self.key)["now"] - show["start"]
            if age > STEP_MAX_AGE_SECONDS:
                raise GateError(f"{age:.0f} s into the slideshow is too near its slide boundary for a step to "
                                "prove anything")
            try:
                followed("step-forward", night, "the desktop did not follow the clock stepped forward",
                         "step", str(STEP_SECONDS))
                followed("step-back", day, "the desktop did not follow the clock put back", "restore")
            finally:
                self.unwind(lambda: self.guest("gates-clock", "restore"))
        self.with_pictures("clock-step", body)
        return (f"on the installed framebuffer an XML slideshow with {STEP_STATIC_SECONDS} s slides shows its night "
                f"picture within {STEP_DEADLINE_SECONDS} s of the guest's clock stepping {STEP_SECONDS} s forward, and "
                f"its day picture as soon after the clock is put back; no slide ends that soon "
                "(desktop-gates/background-clock-step.json, background-step-*.png)")

    # ---- V-CLOSE-DIALOG -------------------------------------------------
    def close_dialog(self):
        """G-CLOSE-DIALOG on the installed session. GTK answers pings from its
        main loop, so SIGSTOP hangs the window; pointer motion over it pings."""
        evidence = {}
        failed = True
        try:
            started = self.guest("gates-start", "hung", self.key)
            app_id, ident = started["fixture"]["app_id"], started["window"]["id"]

            def window(value):
                return fixture_window(value["scene"], started["fixture"])

            # A buffer: before its first one a window has only a provisional rectangle.
            value = self.wait(lambda v: v["scene"]["focused"] == ident and (window(v) or {}).get("buffer_rect"), 10,
                              "the hung fixture never took focus with its window drawn")
            if window(value).get("x11_window_id") is not None:
                raise GateError("the hung fixture is an X11 window, not a Wayland one")
            x, y, w, h = evidence["window"] = window(value)["rect"]

            def hover(offset):
                self.move(x + w // 2 + offset, y + h // 2)
            samples = evidence["responsive"] = []
            for step in range(9):
                hover(step * 3)
                samples.append({"t": time.monotonic(), "scene": self.state()["scene"]})
                time.sleep(1)
            problems = responsive_problems(samples, ident)
            if problems:
                raise GateError("; ".join(problems))

            evidence["stopped"] = self.guest("gates-hang", self.key, "stop")
            hover(5)
            time.sleep(1)
            hover(9)
            self.wait(lambda v: close_dialogs(v["scene"]), 20,
                      "no close dialog for a window that stopped answering its pings")
            self.answer_close_dialog(app_id, WAIT, "close-dialog-wait", evidence)
            # It comes back check-alive-timeout later, so look for less than that.
            waited = self.wait(lambda v: not close_dialogs(v["scene"]), CHECK_ALIVE_SECONDS - 1,
                               "Wait left the close dialog up")["scene"]
            process = self.guest("gates-hang", self.key, "status")["state"]
            evidence["waited"] = {"scene": waited, "process": process}
            problems = waited_problems(waited, ident, process)
            if problems:
                raise GateError("; ".join(problems))

            self.wait(lambda v: close_dialogs(v["scene"]), 20,
                      "the dialog did not come back for an app still hung after Wait")
            self.answer_close_dialog(app_id, FORCE_QUIT, "close-dialog-force-quit", evidence)
            deadline = time.monotonic() + 20
            while True:
                scene = self.state()["scene"]
                process = self.guest("gates-hang", self.key, "status")["state"]
                evidence["force_quit"] = {"scene": scene, "process": process}
                problems = force_quit_problems(scene, ident, process)
                if not problems:
                    break
                if time.monotonic() >= deadline:
                    raise GateError("; ".join(problems))
                time.sleep(0.3)
            failed = False
        finally:
            try:
                self.guest("gates-hang", self.key, "retire")
                self.move(1200, 780)
            except (GateError, RuntimeError, OSError) as error:
                # Keep the gate's own failure; gates-stop retires the fixture again.
                if not failed:
                    raise
                self.log.append({"action": "close-dialog-retire", "error": str(error), "t": time.time()})
            finally:
                self.save("close-dialog.json", evidence)
        return ("a Wayland window answered its pings under pointer motion for 8 s with no dialog; held with "
                "SIGSTOP it got the Force Quit/Wait dialog, a click on Wait hid it and left the app stopped and "
                "mapped, it came back, and a click on Force Quit ended the app (desktop-gates/close-dialog*)")

    def answer_close_dialog(self, app_id, button, label, evidence):
        """Click `button` of the shown dialog, once it is laid out and read."""
        time.sleep(1)  # the new layer surface takes its allocation
        deadline = time.monotonic() + 20
        while True:
            shown = self.guest("gates-a11y", "Not Responding", timeout=60)
            problems = close_dialog_problems(shown["nodes"], shown["scene"], app_id)
            evidence[label] = {"nodes": shown["nodes"], "layers": shown["scene"].get("layers"), "problems": problems}
            if not problems:
                break
            if time.monotonic() >= deadline:
                raise GateError("; ".join(problems))
            time.sleep(0.4)
        self.frame(label)
        point = close_dialog_point(shown["nodes"], shown["scene"], app_id, button)
        evidence[label]["click"] = {"button": button, "point": point}
        self.qmp.click(*point)

    def wait_night_light(self, active, current_temperature):
        deadline = time.monotonic() + 30
        last = None
        while time.monotonic() < deadline:
            last = self.guest("gates-night-light", "get", timeout=10)
            if (last.get("active") is active
                    and last.get("current_temperature") == current_temperature):
                return self.state()
            time.sleep(0.15)
        raise GateError(f"Night Light did not reach {current_temperature} K / active={active}: {last}")

    def wait_tray(self, predicate, message):
        deadline = time.monotonic() + 30
        last = None
        while time.monotonic() < deadline:
            last = self.guest("gates-tray-observe", self.key, timeout=40)
            if predicate(last):
                return last
            time.sleep(0.3)
        self.save(f"tray-timeout-{len(self.log):03d}.json", last)
        raise GateError(f"the tray item {message}")


def run(qmp, agent, out, record, read_ppm):
    """All gates; each records pass or fail on its own. Raises only when
    fixture cleanup is unconfirmed, which would leave the lifecycle's own
    window baseline changed. Returns the deliberate shell restarts, for
    `baseline_after_restarts`."""
    gates = Gates(qmp, agent, out, record, read_ppm)
    setup_error = None
    original = None
    try:
        original = gates.guest("gates-settings", "get")
        gates.guest("gates-start", "bystander", gates.key)
        gates.guest("gates-start", "main", gates.key)
        gates.gate("V-CURSOR", gates.cursor, original)
        gates.guest("gates-settings", "set", original["cursor-size"], original["locate-pointer"])
        gates.gate("V-APP-POPOVER", gates.popover)
        buttons_error = None
        try:
            original_rect, area = gates.buttons()
        except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
            buttons_error = f"{type(error).__name__}: {error}"
        finally:
            gates.settle()
        gates.gate("V-MINIMIZE-ANIMATION", gates.minimize)
        gates.gate("V-MOTION-POLICY", gates.motion)
        try:
            gates.close()
        except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
            buttons_error = buttons_error or f"close: {type(error).__name__}: {error}"
        finally:
            gates.settle()
        if buttons_error:
            record("V-WINDOW-BUTTONS", False, buttons_error[:900])
        else:
            record("V-WINDOW-BUTTONS", True,
                   f"GTK's own title buttons: maximize fills the work area {area}, restore returns {original_rect}, "
                   "minimize hides it and Alt+Tab restores it there, close ends the app "
                   "(desktop-gates/window-buttons.json)")
        gates.recorded.add("V-WINDOW-BUTTONS")
        gates.gate("V-TRAY", gates.tray)
        gates.gate("V-A11Y-CLIENT", gates.a11y_client)
        gates.gate("V-A11Y-RESTART", gates.a11y_restart)
        gates.gate("V-A11Y-FOCUS", gates.a11y_focus)
        gates.gate("V-NIGHT-LIGHT", gates.night_light)
        gates.gate("V-BACKGROUND-COLORS", gates.background_colors)
        gates.gate("V-BACKGROUND-PLACEMENT", gates.background_placement)
        gates.gate("V-BACKGROUND-SLIDESHOW", gates.background_slideshow)
        gates.gate("V-BACKGROUND-CLOCK-STEP", gates.background_clock_step)
        gates.gate("V-CLOSE-DIALOG", gates.close_dialog)
    except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
        setup_error = f"{type(error).__name__}: {error}"
    finally:
        cleanup_error = None
        try:
            if original is not None:
                gates.guest("gates-settings", "set", original["cursor-size"], original["locate-pointer"])
            stopped = gates.guest("gates-stop", gates.key, timeout=60)
            if stopped.get("confirmed") is not True:
                raise GateError("fixture cleanup unconfirmed")
        except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
            cleanup_error = f"{type(error).__name__}: {error}"
        gates.save("steps.json", gates.log)
    for name in GATES:
        if name not in gates.recorded:
            record(name, False, f"not reached: {setup_error or cleanup_error}"[:900])
    if cleanup_error:
        raise RuntimeError(f"desktop gate fixtures not retired: {cleanup_error}")
    return gates.shell_restarts
