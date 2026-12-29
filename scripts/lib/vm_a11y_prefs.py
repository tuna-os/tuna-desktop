"""GNOME's accessibility preferences on stock GNOME 51 and Tuna Desktop, one
sequence of real QMP input on both (P-A11Y-05, #351).

Both native reference legs on main run `collect_reference` after the keyboard
input aids and keep a11y-prefs/member.json with its PNG frames:

- menu: with every menu feature off, always-show-universal-access-status shows
  and hides the top bar's accessibility indicator live. A click opens its
  menu, whose rows are kept in order with their checked states.
- focus: Ctrl+Alt+Tab to the top bar, then Tab, with
  keyboard-focus-visible-timeout at 2 and at 0. Which control has AT-SPI focus,
  and which show the focus fill at onset and after at least 6 s.
- motion: Super opens and closes the overview with animations on, with
  reduced-motion at its default and at `reduce`. Whether rapid framebuffer
  grabs caught a frame between the two settled states, and whether the shell
  itself reports animations on (Introspect's AnimationsEnabled).

`compare` (ci.yml's native-reference-context) then says whether the two are
equal, apart from three explained deviations (docs/accessibility-shell.md):
Tuna Desktop's Read Aloud and Color Filter rows, GNOME's St panel ignoring the focus timeout
that Tuna's GTK panel applies, and GNOME's overview ignoring the reduced-motion
that Tuna's applies. Motion is INCONCLUSIVE, never a match, when a capture was
too slow to show the default animation or to rule one out, or when GNOME
inhibited its animations, as it does without hardware rendering (main.js
_shouldEnableAnimations).

Controls are found by role and position, as the two shells may name them
differently. The names seen, and all timings, are recorded under `measured`
and not compared. A member that could not observe a step is incomplete.
"""
import argparse
import collections
import json
import os
import secrets
import struct
import sys
import time
import zlib

import vm_input_aids
from vm_desktop_gates import (FOCUS_ONSET_SECONDS, HEIGHT, WIDTH, Gates, contains, fill_shows, focus_level,
                              unlit)

KIND = "a11y-prefs-member"
NAME = "a11y-prefs"
# Every preference the sequence touches, at what it starts from: all menu
# features off, motion at GNOME's defaults.
BASELINE = {
    "always-show-universal-access-status": "false",
    "high-contrast": "false", "screen-magnifier-enabled": "false", "text-scaling-factor": "1.0",
    "screen-reader-enabled": "false", "screen-keyboard-enabled": "false", "visual-bell": "false",
    "stickykeys-enable": "false", "slowkeys-enable": "false", "bouncekeys-enable": "false",
    "mousekeys-enable": "false", "color-filter": "false", "read-aloud": "false",
    "enable-animations": "true", "reduced-motion": "no-preference", "keyboard-focus-visible-timeout": "-1",
}
TIMEOUTS = ("2", "0")
CHORDS = {"top_bar": ("ctrl", "alt", "tab"), "tab": ("tab",)}
MOTIONS = {"default": "no-preference", "reduce": "reduce"}
DIRECTIONS = ("open", "close")
STEPS = (*(("menu", step) for step in ("appears", "rows", "goes")),
         *(("focus", f"{timeout} {step} {what}") for timeout in TIMEOUTS for step in CHORDS
           for what in ("focused", "onset", "later")),
         *(("motion", f"{motion} {what}") for motion in MOTIONS for what in ("animations", *DIRECTIONS)))
