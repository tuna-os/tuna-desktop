"""Pure checks of scripts/tuna-drm-dual, the two-output drm-smoke leg.

Each check takes what the leg reads (the kernel's KMS readback from
drm_kms_readback.py, the compositor's TUNA_COMPOSITOR_STATE document,
a GTK client's reports, a saved monitors.xml, a saved screenshot's
pixels) and returns a list of
problems; an empty list passes. They hold no I/O so
scripts/tests/test_drm_dual.py runs them on recorded and on old-behaviour
inputs without a kernel.
"""
import math
import xml.etree.ElementTree as ET

from drm_hw_cursor import cursor_plane_lines

# wp_fractional_scale_v1 sends the preferred scale in 120ths.
FRACTIONAL_DENOMINATOR = 120
# tuna_shell_control::SCREENSHOT_NAMESPACE, the screenshot UI's layers.
SCREENSHOT_NAMESPACE = "tuna-screenshot-ui"
PIE_NAMESPACE = "tuna-pointer-a11y"
APP_GRID_NAMESPACE = "tuna-shell-appgrid"
# The marker client's colour (magenta, which the desktop never shows) and
# how much of a capture it must cover: at least MARKER_MIN_SHARE of the
# output showing it, at most MARKER_MAX_SHARE of one that does not.
MARKER_RGB = (255, 0, 255)
MARKER_MIN_SHARE = 0.05
MARKER_MAX_SHARE = 0.005
# How much of its own bounding box the marker fills (its corners may round).
MARKER_MIN_FILL = 0.95


def configfs_script(path, pipes, cursor_planes=False):
    """sh lines creating a vkms configfs device at `path` with `pipes`
    plane/CRTC/encoder/connector pipes, every connector connected, each
    encoder bound to its own CRTC (Linux 6.19+ vkms configfs layout). A
    pipe has a primary plane only, unless `cursor_planes`."""
    lines = [f"C={path}", 'mkdir "$C"']
    for i in range(pipes):
        lines += [
            f'mkdir "$C/planes/plane{i}" "$C/crtcs/crtc{i}" "$C/encoders/encoder{i}" "$C/connectors/connector{i}"',
            f'echo 1 > "$C/planes/plane{i}/type"',
            f'ln -s "$C/crtcs/crtc{i}" "$C/planes/plane{i}/possible_crtcs"',
            f'ln -s "$C/crtcs/crtc{i}" "$C/encoders/encoder{i}/possible_crtcs"',
            f'ln -s "$C/encoders/encoder{i}" "$C/connectors/connector{i}/possible_encoders"',
            f'echo 1 > "$C/connectors/connector{i}/status"',
        ]
        if cursor_planes:
            lines += cursor_plane_lines(i)
    lines.append('echo 1 > "$C/enabled"')
    return "\n".join(lines)


def configfs_teardown(path):
    return "\n".join([
        f"C={path}",
        'echo 0 > "$C/enabled" || true',
        'rm -f "$C"/planes/*/possible_crtcs/* "$C"/encoders/*/possible_crtcs/* "$C"/connectors/*/possible_encoders/*',
        'rmdir "$C"/planes/* "$C"/crtcs/* "$C"/encoders/* "$C"/connectors/* "$C"',
    ])


def apply_config(logical):
    """ApplyMonitorsConfig's logical monitors (`a(iiduba(ssa{sv}))`) from
    [(x, y, scale, primary, [(connector, mode_id), ...])], transform 0."""
    return [(x, y, float(scale), 0, bool(primary), [(name, mode, {}) for name, mode in monitors])
            for x, y, scale, primary, monitors in logical]


def current_modes(state_reply):
    """{connector: (mode_id, width, height, supported_scales)} for the
    current mode of each monitor in a GetCurrentState reply."""
    _serial, monitors, _logical, _props = state_reply
    out = {}
    for spec, modes, _ in monitors:
        current = [m for m in modes if m[6].get("is-current")]
        if len(current) == 1:
            mode = current[0]
            out[spec[0]] = (mode[0], mode[1], mode[2], list(mode[5]))
    return out


def fractional_scale(width, height, supported):
    """The supported scale nearest GNOME's 125 percent that is fractional
    (not an integer) and gives an integral logical size, or None."""
    candidates = [s for s in supported
                  if 1 < s < 2 and abs(s - round(s)) > 1e-6
                  and abs(width / s - round(width / s)) < 1e-3
                  and abs(height / s - round(height / s)) < 1e-3]
    return min(candidates, key=lambda s: abs(s - 1.25)) if candidates else None


