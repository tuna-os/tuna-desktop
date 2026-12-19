#!/usr/bin/env python3
"""GNOME 51 `runStartupAnimation` (overviewControls.js:798-860) math and pixel checks.

`scripts/tuna-startup-animation-proof` runs a nested session under
`TUNA_ANIMATION_CLOCK` and captures framebuffer PNGs with `scrot`; this module
recomputes GNOME 51's expected timeline, layer positions, and blended RGB values
independently of the shell.
"""

STARTUP_MS = 500.0
PANEL_HEIGHT = 32
SEARCH_TOP_MARGIN = 12
DASH_BOTTOM_MARGIN = 12
# 8-bit channels blended and read back through Xvfb/llvmpipe.
TOLERANCE = 4

# Layer namespaces the GTK shell advertises (see
# crates/shell-control-schema/src/layer_namespaces.rs). The panel is
# "tuna-panel" (GTK_PANEL_NAMESPACE); "tuna-shell-panel" (PANEL_NAMESPACE)
# is the legacy shell's panel and never appears under tuna-shell-gtk.
PANEL_NAMESPACE = "tuna-panel"
OVERVIEW_NAMESPACE = "tuna-shell-overview"
DASH_NAMESPACE = "tuna-shell-dash"


def ease_out_quad(t):
    t = min(max(t, 0.0), 1.0)
    return 1.0 - (1.0 - t) * (1.0 - t)


def lerp(a, b, t):
    return a + (b - a) * t


def search_start(top, height):
    """`-(yOffset + height)` with `top` below the monitor's top edge."""
    return -(float(top) + float(height))


def dash_start(height, margin_bottom):
    """`height + margin_bottom` below the monitor's bottom edge."""
    return float(height) + float(margin_bottom)


def ease(from_val, to_val, elapsed_ms, delay_ms, duration_ms):
    if duration_ms <= 0.0:
        return to_val
    t = (elapsed_ms - delay_ms) / duration_ms
    if t <= 0.0:
        return from_val
    if t >= 1.0:
        return to_val
    return lerp(from_val, to_val, ease_out_quad(t))


def expected_frame(
    elapsed_ms,
    *,
    fades=True,
    moves=True,
    slowdown=1.0,
    search_from=-80.0,
    dash_from=96.0,
):
    """Expected `(opacity, search_y, dash_y, done)` at `elapsed_ms`."""
    time_ms = STARTUP_MS * slowdown if (fades or moves) else 0.0
    opacity = ease(0.0, 1.0, elapsed_ms, 0.0, time_ms) if fades else 1.0
    if moves:
        search_y = ease(search_from, 0.0, elapsed_ms, 0.0, time_ms)
        dash_y = ease(dash_from, 0.0, elapsed_ms, time_ms, time_ms)
    else:
        search_y, dash_y = 0.0, 0.0
    end_ms = 2.0 * time_ms if moves else time_ms
    return opacity, search_y, dash_y, elapsed_ms >= end_ms


def expected_layer_ys(
    elapsed_ms,
    *,
    search_h,
    dash_h,
    output_h=800,
    fades=True,
    moves=True,
    slowdown=1.0,
    docked=False,
):
    """Expected `(opacity, search_y_screen, dash_y_screen)` in compositor coordinates."""
    search_top = PANEL_HEIGHT + SEARCH_TOP_MARGIN
    s_from = search_start(search_top, search_h)
    d_from = 0.0 if docked else dash_start(dash_h, DASH_BOTTOM_MARGIN)
    opacity, search_y, dash_y, done = expected_frame(
        elapsed_ms,
        fades=fades,
        moves=moves,
        slowdown=slowdown,
        search_from=s_from,
        dash_from=d_from,
    )
    sy_screen = search_top + round(search_y)
    if docked:
        dy_screen = output_h - dash_h
    else:
        dy_screen = (output_h - dash_h - DASH_BOTTOM_MARGIN) + round(dash_y)
    return opacity, sy_screen, dy_screen, done


def blend_rgb(backdrop, settled, opacity):
    """Expected RGB tuple for `settled` drawn at `opacity` over `backdrop`."""
    return tuple(round(b * (1.0 - opacity) + s * opacity) for b, s in zip(backdrop, settled))


def rgb_close(got, want, tolerance=TOLERANCE):
    return all(abs(g - w) <= tolerance for g, w in zip(got, want))


def rgb_distinct(a, b, min_delta=15):
    return max(abs(x - y) for x, y in zip(a, b)) >= min_delta


def assert_rgb_close(got, want, label, tolerance=TOLERANCE):
    if not rgb_close(got, want, tolerance):
        raise AssertionError(f"{label}: got RGB {got}, want {want} (±{tolerance})")


def layer_rect(state_doc, namespace):
    for layer in state_doc.get("layers", []):
        if layer.get("namespace") == namespace:
            return layer["rect"]
    return None


def session_ready(state_doc, *, startup_overview=True):
    """Whether a compositor state doc shows a session ready for the proof.

    The manual animation clock must be active and the GTK panel layer must
    be present. For a startup-overview session the overview must also be
    open at progress 1.0 with its search and dash layers present.
    """
    if state_doc.get("animation_clock_manual") is not True:
        return False
    if layer_rect(state_doc, PANEL_NAMESPACE) is None:
        return False
    if not startup_overview:
        return True
    return (
        state_doc.get("overview_open") is True
        and abs(state_doc.get("overview_progress", 0.0) - 1.0) < 1e-6
        and layer_rect(state_doc, OVERVIEW_NAMESPACE) is not None
        and layer_rect(state_doc, DASH_NAMESPACE) is not None
    )