BUTTON_ROLES = {"menu", "button", "push button", "toggle button"}
ROW_ROLES = {"check menu item", "menu item", "check box", "switch", "button", "push button", "toggle button"}
SEARCH_ROLES = {"entry", "search box"}
BAR_HEIGHT = 64  # neither top bar is taller; also left out of motion
PARKED = (1200, 780)  # a hovered top bar button has the focus fill
LATER_SECONDS = 6.2
WATCH_SECONDS, MAX_FRAMES = 1.2, 60
# GNOME 51's overview animates for 250 ms (overview.js ANIMATION_TIME). A
# change seen whole within this time leaves no room for that.
RESOLVED_SECONDS = 0.15
GRID = 8
NOISE, MOVED = 0.002, 0.05  # share of the sampled bytes: a blinking caret; the overview
# Two-process Wayland surface commit skew (compositor snaps 0<->1 while
# tuna-shell-gtk commits/unmaps search + dash within RESOLVED_SECONDS):
# at most 6% of the sampled screen and 15% of the transition's pixel diff
# remains to settle against `end`.
SURFACE_SYNC_MAX, SURFACE_SYNC_SHARE = 0.06, 0.15
FEATURE_ROWS = 10
# Tuna Desktop's own rows, and the index of GNOME's row each comes before.
EXTENSIONS = ((4, ["Read Aloud", False]), (FEATURE_ROWS, ["Color Filter", False]))
MENU_EXPLAINED = "Tuna Desktop's menu has two more feature rows, Read Aloud and Color Filter, documented extensions"
FOCUS_EXPLAINED = ("GNOME's St panel ignores keyboard-focus-visible-timeout and keeps the focused control lit; "
                   "Tuna Desktop's GTK panel clears it")
MOTION_EXPLAINED = "GNOME's overview ignores reduced-motion and still animates; Tuna Desktop's snaps"
MOTION_INHIBITED = ("GNOME Shell reports its animations off with enable-animations on, as it does without "
                    "hardware rendering, so its motion was not measured")
ERRORS = (*vm_input_aids.ERRORS, LookupError, AttributeError)


class PrefsError(RuntimeError):
    pass


# ---- observations -------------------------------------------------------------

def bar_nodes(nodes):
    """The nodes of the window that holds the top bar: Tuna Desktop's own, or
    GNOME Shell's single stage."""
    own = [node for node in nodes if node.get("toplevel") == "Top Bar"]
    return own or nodes