def mixed_scale_mode(modes):
    """The smallest progressive mode of a GetCurrentState mode list
    (`a(siiddada{sv})`) that supports both scale 2 and a fractional scale:
    (mode_id, width, height, refresh, fractional), or None. Mutter only
    offers a scale whose logical size is at least 800x480 in area."""
    usable = []
    for mode_id, width, height, refresh, _preferred, supported, props in modes:
        if props.get("is-interlaced") or not any(abs(s - 2.0) < 1e-6 for s in supported):
            continue
        frac = fractional_scale(width, height, supported)
        if frac is not None:
            usable.append((width * height, (mode_id, width, height, refresh, frac)))
    return min(usable)[1] if usable else None


def wire_scale(scale):
    """The scale a client receives over wp_fractional_scale_v1."""
    return round(scale * FRACTIONAL_DENOMINATOR) / FRACTIONAL_DENOMINATOR


def by_connector(readback):
    return {row["connector"]: row for row in readback}


def lit(row):
    """Scanning out: connected, on an enabled, active CRTC with a framebuffer."""
    return bool(row and row["connection"] == "connected" and row["crtc"] is not None
                and row["enabled"] and row["active"] and row["fb"])


def check_extended(readback, modes):
    """Every connector in `modes` ({name: "WxH"}) lit on its own CRTC in
    that mode."""
    rows = by_connector(readback)
    problems = []
    for name, mode in modes.items():
        row = rows.get(name)
        if not lit(row):
            problems.append(f"{name} is not lit in the kernel: {row}")
        elif row["mode"] != mode:
            problems.append(f"{name} runs {row['mode']} in the kernel, not {mode}")
    crtcs = [rows[n]["crtc"] for n in modes if lit(rows.get(n))]
    if len(set(crtcs)) != len(crtcs):
        problems.append(f"connectors share a CRTC: {crtcs}")
    return problems


def check_mirrored(readback, leader, clone):
    """Mutter's mirror: both connectors lit on their own CRTCs in one mode
    and refresh (meta_monitor_config_manager mirrored logical monitor)."""
    rows = by_connector(readback)
    a, b = rows.get(leader), rows.get(clone)
    problems = []
    for name, row in ((leader, a), (clone, b)):
        if not lit(row):
            problems.append(f"{name} is not lit in the kernel: {row}")
    if not problems:
        if a["crtc"] == b["crtc"]:
            problems.append(f"{leader} and {clone} share CRTC {a['crtc']}")
        if (a["mode"], a["refresh"]) != (b["mode"], b["refresh"]):
            problems.append(f"mirrored modes differ: {leader} {a['mode']}@{a['refresh']}, "
                            f"{clone} {b['mode']}@{b['refresh']}")
    return problems


def check_disabled(readback, off, on):
    """`off` still connected but on no enabled CRTC; every `on` lit."""
    rows = by_connector(readback)
    problems = []
    row = rows.get(off)
    if not row or row["connection"] != "connected":
        problems.append(f"{off} is not a connected connector: {row}")
    elif row["crtc"] is not None and (row["enabled"] or row["active"]):
        problems.append(f"{off} still drives CRTC {row['crtc']} in the kernel: {row}")
    for name in on:
        if not lit(rows.get(name)):
            problems.append(f"{name} is not lit in the kernel: {rows.get(name)}")
    return problems


def outputs(state):
    return {o["name"]: o for o in state.get("outputs", [])}


def check_outputs(state, expected):
    """wl_outputs are exactly `expected` ({name: [x, y, w, h]})."""
    have = {name: o["rect"] for name, o in outputs(state).items()}
    if have != expected:
        return [f"wl_outputs are {have}, not {expected}"]
    return []


def display_monitor(state, connector):
    return next((m for m in state.get("display_config", {}).get("monitors", [])
                 if m.get("connector") == connector), None)


def check_display_config(state, expected):
    """DisplayConfig's monitors: {connector: (position or None, mirrors)}."""
    problems = []
    monitors = state.get("display_config", {}).get("monitors", [])
    names = sorted(m.get("connector") for m in monitors)
    if names != sorted(expected):
        problems.append(f"DisplayConfig lists {names}, not {sorted(expected)}")
    for name, (position, mirrors) in expected.items():
        monitor = display_monitor(state, name)
        if monitor is None:
            continue
        if monitor.get("position") != position or monitor.get("mirrors") != mirrors:
            problems.append(f"DisplayConfig {name} is at {monitor.get('position')} mirroring "
                            f"{monitor.get('mirrors')}, not at {position} mirroring {mirrors}")
    return problems


def kept_layouts(xml_text):
    """Every <configuration> of a Mutter monitors.xml as
    {"logical": [[connector, ...] per logical monitor], "disabled": [...],
    "for_lease": [...]}."""
    root = ET.fromstring(xml_text)
    layouts = []
    for config in root.findall("configuration"):
        logical = [[c.text for c in lm.findall("monitor/monitorspec/connector")]
                   for lm in config.findall("logicalmonitor")]
        disabled = [c.text for c in config.findall("disabled/monitorspec/connector")]
        for_lease = [c.text for c in config.findall("forlease/monitorspec/connector")]
        layouts.append({"logical": logical, "disabled": disabled, "for_lease": for_lease})
    return layouts