def bar_controls(nodes):
    """The top bar's buttons from left to right, while no menu is open. Nodes
    nested in one place (GTK's button and its toggle) are one control."""
    found = []
    for node in bar_nodes(nodes):
        x, y, w, h = node["extents"]
        if node["role"] not in BUTTON_ROLES or not (8 <= w < WIDTH // 2 and 8 <= h and 0 <= x and 0 <= y
                                                    and y + h <= BAR_HEIGHT):
            continue
        same = next((c for c in found if contains(c["rect"], node["extents"])
                     or contains(node["extents"], c["rect"])), None)
        if same is None:
            same = {"rect": node["extents"], "names": [], "roles": [], "focused": False}
            found.append(same)
        elif contains(same["rect"], node["extents"]):
            same["rect"] = node["extents"]
        if node["name"] and node["name"] not in same["names"]:
            same["names"].append(node["name"])
        same["roles"].append(node["role"])
        same["focused"] |= node["focused"]
    found.sort(key=lambda control: control["rect"][0])
    for index, control in enumerate(found):
        x, _, w, _ = control["rect"]
        control["place"] = ("start" if index == 0 and x < WIDTH // 4 else
                            "centre" if x <= WIDTH // 2 < x + w else
                            "end" if index == len(found) - 1 and x + w > WIDTH * 3 // 4 else f"other {index}")
    return found


def kind(control):
    return tuple(control["names"]), tuple(control["roles"])


def menu_rows(nodes, closed):
    """The rows `nodes` show and `closed`, the tree before the menu opened,
    does not: [name, checked] in order, and their roles. A row's name may only
    be on the label in it."""
    def key(node):
        return node["role"], node["name"], tuple(node["extents"])
    nodes, known = bar_nodes(nodes), collections.Counter(map(key, bar_nodes(closed)))
    rows, roles, index = [], [], 0
    while index < len(nodes):
        node = nodes[index]
        index += 1
        if known[key(node)]:
            known[key(node)] -= 1
            continue
        if node["role"] not in ROW_ROLES:
            continue
        parts = [node]
        while index < len(nodes) and nodes[index]["depth"] > node["depth"]:
            parts.append(nodes[index])
            index += 1
        rows.append([next((part["name"] for part in parts if part["name"]), ""),
                     any(part["checked"] for part in parts)])
        roles.append(node["role"])
    return rows, roles


def overview_open(nodes):
    """Whether the overview's search field shows. Tuna Desktop's is an entry.
    GNOME 51's is an unnamed text node in a panel (st-entry.c;
    tests/a11y/gnome51/overview.json); a label, such as the clock's, holds a
    text node too, so the parent tells them apart."""
    above = []  # (depth, role) of the nodes that hold the current one
    for node in nodes:
        while above and above[-1][0] >= node["depth"]:
            above.pop()
        if node["role"] in SEARCH_ROLES or node["role"] == "text" and above and above[-1][1] == "panel":
            return True
        above.append((node["depth"], node["role"]))
    return False


def sampled(image):
    """Every eighth pixel below the top bar, whose clock may change."""
    width, height, pixels = image
    if (width, height) != (WIDTH, HEIGHT):
        raise PrefsError(f"the framebuffer is {(width, height)}, not {(WIDTH, HEIGHT)}")
    rows = (pixels[y * width * 3:(y + 1) * width * 3] for y in range(BAR_HEIGHT, height, GRID))
    return b"".join(row[channel::GRID * 3] for row in rows for channel in range(3))


def changed(left, right):
    """The share of the samples that differ by more than 24."""
    if left == right:
        return 0.0
    return sum(abs(a - b) > 24 for a, b in zip(left, right, strict=True)) / len(left)


def is_surface_sync(frames, between, shown, start, end, settled, span):
    """Whether `between` captures only the brief two-process Wayland surface
    commit skew after the compositor already snapped to `end` (search/dash
    mapping or unmapping), rather than a multi-frame overview animation,
    slow fade, or flicker."""
    if not between or span is None or span > RESOLVED_SECONDS:
        return False
    if any(shown[index] != "start" for index in range(between[0])):
        return False
    if any(shown[index] != "between" for index in range(between[0], settled)):
        return False
    total = changed(start, end)
    if total < MOVED:
        return False
    limit = min(SURFACE_SYNC_MAX, total * SURFACE_SYNC_SHARE)
    minimum_moved = total * (1.0 - SURFACE_SYNC_SHARE)
    return all(
        changed(frames[index][2], end) <= limit and changed(frames[index][2], start) >= minimum_moved
        for index in between
    )


def motion_result(frames, start, end, released):
    """One transition's grabs, (begin, finish, samples) each, against the
    settled screens around it: "intermediate", "none", or "unresolved" when
    the captures were too slow to rule an animation out. A grab shows the
    screen at some moment between its begin and finish, and nothing moves
    before Super is `released`.

    A brief sub-RESOLVED_SECONDS skew where the compositor has already snapped
    to `end` and only the separate GTK shell's search/dash layer surfaces are
    still committing/unmapping is classified as "none" rather than an
    overview animation."""
    shown = ["end" if changed(samples, end) <= NOISE else "start" if changed(samples, start) <= NOISE else "between"
             for _, _, samples in frames]
    settled = len(shown)
    while settled and shown[settled - 1] == "end":
        settled -= 1
    between = [index for index in range(settled) if shown[index] == "between"]
    waiting = [index for index in range(settled) if shown[index] == "start"]
    span = None
    if settled < len(shown):
        since = frames[waiting[-1]][0] if waiting else released
        span = round(frames[settled][1] - since, 3)
    surface_sync = is_surface_sync(frames, between, shown, start, end, settled, span)
    if between and not surface_sync:
        result, intermediate = "intermediate", between[0]
    else:
        result, intermediate = ("none" if span is not None and span <= RESOLVED_SECONDS else "unresolved"), None
    return result, intermediate, {
        "frames": len(frames), "change_seconds": span,
        "longest_capture_seconds": round(max(finish - begin for begin, finish, _ in frames), 3),
        "surface_sync_only": surface_sync,
        "between": [{"from": round(frames[index][0] - released, 3), "to": round(frames[index][1] - released, 3),
                     "changed_from_start": round(changed(frames[index][2], start), 4),
                     "changed_from_end": round(changed(frames[index][2], end), 4)} for index in between]}


def write_png(path, image):
    width, height, pixels = image

    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))
    rows = b"".join(b"\0" + pixels[y * width * 3:(y + 1) * width * 3] for y in range(height))
    with open(path, "wb") as stream:
        stream.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(rows, 1)) + chunk(b"IEND", b""))


# ---- one member ---------------------------------------------------------------

class Sequence:
    def __init__(self, qmp, agent, out, read_ppm):
        # V-A11Y-FOCUS' own pointer, framebuffer and guest transport.
        self.gates = Gates(qmp, agent, out, None, read_ppm, name=NAME)
        self.qmp, self.original, self.menu_open, self.super_held = qmp, None, False, False
        self.client = None  # the nonce of an open client window
        self.observed, self.measured, self.errors = {}, {}, {}

    def nodes(self):
        return self.gates.guest("prefs-tree", timeout=45)["nodes"]

    def bar(self):
        return bar_controls(self.nodes())

    def set(self, name, value):
        got = self.gates.guest("prefs-settings", "set", name, value)[name]
        if got != value:
            raise PrefsError(f"{name} is {got} after setting it to {value}")

    def wait(self, read, predicate, timeout=10):
        """The first value that satisfies `predicate`, or None."""
        deadline = time.monotonic() + timeout
        while True:
            value = read()
            if predicate(value):
                return value
            if time.monotonic() >= deadline:
                return None
            time.sleep(0.3)

    def png(self, label):
        self.qmp.frame(os.path.join(self.gates.evidence, f"{label}.png"))

    # ---- the accessibility menu ---------------------------------------------
    def menu(self, seen):
        measured = self.measured["menu"] = {}
        closed = self.nodes()
        before = bar_controls(closed)
        measured["bar"] = before
        usual = collections.Counter(map(kind, before))

        def added(controls):
            return collections.Counter(map(kind, controls)) - usual
        self.set("always-show-universal-access-status", "true")
        shown = self.wait(self.bar, lambda controls: sum(added(controls).values()) == 1)
        seen["appears"] = shown is not None
        if shown is None:
            raise PrefsError("always-show-universal-access-status added no single control to the top bar")
        new = [control for control in shown if kind(control) in added(shown)]
        rects = [control["rect"] for control in before]
        indicator = next((control for control in new if control["rect"] not in rects), new[0])
        measured["indicator"] = indicator
        closed = self.nodes()

        x, y, w, h = indicator["rect"]
        self.menu_open = True  # even a failed click may have opened it
        self.qmp.click(x + w // 2, y + h // 2)
        rows = None
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            time.sleep(0.5)
            last, (rows, roles) = rows, menu_rows(self.nodes(), closed)
            if rows and rows == last:
                break
        else:
            raise PrefsError(f"a click on the indicator opened no settled menu: {rows}")
        seen["rows"], measured["row_roles"] = rows, roles
        self.png("menu")
        self.close_menu()

        self.set("always-show-universal-access-status", "false")
        seen["goes"] = self.wait(self.bar, lambda controls: not added(controls)) is not None
        if not seen["goes"]:
            raise PrefsError("the accessibility indicator stayed with always-show off")

    def close_menu(self):
        if not self.menu_open:
            return
        self.qmp.keys("esc")

        def rows_gone(nodes):
            return not any(node["role"] in ("check menu item", "check box") for node in bar_nodes(nodes))
        if self.wait(self.nodes, rows_gone) is None:
            raise PrefsError("Escape left the accessibility menu open")
        self.menu_open = False
        self.gates.move(*PARKED)

    # ---- focus in the top bar -------------------------------------------------
    def focus(self, seen):
        measured = self.measured["focus"] = {}
        self.gates.move(*PARKED)
        time.sleep(1)  # the hover fill fades
        controls = self.bar()
        rects = {control["place"]: control["rect"] for control in controls}
        measured["bar"] = controls
        if not {"start", "centre"} <= set(rects):
            raise PrefsError(f"the top bar has no control at its start and centre: {rects}")
        reference = self.gates.frame("focus-reference")

        def levels():
            image = self.gates.grab("focus-sample")
            return {place: focus_level(reference, image, rect) for place, rect in rects.items()}
        for timeout in TIMEOUTS:
            self.set("keyboard-focus-visible-timeout", timeout)
            time.sleep(1.5)
            now = levels()
            if not all(map(unlit, now.values())):
                raise PrefsError(f"the top bar is lit before Ctrl+Alt+Tab: {now}")
            seen[timeout], measured[timeout] = {}, {}
            for step, chord in CHORDS.items():
                seen[timeout][step], measured[timeout][step] = self.focus_step(
                    chord, levels, f"focus-{timeout}-{step}")
            left_by = self.leave_bar()
            measured.setdefault("left_by", []).append(left_by)

    def focus_step(self, chord, levels, label):
        def lit(sample):
            """The places whose fill shows; None while one is in between."""
            if not all(fill_shows(level) or unlit(level) for level in sample.values()):
                return None
            return sorted(place for place, level in sample.items() if fill_shows(level))
        before = lit(levels())
        pressed = time.monotonic()
        self.qmp.keys(*chord)
        last, onset, sample = None, None, None
        while time.monotonic() - pressed <= FOCUS_ONSET_SECONDS:
            # The fill may still move from the last control: take two equal,
            # changed samples.
            sample = levels()
            now = lit(sample)
            if now and now != before and now == last:
                onset = now
                break
            last = now
            time.sleep(0.03)
        onset_at = time.monotonic() - pressed
        if onset is None:
            onset = lit(sample)
        self.png(f"{label}-onset")
        time.sleep(max(0, pressed + LATER_SECONDS - time.monotonic()))
        self.png(f"{label}-later")
        later_at = time.monotonic() - pressed
        final = levels()
        later = lit(final)
        if onset is None or later is None:
            raise PrefsError(f"{label}: a fill is neither on nor off: {sample}, later {final}")
        focused = [control for control in self.bar() if control["focused"]]
        return ({"focused": [control["place"] for control in focused], "onset": onset, "later": later},
                {"names": [control["names"] for control in focused], "onset_seconds": round(onset_at, 3),
                 "later_seconds": round(later_at, 3), "onset_levels": sample, "later_levels": final})

    def leave_bar(self):
        """Give the keyboard back from the top bar. On an emptied desktop
        GNOME's Escape leaves its key focus there (panel.js only focuses the
        default window), and closing the overview restores it (main.js
        popModal). A window taking focus drops it (mutter meta_window_focus),
        so open the input aids' real client and close it again."""
        def free(controls):
            return not any(control["focused"] for control in controls)
        if free(self.bar()):
            return None
        self.qmp.keys("esc")
        if self.wait(self.bar, free, 4) is not None:
            return "escape"
        self.client = secrets.token_hex(16)  # even a failed start may have opened it
        try:
            self.gates.guest("aids-start", self.client, timeout=45)
        finally:
            self.close_client()
        # The fullscreen client hid the bar: it must be back, and unfocused.
        if self.wait(self.bar, lambda controls: controls and free(controls), 4) is None:
            raise PrefsError("the top bar kept the keyboard after a client window took it")
        return "client window"

    def close_client(self):
        if self.client is None:
            return
        self.gates.guest("aids-stop", self.client)
        self.client = None

    # ---- motion -----------------------------------------------------------------
    def tap_super(self):
        """Super, returning at its release: the overview starts there."""
        self.super_held = True  # a failed press may still have been delivered
        self.super_key(True)
        time.sleep(0.08)
        self.release_super()

    def super_key(self, down):
        self.qmp.cmd("input-send-event", events=[
            {"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": "meta_l"}}}])

    def release_super(self):
        if self.super_held:
            self.super_key(False)
            self.super_held = False

    def settled(self):
        """The screen's samples once two grabs half a second apart agree."""
        last, deadline = None, time.monotonic() + 10
        while time.monotonic() < deadline:
            now = sampled(self.gates.grab("motion-sample"))
            if last is not None and changed(last, now) <= NOISE:
                return now
            last = now
            time.sleep(0.5)
        raise PrefsError("the screen did not settle within 10 s")

    def transition(self, direction, label=None):
        start, images, frames = self.settled(), [], []
        begin = time.monotonic() + 0.08  # no later than the release
        self.tap_super()
        while time.monotonic() - begin < WATCH_SECONDS and len(images) < MAX_FRAMES:
            taken = time.monotonic()
            images.append(self.gates.grab("motion-sample"))
            frames.append((taken, time.monotonic()))
        end = self.settled()
        if changed(start, end) < MOVED or overview_open(self.nodes()) is not (direction == "open"):
            raise PrefsError(f"Super did not {direction} the overview")
        if label is None:
            return None, None
        result, between, measured = motion_result(
            [(*times, sampled(image)) for times, image in zip(frames, images, strict=True)],
            start, end, begin)
        self.png(f"{label}-settled")
        if between is not None:
            write_png(os.path.join(self.gates.evidence, f"{label}-intermediate.png"), images[between])
        return result, measured

    def motion(self, seen):
        measured = self.measured["motion"] = {}
        self.gates.move(*PARKED)
        for direction in DIRECTIONS:  # icons the first opening loads are not motion
            self.transition(direction)
        for name, value in MOTIONS.items():
            self.set("reduced-motion", value)
            time.sleep(1.5)
            # What the shell makes of enable-animations: GNOME inhibits its
            # animations under software rendering.
            seen[name] = {"animations": self.gates.guest("prefs-animations")["enabled"]}
            measured[name] = {}
            for direction in DIRECTIONS:
                seen[name][direction], measured[name][direction] = self.transition(
                    direction, f"motion-{name}-{direction}")

    # ---- the whole run ----------------------------------------------------------
    def collect(self):
        """Every part on its own: one that stops leaves the next a desktop with
        no menu, overview or top bar focus."""
        self.original = self.gates.guest("prefs-settings", "get")
        if set(self.original) != set(BASELINE):
            raise PrefsError(f"the probe reads other preferences: {sorted(self.original)}")
        for name, value in BASELINE.items():
            self.set(name, value)
        self.gates.move(*PARKED)
        time.sleep(1.5)
        self.leave()
        for part in ("menu", "focus", "motion"):
            seen = self.observed[part] = {}
            try:
                getattr(self, part)(seen)
            except ERRORS as error:
                self.errors[part] = f"{type(error).__name__}: {error}"
            finally:
                try:
                    self.leave()
                except ERRORS as error:
                    self.errors.setdefault(part, f"{type(error).__name__}: {error}")

    def leave(self):
        if self.super_held:
            self.release_super()
            time.sleep(1)  # that release may open or close the overview
        self.close_client()  # one a failed stop left open hides the top bar
        self.close_menu()
        if overview_open(self.nodes()):
            self.qmp.keys("esc")
            if self.wait(self.nodes, lambda nodes: not overview_open(nodes)) is None:
                raise PrefsError("Escape left the overview open")
        self.leave_bar()

    def restore(self):
        """The user's own settings on a plain desktop; raises when unconfirmed."""
        errors = []
        original = self.original or {}
        for step in (self.leave, *(lambda n=name, v=value: self.set(n, v) for name, value in original.items())):
            try:
                step()
            except ERRORS as error:
                errors.append(f"{type(error).__name__}: {error}")
        try:
            now = self.gates.guest("prefs-settings", "get") if original else {}
            left = {name: now.get(name) for name in original if now.get(name) != original[name]}
            if left:
                errors.append(f"not the original values: {left}")
        except ERRORS as error:
            errors.append(f"{type(error).__name__}: {error}")
        if errors:
            raise PrefsError("not restored: " + "; ".join(errors))