def check_kept(xml_text, mirrored=None, disabled=None, connectors=(), for_lease=()):
    """A saved configuration for exactly `connectors` holds the mirror
    (one logical monitor with both) or the disabled connector, and marks
    exactly `for_lease` for lease."""
    want = sorted(connectors)
    for layout in kept_layouts(xml_text):
        names = sorted([c for lm in layout["logical"] for c in lm] + layout["disabled"])
        if names != want:
            continue
        if sorted(layout["for_lease"]) != sorted(for_lease):
            return [f"the saved configuration for {want} is {layout}, not for lease {sorted(for_lease)}"]
        if mirrored and sorted(mirrored) in [sorted(lm) for lm in layout["logical"]]:
            return []
        if disabled and disabled in layout["disabled"] and all(disabled not in lm for lm in layout["logical"]):
            return []
        return [f"the saved configuration for {want} is {layout}"]
    return [f"no saved configuration for {want}: {kept_layouts(xml_text)}"]


def lease_flags(state_reply):
    """{connector: is-for-lease} of a GetCurrentState reply."""
    return {spec[0]: props.get("is-for-lease") for spec, _modes, props in state_reply[1]}


def check_offered(event, names):
    """One lease device offers exactly the connectors `names`, in an event
    of tuna-drm-lease-probe that lists the devices."""
    devices = event.get("devices", [])
    if len(devices) != 1 or not devices[0]["drm_fd"] or devices[0]["released"]:
        return [f"not one live lease device with a DRM fd: {devices}"]
    offered = sorted(c["name"] for c in devices[0]["connectors"])
    if offered != sorted(names):
        return [f"the lease device offers {offered}, not {sorted(names)}"]
    return []


def overlap(rect, other):
    w = min(rect[0] + rect[2], other[0] + other[2]) - max(rect[0], other[0])
    h = min(rect[1] + rect[3], other[1] + other[3]) - max(rect[1], other[1])
    return max(w, 0) * max(h, 0)


def output_overlapping_most(rect, state):
    """Mutter's monitor for a window: the greatest overlap, the primary on
    ties (crates/compositor/src/workspace_policy.rs on_secondary)."""
    best, best_area = None, -1
    for name, out in sorted(outputs(state).items(), key=lambda item: not item[1]["primary"]):
        area = overlap(rect, out["rect"])
        if area > best_area:
            best, best_area = name, area
    return best if best_area > 0 else None


def spans(rect, state, a, b):
    """The window overlaps both outputs."""
    outs = outputs(state)
    return a in outs and b in outs and overlap(rect, outs[a]["rect"]) > 0 and overlap(rect, outs[b]["rect"]) > 0


def check_client_scale(reported, scale):
    """The client's surface scale is the output's, as wp_fractional_scale
    delivers it."""
    if reported is None or abs(reported - wire_scale(scale)) > 1e-3:
        return [f"the client's surface scale is {reported}, not {wire_scale(scale):g} (output scale {scale:g})"]
    return []


def check_pointer(motion, pointer, rect, tolerance=1.0):
    """The client's surface-local motion is the compositor's logical
    pointer position relative to the window."""
    if motion is None or pointer is None or rect is None:
        return [f"no pointer sample (client {motion}, compositor {pointer}, window {rect})"]
    want = (pointer[0] - rect[0], pointer[1] - rect[1])
    if math.hypot(motion[0] - want[0], motion[1] - want[1]) > tolerance:
        return [f"the client saw the pointer at {tuple(round(v, 2) for v in motion)}, not the "
                f"logical {tuple(round(v, 2) for v in want)} (pointer {pointer}, window at {rect[:2]})"]
    return []


def window_by_id(state, wid):
    return next((w for w in state.get("windows", []) if w.get("id") == wid), None)


def check_workspace_split(state, primary_window, secondary_window, secondary_sticky):
    """After a workspace switch away from both windows' workspace: the
    primary-output window is hidden (throttled, off the active workspace);
    the secondary-output window shows on the active workspace when
    `secondary_sticky` (workspaces-only-on-primary), else hides too."""
    problems = []
    active = state.get("active_workspace")
    throttled = set(state.get("throttled_windows", []))
    p, s = window_by_id(state, primary_window), window_by_id(state, secondary_window)
    if p is None or s is None:
        return [f"a window is missing: primary {p}, secondary {s}"]
    if p.get("workspace") == active or primary_window not in throttled:
        problems.append(f"the primary-output window {primary_window} still shows on workspace {active}: {p}")
    if secondary_sticky:
        if s.get("workspace") != active or secondary_window in throttled:
            problems.append(f"the secondary-output window {secondary_window} left workspace {active} "
                            f"with workspaces only on the primary: {s}, throttled {sorted(throttled)}")
    elif s.get("workspace") == active or secondary_window not in throttled:
        problems.append(f"the secondary-output window {secondary_window} stayed on workspace {active} "
                        f"with workspaces on every output: {s}")
    return problems