def collect_reference(qmp, agent, out, *, read_ppm, profile, provenance):
    """Record one member. It judges nothing and never raises for what it saw:
    `compare` reports an incomplete member, so the other references sharing
    this boot keep their own verdicts."""
    sequence, errors = Sequence(qmp, agent, out, read_ppm), []
    for step in (sequence.collect, sequence.restore):
        try:
            step()
        except ERRORS as error:
            errors.append(f"{type(error).__name__}: {error}")
    errors += [f"{part}: {error}" for part, error in sequence.errors.items()]
    value = {"schema": 1, "kind": KIND, "profile": profile, "provenance": dict(provenance),
             "complete": not errors, "error": "; ".join(errors) or None, "conditions": BASELINE,
             "original_settings": sequence.original, "observed": sequence.observed, "measured": sequence.measured}
    vm_input_aids.save(os.path.join(out, NAME), "member.json", value)
    return value


# ---- the comparison -------------------------------------------------------------

def flat(member):
    """{(part, step): what was seen} for every step; a missing one raises."""
    found = {}
    for part, step in STEPS:
        value = member["observed"][part]
        for name in step.split():
            value = value[name]
        found[part, step] = value
    return found


def misbehaved(profile, seen):
    """The controls that did not behave. Two sessions that both ignored a
    setting, or whose menu or focus never showed, would agree too."""
    problems = [f"menu {step} is {seen['menu', step]}" for step in ("appears", "goes")
                if seen["menu", step] is not True]
    rows = seen["menu", "rows"]
    if not isinstance(rows, list) or len(rows) < FEATURE_ROWS or any(checked is not False for _, checked in rows):
        problems.append(f"menu rows are not {FEATURE_ROWS} or more, all unchecked: {rows}")
    for timeout in TIMEOUTS:
        for step in CHORDS:
            focused, onset, later = (seen["focus", f"{timeout} {step} {what}"]
                                     for what in ("focused", "onset", "later"))
            if len(focused) != 1 or onset != focused:
                problems.append(f"focus {timeout} {step}: AT-SPI focus on {focused} but {onset} lit at onset")
            # Tuna Desktop's documented behaviour, whatever GNOME's proves to be.
            if profile == "tuna" and later != ([] if timeout == "2" else focused):
                problems.append(f"focus {timeout} {step} later: {later} lit")
    # GNOME's animations may be inhibited (`inhibited`); Tuna Desktop's may not, as
    # the fixture forces them on (Containerfile.reference).
    if profile == "tuna":
        problems += [f"motion {motion} animations is {seen['motion', f'{motion} animations']}"
                     for motion in MOTIONS if seen["motion", f"{motion} animations"] is not True]
    for motion, wrong in (("default", "none"), *([("reduce", "intermediate")] if profile == "tuna" else [])):
        if profile == "gnome" and motion in inhibited(seen):
            continue
        problems += [f"motion {motion} {direction} is {wrong}" for direction in DIRECTIONS
                     if seen["motion", f"{motion} {direction}"] == wrong]
    return problems