def check_window_on(state, wid, output=None, workspace=None, hidden=None):
    """The window overlaps `output` most, sits on `workspace` and is
    throttled (hidden) or not, for each given."""
    w = window_by_id(state, wid)
    if w is None:
        return [f"window {wid} is missing"]
    problems = []
    if output is not None and output_overlapping_most(w["rect"], state) != output:
        problems.append(f"window {wid} at {w['rect']} is not mostly on {output}")
    if workspace is not None and w.get("workspace") != workspace:
        problems.append(f"window {wid} is on workspace {w.get('workspace')}, not {workspace}")
    if hidden is not None and (wid in state.get("throttled_windows", [])) != hidden:
        problems.append(f"window {wid} is {'shown' if hidden else 'hidden'} "
                        f"(throttled {state.get('throttled_windows')})")
    return problems


def check_frame_rate(name, frames, seconds, shown, shown_min, hidden_max):
    """Frames a client drew over `seconds`: a shown one at least
    `shown_min` per second, a hidden one at most `hidden_max` per second
    (its frame callbacks run at HIDDEN_FRAME_INTERVAL, 995 ms)."""
    if shown and frames < shown_min * seconds:
        return [f"shown client {name} drew {frames} frames in {seconds} s (< {shown_min}/s)"]
    if not shown and frames > hidden_max * seconds:
        return [f"hidden client {name} drew {frames} frames in {seconds} s (> {hidden_max}/s)"]
    return []


def frames_between(beats, start, end):
    """Frames a client drew between CLOCK_MONOTONIC `start` and `end`
    from its heartbeats ({"t", "frames"}, ten a second): the counter at
    the last beat by `end` minus the one at the last beat by `start`.
    None when the beats do not reach both ends, so a missing window
    cannot read as a quiet one."""
    before = [b for b in beats if b["t"] <= start]
    by_end = [b for b in beats if b["t"] <= end]
    if not before or not by_end or by_end[-1]["t"] < end - 0.3:
        return None
    return by_end[-1]["frames"] - before[-1]["frames"]


def screenshot_layers(state):
    return sorted(layer["rect"] for layer in state.get("layers", [])
                  if layer.get("namespace") == SCREENSHOT_NAMESPACE)


def check_screenshot_layers(state, monitors):
    """GNOME's screenshot UI covers every monitor with its own bin and
    screen selector: one screenshot layer over each of `monitors`
    ({name: [x, y, w, h]}, logical) and no other."""
    have = screenshot_layers(state)
    want = sorted(monitors.values())
    if have != want:
        bare = [name for name, rect in monitors.items() if rect not in have]
        return [f"screenshot UI layers at {have}, not one per monitor {want}"
                + (f"; none over {', '.join(bare)}" if bare else "")]
    return []


def check_no_screenshot_layers(state):
    have = screenshot_layers(state)
    return [f"screenshot UI layers still mapped at {have}"] if have else []


def color_share(pixels, width, height, rowstride, channels, rgb, tolerance=8, step=4):
    """The share of a picture's pixels (sampled every `step` in both
    directions) within `tolerance` of `rgb` in every channel."""
    hits = total = 0
    r, g, b = rgb
    for y in range(0, height, step):
        row = y * rowstride
        for x in range(0, width, step):
            i = row + x * channels
            total += 1
            if (abs(pixels[i] - r) <= tolerance and abs(pixels[i + 1] - g) <= tolerance
                    and abs(pixels[i + 2] - b) <= tolerance):
                hits += 1
    return hits / total if total else 0.0


def check_capture(label, size, marker_share, expected_size, marker_shown):
    """A Screen-mode capture holds the selected output alone, in its own
    pixels: exactly `expected_size` (its physical mode), with the marker
    client covering at least MARKER_MIN_SHARE when that output shows it
    and at most MARKER_MAX_SHARE when it does not."""
    problems = []
    if tuple(size) != tuple(expected_size):
        problems.append(f"{label}: saved {size[0]}x{size[1]}, not the selected output's "
                        f"{expected_size[0]}x{expected_size[1]}")
    if marker_shown and marker_share < MARKER_MIN_SHARE:
        problems.append(f"{label}: the marker client covers {marker_share:.1%}, under {MARKER_MIN_SHARE:.0%}: "
                        "not the output showing it")
    if not marker_shown and marker_share > MARKER_MAX_SHARE:
        problems.append(f"{label}: the marker client covers {marker_share:.1%}, over {MARKER_MAX_SHARE:.1%}: "
                        "the other output's pixels")
    return problems