def inhibited(gnome):
    """The motion settings under which GNOME ran no animations, though the
    sequence had turned enable-animations on: a limit of the session, not
    GNOME's answer to reduced-motion."""
    return [motion for motion in MOTIONS if gnome["motion", f"{motion} animations"] is False]


def unresolved(seen, skipped=()):
    return [f"motion {step}" for part, step in STEPS
            if part == "motion" and step.split()[0] not in skipped and seen[part, step] == "unresolved"]


def explanations(gnome, tuna):
    """The accepted differences: {(part, step): note}, only as documented."""
    found = {}
    rows = gnome["menu", "rows"]
    expected = list(rows)
    for index, row in reversed(EXTENSIONS):
        expected.insert(index, row)
    if len(rows) >= FEATURE_ROWS and tuna["menu", "rows"] == expected:
        found["menu", "rows"] = MENU_EXPLAINED

    def later(seen, timeout, lit):
        return all(seen["focus", f"{timeout} {step} later"]
                   == (seen["focus", f"{timeout} {step} focused"] if lit else []) for step in CHORDS)
    if later(gnome, "2", True) and later(gnome, "0", True) and later(tuna, "2", False) and later(tuna, "0", True):
        found.update({("focus", f"2 {step} later"): FOCUS_EXPLAINED for step in CHORDS})

    def reduced(seen, result):
        return all(seen["motion", f"reduce {direction}"] in (result, "unresolved") for direction in DIRECTIONS)
    if reduced(gnome, "intermediate") and reduced(tuna, "none"):
        found.update({("motion", f"reduce {direction}"): MOTION_EXPLAINED for direction in DIRECTIONS})
    return found