def color_box(pixels, width, height, rowstride, channels, rgb, tolerance=8):
    """The bounding box [x, y, w, h] of a picture's pixels within
    `tolerance` of `rgb` in every channel and the share of the box they
    fill, or None without any."""
    near = [bytes(abs(value - c) <= tolerance for value in range(256)) for c in rgb]
    left, right, top, bottom, hits = width, -1, None, None, 0
    for y in range(height):
        row = pixels[y * rowstride:y * rowstride + width * channels]
        # One byte per pixel, 1 where every channel matches.
        mask = -1
        for channel, table in enumerate(near):
            mask &= int.from_bytes(row[channel::channels].translate(table), "big")
        if not mask:
            continue
        matches = mask.to_bytes(width, "big")
        left, right = min(left, matches.index(1)), max(right, matches.rindex(1))
        top, bottom = y if top is None else top, y
        hits += matches.count(1)
    if top is None:
        return None
    box = [left, top, right - left + 1, bottom - top + 1]
    return box, hits / (box[2] * box[3])


# A magnifier check's `frame` is one output's place: {"offset": its global
# logical origin, "scale", "size": its physical mode}.


def expected_center(pointer, frame, mag):
    """The zoom region's centre on one output with the pointer tracked
    `centered`: the pointer in that output's own physical pixels, held
    where the region of interest (the output over `mag`) stays inside it.
    A pointer on another output leaves the edge nearest to it."""
    return tuple(min(max((pointer[i] - frame["offset"][i]) * frame["scale"], frame["size"][i] / mag / 2),
                     frame["size"][i] - frame["size"][i] / mag / 2) for i in (0, 1))


def check_magnifier_regions(state, frames, mag, tolerance=1.0):
    """The magnifier is on with one full-screen region per output of
    `frames` ({connector: frame}), each over that output's own physical
    pixels at factor `mag`, centred by `expected_center`."""
    magnifier = state.get("magnifier") or {}
    pointer = state.get("pointer_position")
    if not magnifier.get("active") or not pointer:
        return [f"the magnifier is not on: {magnifier}, pointer {pointer}"]
    regions = magnifier.get("regions", {})
    problems = []
    if sorted(regions) != sorted(frames):
        problems.append(f"zoom regions on {sorted(regions)}, not one on each of {sorted(frames)}")
    for name in sorted(set(regions) & set(frames)):
        region, frame = regions[name], frames[name]
        if region["viewport"] != [0, 0, *frame["size"]]:
            problems.append(f"{name}'s region covers {region['viewport']}, not its own {frame['size']}")
        if abs(region["mag"] - mag) > 1e-6:
            problems.append(f"{name} is magnified {region['mag']} times, not {mag}")
        want = expected_center(pointer, frame, mag)
        if any(abs(got - w) > tolerance for got, w in zip(region["center"], want)):
            problems.append(f"{name}'s region is centred on {region['center']}, not {list(want)} "
                            f"(pointer {pointer})")
    return problems


def check_magnifier_off(state):
    magnifier = state.get("magnifier") or {}
    if magnifier.get("active") is not False or magnifier.get("regions"):
        return [f"the magnifier is not off: {magnifier}"]
    return []


def marker_rect(rect, frame, center=None, mag=1):
    """Where a window at `rect` (global logical) shows on an output, in
    its physical pixels [x, y, w, h] cut to the output, or None: through
    the region centred on `center` at `mag`, else unmagnified."""
    edges = []
    for i in (0, 1):
        size = frame["size"][i]
        # ZoomView::origin (crates/compositor/src/magnifier.rs): where
        # the output's unmagnified corner lands, a whole pixel.
        origin = 0 if center is None else math.floor(size / 2 - center[i] * mag + 0.5)
        start = origin + (rect[i] - frame["offset"][i]) * frame["scale"] * mag
        end = start + rect[i + 2] * frame["scale"] * mag
        edges.append((max(round(start), 0), min(round(end), size)))
    (left, right), (top, bottom) = edges
    if right <= left or bottom <= top:
        return None
    return [left, top, right - left, bottom - top]


def check_marker_box(label, size, found, frame, want, tolerance=4):
    """A capture has the output's physical size and holds the marker
    (`found`, from `color_box`) filling `want` (from `marker_rect`), each
    edge within `tolerance` pixels; no marker pixel when `want` is None."""
    problems = []
    if tuple(size) != tuple(frame["size"]):
        problems.append(f"{label}: saved {size[0]}x{size[1]}, not the output's "
                        f"{frame['size'][0]}x{frame['size'][1]}")
    if want is None or found is None:
        if want is not None:
            problems.append(f"{label}: no marker, not one at {want}")
        elif found is not None:
            problems.append(f"{label}: marker pixels at {found[0]} of the other output")
        return problems
    box, fill = found

    def edges(r):
        return r[0], r[1], r[0] + r[2], r[1] + r[3]
    if any(abs(got - w) > tolerance for got, w in zip(edges(box), edges(want))):
        problems.append(f"{label}: the marker is at {box}, not {want}")
    if fill < MARKER_MIN_FILL:
        problems.append(f"{label}: the marker fills {fill:.0%} of {box}, under {MARKER_MIN_FILL:.0%}")
    return problems


# workspaceAnimation.js WORKSPACE_SPACING (crates/compositor/src/workspace_slide.rs).
SLIDE_SPACING = 100


def flips(sampled, connector, start=None, end=None):
    """Page flips the kernel showed on `connector` between `start` and
    `end` (CLOCK_MONOTONIC seconds): how often the framebuffer its CRTC
    scans out changed, in drm_kms_readback.py --sample output."""
    count, last = 0, None
    for t, fbs in sampled["samples"]:
        if connector not in fbs or (start is not None and t < start) or (end is not None and t > end):
            continue
        if last is not None and fbs[connector] != last:
            count += 1
        last = fbs[connector]
    return count


def coverage(sampled, start, end):
    """Problems when the samples do not span `start`..`end`: a window the
    sampler missed would read as no flips."""
    times = [t for t, _ in sampled["samples"]]
    if not times or times[0] > start or times[-1] < end:
        span = f"{times[0]:.2f}..{times[-1]:.2f}" if times else "nothing"
        return [f"the KMS samples cover {span}, not {start:.2f}..{end:.2f}"]
    return []


def check_slide_only_on(sampled, sliding, still, press, min_flips, window=1.0):
    """A key switch slides `sliding` (at least `min_flips` flips within
    `window` s of `press`) and leaves `still` untouched (no flip from
    just before the press to the window's end): GNOME's MonitorGroup per
    monitor, the secondary staying put with workspaces on the primary."""
    problems = coverage(sampled, press - 0.2, press + window)
    moved = flips(sampled, sliding, press, press + window)
    if moved < min_flips:
        problems.append(f"{sliding} flipped {moved} times in the {window} s after the switch (< {min_flips})")
    redrawn = flips(sampled, still, press - 0.2, press + window)
    if redrawn:
        problems.append(f"{still} flipped {redrawn} times while only {sliding} slid")
    if not any(still in fbs for _, fbs in sampled["samples"]):
        problems.append(f"{still} was never sampled")
    return problems


def check_no_stall(sampled, busy, press, baseline, window=1.0, ratio=0.8, floor=20):
    """`busy` (an output with an animating client) keeps flipping while
    the other output slides: its rate within `window` s of `press` is at
    least `ratio` of the `baseline` (start, end) rate, and that baseline
    at least `floor` flips a second. Returns (problems, before, during)."""
    before = flips(sampled, busy, *baseline) / max(baseline[1] - baseline[0], 1e-6)
    during = flips(sampled, busy, press, press + window) / window
    problems = coverage(sampled, baseline[0], press + window)
    if before < floor:
        problems.append(f"{busy} flipped {before:.1f}/s before the switch (< {floor}/s): no busy baseline")
    if during < ratio * before:
        problems.append(f"{busy} slowed from {before:.1f} to {during:.1f} flips/s while the other output slid")
    return problems, before, during


def slide_distances(in_flight):
    """The strip distance each in-flight sample of the compositor's
    `workspace_slide` implies: target_dx / (to_slot - position)."""
    out = []
    for record in in_flight:
        if not record:
            continue
        gap = record["to_slot"] - record["position"]
        if abs(gap) > 0.05:
            out.append(abs(record["target_dx"] / gap))
    return out


def check_slide_distance(in_flight, primary_width, union_width):
    """The slide crosses the primary's width plus GNOME's spacing, not the
    whole desktop's (a per-monitor slide)."""
    distances = slide_distances(in_flight)
    want = primary_width + SLIDE_SPACING
    if not distances:
        return [f"no in-flight slide sample: {in_flight[:3]}"]
    # target_dx is rounded to a pixel and the gap is at least 0.05.
    off = [d for d in distances if abs(d - want) > 25]
    if off:
        return [f"the slide distance was {sorted(set(round(d) for d in off))}, not {want} "
                f"(the primary's width plus {SLIDE_SPACING}; the whole desktop is {union_width} wide)"]
    return []


def check_slide_every(sampled, outputs_, press, min_flips, window=1.0):
    """With workspaces on every output a key switch slides each output:
    every CRTC in `outputs_` flips at least `min_flips` times within
    `window` s of `press`."""
    problems = coverage(sampled, press - 0.2, press + window)
    for name in outputs_:
        moved = flips(sampled, name, press, press + window)
        if moved < min_flips:
            problems.append(f"{name} flipped {moved} times in the {window} s after the switch (< {min_flips})")
    return problems