def compare(gnome_path, tuna_path, out):
    result = {"schema": 1, "kind": "a11y-prefs-pair", "verdict": "FAIL", "match": False, "explained": [],
              "differences": [], "inconclusive": None, "error": None}
    try:
        members = dict(zip(("gnome", "tuna"), vm_input_aids.load_pair(gnome_path, tuna_path, KIND), strict=True))
        result.update(provenance=members["gnome"]["provenance"],
                      observed={name: member["observed"] for name, member in members.items()},
                      measured={name: member["measured"] for name, member in members.items()})
        gnome, tuna = (flat(member) for member in members.values())
        off, reasons = inhibited(gnome), []
        if off:
            reasons.append(f"{MOTION_INHIBITED}: {', '.join(off)}")
        open_steps = [*(f"GNOME {step}" for step in unresolved(gnome, off)),
                      *(f"Tuna {step}" for step in unresolved(tuna))]
        if open_steps:
            reasons.append("captures too slow to tell motion: " + ", ".join(open_steps))
        result["inconclusive"] = "; ".join(reasons) or None
        notes = explanations(gnome, tuna)
        for part, step in STEPS:
            left, right = gnome[part, step], tuna[part, step]
            if left == right or "unresolved" in (left, right) or part == "motion" and step.split()[0] in off:
                continue
            if (part, step) in notes:
                if notes[part, step] not in result["explained"]:
                    result["explained"].append(notes[part, step])
            else:
                result["differences"].append({"part": part, "step": step, "gnome": left, "tuna": right})
        problems = [f"{name}: {problem}" for name, profile, seen in (("GNOME", "gnome", gnome), ("Tuna", "tuna", tuna))
                    for problem in misbehaved(profile, seen)]
        if problems:
            raise PrefsError("a control did not behave: " + "; ".join(problems))
        if not result["differences"]:
            result["verdict"] = "INCONCLUSIVE" if result["inconclusive"] else "PASS"
        result["match"] = result["verdict"] == "PASS"
    except ERRORS as error:
        result["error"] = f"{type(error).__name__}: {error}"
    vm_input_aids.save(out, "a11y-prefs-pair.json", result)
    return result


def annotation(result, report_only):
    """The verdict and each difference as one GitHub annotation."""
    explained = f" (explained: {'; '.join(result['explained'])})" if result["explained"] else ""
    parts = [result["verdict"] + explained,
             *(f"{row['part']} {row['step']}: GNOME {json.dumps(row['gnome'])}, Tuna {json.dumps(row['tuna'])}"
               for row in result["differences"]),
             *(text for text in (result["inconclusive"], result["error"]) if text)]
    level = "notice" if result["match"] else "warning" if report_only else "error"
    return vm_input_aids.annotate(level, "P-A11Y-05 accessibility preferences pair", parts)


def main(argv=None):
    parser = argparse.ArgumentParser(description="Compare the paired members' accessibility preferences.")
    paired = parser.add_subparsers(dest="operation", required=True).add_parser("compare")
    for name in ("--gnome", "--tuna", "--out"):
        paired.add_argument(name, required=True)
    paired.add_argument("--report-only", action="store_true",
                        help="exit 0 whatever the verdict, which is in the output and a11y-prefs-pair.json")
    args = parser.parse_args(argv)
    result = compare(args.gnome, args.tuna, args.out)
    print(json.dumps({key: result[key] for key in ("verdict", "explained", "differences", "inconclusive", "error")},
                     sort_keys=True))
    if os.environ.get("GITHUB_ACTIONS") == "true":
        print(annotation(result, args.report_only), flush=True)
    return 0 if result["match"] or args.report_only else 1


if __name__ == "__main__":
    sys.exit(main())