def check_per_output_distance(in_flight, widths):
    """Each in-flight sample reports every output's own slide distance
    (`per_output`): that output's width plus GNOME's spacing. `widths`
    maps connector to logical width."""
    reports = [r["per_output"] for r in in_flight if r and "per_output" in r]
    if not reports:
        return [f"no in-flight sample reported per_output: {in_flight[:3]}"]
    problems = []
    for name, width in widths.items():
        got = {report.get(name) for report in reports}
        if got != {width + SLIDE_SPACING}:
            problems.append(f"{name}'s slide distance was {sorted(map(str, got))}, not {width + SLIDE_SPACING}")
    return problems


def differing_width_layout(a, wa, ha, rate_a, b, listed_b):
    """Build a side-by-side monitors.xml giving `b` a differing logical width
    from `wa` if `listed_b` offers one (scale 1 preferred, else scale 2 on a
    mixed-scale mode). Returns `(xml_text, {a: wa, b: logical_wb})`, or
    `None` when no mode gives a different logical width."""
    candidates = [
        (m[1], m[2], m[3], 1)
        for m in listed_b
        if not m[6].get("is-interlaced") and m[1] != wa and m[1] >= 640 and m[2] >= 480
    ]
    if candidates:
        wb, hb, rb, scale_b = min(candidates, key=lambda c: (abs(c[0] - wa), c[0] * c[1]))
        logical_wb = wb
    else:
        mixed = mixed_scale_mode(listed_b)
        if mixed is None or mixed[1] // 2 == wa:
            return None
        _, wb, hb, rb, _ = mixed
        scale_b = 2
        logical_wb = wb // 2
    xml = (
        '<monitors version="2"><configuration>'
        '<logicalmonitor><x>0</x><y>0</y><scale>1</scale><primary>yes</primary>'
        f'<monitor><monitorspec><connector>{a}</connector></monitorspec>'
        f'<mode><width>{wa}</width><height>{ha}</height><rate>{rate_a!r}</rate></mode>'
        '</monitor></logicalmonitor>'
        f'<logicalmonitor><x>{wa}</x><y>0</y><scale>{scale_b}</scale><primary>no</primary>'
        f'<monitor><monitorspec><connector>{b}</connector></monitorspec>'
        f'<mode><width>{wb}</width><height>{hb}</height><rate>{rb!r}</rate></mode>'
        '</monitor></logicalmonitor>'
        '</configuration></monitors>\n'
    )
    return xml, {a: wa, b: logical_wb}


def check_popup_on(state, output, namespace="tuna-workspace-popup"):
    """The workspace switcher popup is a layer placed on `output` (GNOME
    shows it on the primary monitor): its origin lies on that output and
    it overlaps that output most. The state reports the layer's
    configured size, which can reach past the output's edge, so the whole
    rectangle need not fit."""
    outs = outputs(state)
    popups = [layer for layer in state.get("layers", []) if layer.get("namespace") == namespace]
    if not popups:
        return [f"no {namespace} layer"]
    problems = []
    for layer in popups:
        rect = layer["rect"]
        where = output_overlapping_most(rect, state)
        origin = output in outs and overlap([rect[0], rect[1], 1, 1], outs[output]["rect"]) == 1
        if where != output or not origin:
            problems.append(f"the popup at {rect} is on {where}, not {output}")
    return problems


def swipe_problems(state, home):
    """Problems unless the shell holds a sideways touchpad swipe while
    `home` is still the active workspace."""
    swipe = state.get("touchpad_swipe") or {}
    problems = []
    if not swipe.get("active") or swipe.get("orientation") != "horizontal":
        problems.append(f"no sideways swipe is held: {swipe}")
    if state.get("active_workspace") != home:
        problems.append(f"workspace {state.get('active_workspace')} is active mid-swipe, not {home}")
    return problems


def check_swipe_ignored(state, home):
    """A held sideways swipe that no tracker takes (over a secondary
    monitor with workspaces only on the primary, workspaceAnimation.js:
    509-512 and workspacesView.js:961-962): the shell holds the fingers,
    and neither the desktop's strip nor the overview's workspaces move."""
    problems = swipe_problems(state, home)
    flight = state.get("workspace_slide", {}).get("in_flight")
    if flight is not None:
        problems.append(f"the workspace strip moved: {flight}")
    scroll = (state.get("overview_motion") or {}).get("scroll")
    if scroll is not None:
        problems.append(f"the overview's workspaces moved: {scroll}")
    return problems


def check_swipe_held(state, home, moved, still=(), rtl=False):
    """A held swipe towards the next workspace draws the strip part way.
    `moved` maps window ids on `home` to their output's width: each is
    drawn shifted by the swipe's share of that width plus GNOME's
    spacing, leftwards, or rightwards in a right-to-left session. Windows
    in `still` stay in place."""
    problems = swipe_problems(state, home)
    flight = state.get("workspace_slide", {}).get("in_flight")
    if not flight or not flight.get("following"):
        return problems + [f"the strip does not follow the fingers: {flight}"]
    travel = flight["position"] - flight["strip"].index(home)
    if not 0.1 < travel < 0.9:
        problems.append(f"the strip is {travel:.2f} workspaces towards the next one, not part way")
    drawn = flight.get("window_dx", {})
    for wid, width in moved.items():
        want = travel * (width + SLIDE_SPACING) * (1 if rtl else -1)
        got = drawn.get(str(wid))
        if got is None or abs(got - want) > 2:
            problems.append(f"window {wid} is drawn {got} px off, not {want:.0f}")
    for wid in still:
        if drawn.get(str(wid)) != 0:
            problems.append(f"window {wid} is drawn {drawn.get(str(wid))} px off, not in place")
    return problems


def check_row_right_to_left(state, key, count):
    """The overview's `key` (`workspace_cards` or `thumbnails`) shows at
    least `count` workspaces, each left of the one before it."""
    row = sorted((c["workspace"], c["rect"][0]) for c in state.get(key, []))
    if len(row) < count:
        return [f"{key} shows {len(row)} workspaces, not {count}: {row}"]
    if any(b[1] >= a[1] for a, b in zip(row, row[1:])):
        return [f"{key} does not run right to left: {row}"]
    return []


def check_app_grid_right_to_left(state, home, count):
    """The overview rests on the app grid with `home` active, and the row
    of at least `count` workspace cards above the grid runs right to left."""
    problems = []
    if (state.get("touchpad_swipe") or {}).get("active"):
        problems.append(f"a swipe is still active: {state['touchpad_swipe']}")
    for key, want in (("overview_open", True), ("overview_app_grid", True), ("overview_state", 2),
                      ("active_workspace", home)):
        if state.get(key) != want:
            problems.append(f"{key} is {state.get(key)}, not {want}")
    if not any(layer.get("namespace") == APP_GRID_NAMESPACE for layer in state.get("layers", [])):
        problems.append(f"no {APP_GRID_NAMESPACE} layer")
    return problems + check_row_right_to_left(state, "workspace_cards", count)


def card_x(state, workspace):
    """Where the overview draws `workspace`'s card, or None."""
    return next((c["rect"][0] for c in state.get("workspace_cards", []) if c["workspace"] == workspace), None)


def check_overview_swipe_right_to_left(state, home, rest_x):
    """A held swipe towards the next workspace in a right-to-left
    overview: the cards run right to left and `home`'s, at `rest_x`
    before the swipe, has moved right."""
    problems = swipe_problems(state, home)
    scroll = (state.get("overview_motion") or {}).get("scroll") or {}
    if not scroll.get("held") or not 0.1 < scroll["position"] - scroll["workspaces"].index(home) < 0.9:
        problems.append(f"the overview's workspaces are not held part way: {scroll}")
    problems += check_row_right_to_left(state, "workspace_cards", 2)
    problems += check_row_right_to_left(state, "thumbnails", 3)
    x = card_x(state, home)
    if x is None or x <= rest_x:
        problems.append(f"workspace {home}'s card is at {x}, not right of {rest_x}")
    return problems


def check_pie(state, output, threshold=10):
    """GNOME's pie timer is a layer on the pointer's output, centred on
    where the dwell began: at most `threshold` (the dwell-threshold
    default) from the pointer, or the dwell would have been cancelled."""
    problems = check_popup_on(state, output, PIE_NAMESPACE)
    pos = state.get("pointer_position")
    if not pos:
        return problems + ["no pointer position"]
    for layer in state.get("layers", []):
        if layer.get("namespace") == PIE_NAMESPACE:
            x, y, w, h = layer["rect"]
            # One pixel for rounding the position to the layer's margins.
            if math.hypot(x + w / 2 - pos[0], y + h / 2 - pos[1]) > threshold + 1:
                problems.append(f"the pie timer at {layer['rect']} is not centred on the pointer at {pos}")
    return problems


def check_gesture_crosshair(state, output):
    """While hover click reads a gesture's direction on `output`, the
    drawn cursor is the gesture's crosshair, not a client's."""
    problems = []
    if not ((state.get("input_aids") or {}).get("pointer") or {}).get("gesture"):
        problems.append("no gesture is being read")
    cursor = state.get("cursor") or {}
    if (cursor.get("name"), cursor.get("source")) != ("crosshair", "gesture"):
        problems.append(f"the cursor is {cursor.get('name')} from {cursor.get('source')}, not the gesture's crosshair")
    pos = state.get("pointer_position")
    if not pos or output_overlapping_most([pos[0], pos[1], 1, 1], state) != output:
        problems.append(f"the pointer at {pos} is not on {output}")
    return problems
