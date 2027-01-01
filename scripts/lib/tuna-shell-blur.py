#!/usr/bin/python3
"""Judge Tuna's opt-in shell blur captures (tests/blur-reference/run-shell.sh).

Usage: tuna-shell-blur.py OUT

OUT holds shell-<step>.png and shell-<step>.json for the steps off,
off-overview, on, overview, near, on-again, parts, parts-menu and off-again
(run-shell.sh), plus overview-style-light, overview-style-dark, overview-style-off, datemenu, banner, banner-off, dialog, dialog-off,
screenshot, screenshot-off, resize, resize-off, switcher, switcher-off, static-plain, live-plain,
live-window, static-window, power-saver,
power-saver-key-off, power-saver-over, osk, osk-off, osk-disabled, lock,
lock-pipeline, lock-effects, lock-effects-off and lock-off, shell-compositor.log (with the shell's
WAYLAND_DEBUG=client requests) and shell-off.offset (its size when the key was set). The
wallpaper is one-pixel black and white columns at scale 1, so a bar pixel
shows whether the blur covers it: unblurred, neighbours differ by the
stripes' full step through the bar's tint; blurred, they average out.

Appends to OUT/assertions.txt and writes OUT/shell-report.json:
  G-SHELL-BLUR-OFF    with the key unset (GNOME 51's default) the shell
                      sends no blur region at all, the overview's surfaces
                      included, and the bar is opaque
  G-SHELL-BLUR-PANEL  enabled live, the bar commits its whole box as the
                      region and the stripes behind it are blurred
  G-SHELL-BLUR-DASH   in the overview the bar drops its region (GNOME's
                      see-through bar). The dash commits none while Blur
                      my Shell's component style tints it over the blurred
                      backdrop, and its rounded background box with
                      override-overview-component-style false
  G-SHELL-BLUR-NEAR   a maximized window turns the bar opaque (no region),
                      and closing it brings the blur back
  G-SHELL-BLUR-MENU   the date menu's popup (listed in its layer's popups[])
                      commits a blur region and the stripes behind it are
                      smoothed
  G-SHELL-BLUR-BANNER a notification's banner makes the tuna-shell-banners
                      layer commit a region, the stripes behind it are
                      smoothed (median step against the unblurred on-again
                      capture; banner-off only checks the region goes)
                      and white text keeps 4.5:1 on it; Blur my
                      Shell's popup blur-notifications false removes the
                      region
  G-SHELL-BLUR-PART-STYLES the panel and its date-menu popup render their
                      distinct red and green Blur my Shell pipelines
  G-SHELL-BLUR-DIALOG the run dialog's full-screen layer commits a region
                      covering all of it, the stripes beside its card are
                      smoothed under the vignette (against dialog-off, dimmed
                      alike) and white text keeps 4.5:1 on the card;
                      blur-behind-dialogs false leaves the card's region alone
  G-SHELL-BLUR-SCREENSHOT the screenshot UI's panel shows the stripes of the
                      frozen screen behind it smoothed, while those beside it
                      stay sharp, with white text at 4.5:1; reopened with
                      blur-screenshot false it is opaque. By pixels alone:
                      GTK blurs that picture inside the window, so there
                      may be no blur region
  G-SHELL-BLUR-RESIZE resizing an X11 window with resize increments shows its
                      columns and rows in the middle of it; the popup's layer
                      commits a region and the window's stripes behind it are
                      smoothed, while those beside it stay sharp, with white
                      text at 4.5:1; blur-resize-popups false removes the
                      region and leaves the popup showing, opaque
  G-SHELL-BLUR-SWITCHER the window switcher's list commits a region and the
                      stripes behind it are smoothed, with white text at
                      4.5:1, while its icons' surface commits none;
                      blur-switchers false removes the region and leaves the
                      list showing, opaque
  G-SHELL-BLUR-STATIC beside a white maximized window the live blur (panel
                      static-blur false) lightens the bar's lowest rows; the
                      static one, the default, leaves them as without the
                      window, the stripes still smoothed, and the state
                      snapshot names each blur's source
  G-SHELL-BLUR-POWER-SAVER in the Power Saver profile no layer has a region
                      and the bar is opaque; blur-my-shell power-saver false
                      brings its blur back in that profile, and so does the
                      balanced profile
  G-SHELL-BLUR-OSK    the tuna-osk layer commits a region and the stripes
                      behind its keyless margins are blurred, with white
                      text at 4.5:1; blur-keyboard false, and disabling the
                      whole blur live, each remove the region and leave the
                      keyboard showing, opaque
  G-SHELL-BLUR-OVERVIEW-STYLE
                      in the open overview Blur my Shell's style-components
                      draws the search entry light (0) or dark (1), with
                      text at 4.5:1, and override-overview-component-style
                      false restores GNOME's opaque entry
  G-SHELL-BLUR-LIVE   disabled live, the region goes and the bar is opaque
  G-SHELL-BLUR-LOCK   with the blur on and no pipelines the lock screen is
                      GNOME 51's (the stripes blurred, at 0.65); a lockscreen
                      pipeline of brightness 0.3 set while locked dims it by
                      that ratio, still smooth; lockscreen blur false brings
                      GNOME's back
  G-SHELL-BLUR-LOCK-EFFECTS
                      a red colour effect on that pipeline, set while
                      locked, tints the lock background with no channel
                      over GNOME's brightness, and removing it brings the
                      untinted look back
Exits nonzero when a gate fails.
"""
import json
import sys
from pathlib import Path

from PIL import Image

STEPS = (
    "off", "off-overview", "on", "overview", "near", "on-again", "parts",
    "parts-menu", "off-again",
)
# A bar pixel this dark is GNOME's opaque black bar (no glyph near it).
BLACK = 8
# Mean step between neighbouring pixels: blurred stripes stay under it,
# stripes seen through the bar's 72% tint (28% of 255) exceed it.
SMOOTH = 16
# Unblurred stripes outside the bar step by nearly their full 255.
SHARP = 128


def panel_of(meta):
    panels = [layer for layer in meta["layers"] if layer["namespace"] == "tuna-panel"]
    return panels[0] if len(panels) == 1 else None


def blank_columns(images, height):
    """Columns of the bar that are black in every opaque capture: no glyph
    and no antialiased edge (two columns of margin) reaches them."""
    width = images[0].width
    dark = [all(max(image.getpixel((x, y)) for image in images) <= BLACK for y in range(height))
            for x in range(width)]
    return [x for x in range(2, width - 2) if all(dark[x - 2:x + 3])]


def mean_step(image, columns, rows):
    present = set(columns)
    steps = [abs(image.getpixel((x + 1, y)) - image.getpixel((x, y)))
             for y in rows for x in columns if x + 1 in present]
    return sum(steps) / len(steps) if steps else None


# White text needs a backdrop of at most this relative luminance for 4.5:1
# ((1 + .05) / (Y + .05)); the sRGB value of that luminance is the cap.
TEXT_CONTRAST = 4.5
EXTRA = ("on-again", "overview-style-light", "overview-style-dark", "overview-style-off",
         "datemenu", "banner", "banner-off", "parts", "parts-menu",
         "dialog", "dialog-off", "screenshot", "screenshot-off",
         "resize", "resize-off", "switcher", "switcher-off", "static-plain", "live-plain", "live-window", "static-window",
         "power-saver", "power-saver-key-off", "power-saver-over", "osk", "osk-off", "osk-disabled",
         "lock", "lock-pipeline", "lock-effects", "lock-effects-off", "lock-off")


def luminance(value):
    """Relative luminance of an sRGB channel value 0..255 (grey)."""
    c = value / 255
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def regions_of(meta, namespace=None):
    """Global rectangles of the blur regions in a capture: a layer's own
    (surface-local, shifted by its rect) or, with no namespace, its
    popups' (surface-local, shifted by the popup's surface origin)."""
    out = []
    for layer in meta["layers"]:
        if namespace is not None:
            if layer["namespace"] == namespace and layer.get("blur_region"):
                out += [[layer["rect"][0] + r[0], layer["rect"][1] + r[1], r[2], r[3]]
                        for r in layer["blur_region"]]
        else:
            for popup in layer.get("popups", []):
                if popup.get("blur_region"):
                    out += [[popup["origin"][0] + r[0], popup["origin"][1] + r[1], r[2], r[3]]
                            for r in popup["blur_region"]]
    return out


def region_stats(image, rects, median=False):
    """Mean (or, with median, median) step between neighbouring pixels and
    the median grey over the rectangles, inset a few pixels from their
    edges. The median ignores the opaque text a popover draws."""
    steps, greys = [], []
    for x, y, w, h in rects:
        for row in range(y + 4, y + h - 4):
            for col in range(x + 4, x + w - 4):
                greys.append(image.getpixel((col, row)))
                steps.append(abs(image.getpixel((col + 1, row)) - image.getpixel((col, row))))
    if not steps:
        return None, None
    greys.sort()
    if median:
        steps.sort()
        return steps[len(steps) // 2], greys[len(greys) // 2]
    return sum(steps) / len(steps), greys[len(greys) // 2]


def median_rgb(image, rects, inset=4):
    channels = [[], [], []]
    for x, y, width, height in rects:
        for row in range(y + inset, y + height - inset):
            for col in range(x + inset, x + width - inset):
                pixel = image.getpixel((col, row))
                for channel in range(3):
                    channels[channel].append(pixel[channel])
    if not channels[0]:
        return None
    return tuple(sorted(channel)[len(channel) // 2] for channel in channels)


def part_styles_ok(panel_rgb, popup_rgb):
    """Whether the bar shows a red backdrop and the popup a green one,
    through the shell's own tints (blur.rs): the bar's 72% black leaves
    pure red at (71, 0, 0), the menu's 80% #36363a pure green at
    (43, 94, 46). Untinted stripes give greys: about 36 and 69."""
    if panel_rgb is None or popup_rgb is None:
        return False
    red, green, blue = panel_rgb
    bar = red >= 50 and max(green, blue) <= 20
    red, green, blue = popup_rgb
    return bar and green >= 80 and max(red, blue) <= 60


def keyboard_margins(rect):
    """The outer eighths of the on-screen keyboard's layer. Its keys keep
    their aspect ratio in the middle (crates/osk/src/view.rs, an
    AspectFrame), so on a wide monitor only its background is there."""
    x, y, width, height = rect
    return [[x, y, width // 8, height], [x + width - width // 8, y, width // 8, height]]


def judge_osk(on_meta, off_meta, disabled_meta, on, off, disabled, plain):
    """G-SHELL-BLUR-OSK: (passed, report, text) from the osk, osk-off and
    osk-disabled layers and frames and an unblurred frame of the same
    wallpaper. The keys are opaque and the 80% tint alone cuts the stripes' step to 51,
    so it reads the keyless margins against the absolute SMOOTH."""
    layers = [[layer for layer in meta["layers"] if layer["namespace"] == "tuna-osk"]
              for meta in (on_meta, off_meta, disabled_meta)]
    shown = [len(found) == 1 for found in layers]
    region = regions_of(on_meta, "tuna-osk")
    region_off = regions_of(off_meta, "tuna-osk")
    region_disabled = regions_of(disabled_meta, "tuna-osk")
    margins = keyboard_margins(layers[0][0]["rect"]) if shown[0] else []
    step, grey = region_stats(on, margins)
    off_step, off_grey = region_stats(off, margins)
    disabled_step, disabled_grey = region_stats(disabled, margins)
    plain_step, _ = region_stats(plain, margins)
    report = {"regions": region, "regions_when_off": region_off,
              "shown": shown[0], "shown_when_off": shown[1], "margins": margins,
              "mean_step": step, "median_grey": grey, "off_mean_step": off_step,
              "off_median_grey": off_grey, "regions_when_disabled": region_disabled,
              "shown_when_disabled": shown[2], "disabled_mean_step": disabled_step,
              "disabled_median_grey": disabled_grey, "unblurred_mean_step": plain_step}
    # With the switch or the whole blur off the margins are the flat
    # opaque background: no key reaches them, and the blurred stripes show through as lighter.
    ok = all(shown) and bool(region) and not region_off and not region_disabled \
        and step is not None \
        and plain_step > SHARP and step < SMOOTH \
        and off_step < 1 and grey > off_grey \
        and disabled_step < 1 and grey > disabled_grey \
        and (1.05 / (luminance(grey) + 0.05)) >= TEXT_CONTRAST
    text = (f"the tuna-osk layer commits a blur region ({len(region)} rectangles), the stripes "
            f"behind its keyless margins are blurred (mean step {round(step or 0, 2)} against "
            f"{round(plain_step or 0, 2)} unblurred), white text keeps {TEXT_CONTRAST}:1 (median "
            f"grey {grey}), and blur-keyboard false removes the region from the keyboard still "
            f"showing (shown {shown[1]}, opaque grey {off_grey}), as does disabling the blur live "
            f"(shown {shown[2]}, opaque grey {disabled_grey})")
    return ok, report, text


def covers(layer):
    """Whether a layer's blur region covers its whole surface. The
    rectangles of a Wayland region do not overlap."""
    _, _, width, height = layer["rect"]
    region = layer.get("blur_region") or []
    return sum((max(0, min(x + w, width) - max(x, 0)) * max(0, min(y + h, height) - max(y, 0)))
               for x, y, w, h in region) >= width * height


def dialog_sides(rect):
    """The outer eighths of a modal dialog's full-screen layer, half its
    height: clear of the bar above and of the card in the middle."""
    x, y, width, height = rect
    return [[x, y + height // 4, width // 8, height // 2],
            [x + width - width // 8, y + height // 4, width // 8, height // 2]]


def judge_dialog(on_meta, off_meta, on, off):
    """G-SHELL-BLUR-DIALOG: (passed, report, text) from the dialog and
    dialog-off layers and frames. The vignette dims the stripes in both, so
    the blurred ones are held to the sharp ones over the same rectangles,
    not to the undimmed SHARP. The card is where its own region remains
    with the backdrop's switch off."""
    layers = [[layer for layer in meta["layers"] if layer["namespace"] == "tuna-run-dialog"]
              for meta in (on_meta, off_meta)]
    shown = [len(found) == 1 for found in layers]
    full = [ok and covers(found[0]) for ok, found in zip(shown, layers)]
    sides = dialog_sides(layers[0][0]["rect"]) if shown[0] else []
    card = regions_of(off_meta, "tuna-run-dialog")
    clear = not any(cx < x + w and x < cx + cw and cy < y + h and y < cy + ch
                    for cx, cy, cw, ch in card for x, y, w, h in sides)
    step, _ = region_stats(on, sides)
    off_step, _ = region_stats(off, sides)
    _, grey = region_stats(on, card)
    report = {"shown": shown[0], "shown_when_off": shown[1],
              "regions": regions_of(on_meta, "tuna-run-dialog"), "regions_when_off": card,
              "covers_the_layer": full[0], "covers_the_layer_when_off": full[1],
              "sides": sides, "mean_step": step, "off_mean_step": off_step,
              "card_median_grey": grey}
    ok = all(shown) and full[0] and not full[1] and bool(card) and clear \
        and step is not None and off_step is not None \
        and off_step > SMOOTH and step < off_step / 8 \
        and grey is not None and (1.05 / (luminance(grey) + 0.05)) >= TEXT_CONTRAST
    text = (f"the run dialog's layer commits a blur region covering all of it ({full[0]}), the "
            f"dimmed stripes beside its card are blurred (mean step {round(step or 0, 2)} against "
            f"{round(off_step or 0, 2)} with blur-behind-dialogs false), white text keeps "
            f"{TEXT_CONTRAST}:1 on the card (median grey {grey}), and the switch leaves the dialog "
            f"showing ({shown[1]}) with its card's region alone ({len(card)} rectangles, covering "
            f"the layer {full[1]})")
    return ok, report, text


# The switcher list's own #2e2e33 (style.css), as greyscale.
SWITCHER_GREY = 46


# The screenshot UI's panel (crates/shell-gtk/src/screenshot_ui.rs PANEL_W,
# PANEL_H, PANEL_BOTTOM) and its side padding and corners (style.css).
SHOT_PANEL_W, SHOT_PANEL_H, SHOT_PANEL_BOTTOM = 329, 168, 59
SHOT_PADDING, SHOT_CORNER = 18, 32
# Half of SHARP: the selection's 50% shade may dim the stripes there.
SHOT_SHARP = SHARP / 2


def screenshot_strips(rect):
    """(inside, outside): the panel's left and right padding, which no
    glyph reaches, and as wide a strip beside each, all between its
    corners. region_stats insets them a few pixels more."""
    x, y, width, height = rect
    left = x + (width - SHOT_PANEL_W) // 2
    right = left + SHOT_PANEL_W
    top = y + height - SHOT_PANEL_BOTTOM - SHOT_PANEL_H + SHOT_CORNER
    tall = SHOT_PANEL_H - 2 * SHOT_CORNER
    # The border is one pixel wide.
    inside = [[left + 1, top, SHOT_PADDING, tall],
              [right - 1 - SHOT_PADDING, top, SHOT_PADDING, tall]]
    outside = [[left - SHOT_PADDING, top, SHOT_PADDING, tall],
               [right, top, SHOT_PADDING, tall]]
    return inside, outside


def judge_screenshot(on_meta, off_meta, on, off):
    """G-SHELL-BLUR-SCREENSHOT: (passed, report, text) from the screenshot
    and screenshot-off layers and frames. The UI paints the frozen screen in
    its own surface and GTK blurs that, so a region is only reported."""
    layers = [[layer for layer in meta["layers"] if layer["namespace"] == "tuna-screenshot-ui"]
              for meta in (on_meta, off_meta)]
    shown = [len(found) == 1 for found in layers]
    inside, outside = screenshot_strips(layers[0][0]["rect"]) if shown[0] else ([], [])
    step, grey = region_stats(on, inside)
    off_step, off_grey = region_stats(off, inside)
    beside_step, _ = region_stats(on, outside)
    report = {"shown": shown[0], "shown_when_off": shown[1], "strips": inside,
              "strips_beside": outside, "mean_step": step, "median_grey": grey,
              "off_mean_step": off_step, "off_median_grey": off_grey,
              "beside_mean_step": beside_step,
              "regions": regions_of(on_meta, "tuna-screenshot-ui"),
              "regions_when_off": regions_of(off_meta, "tuna-screenshot-ui")}
    ok = all(shown) and step is not None \
        and beside_step > SHOT_SHARP and step < SMOOTH \
        and off_step < 1 and grey > off_grey \
        and (1.05 / (luminance(grey) + 0.05)) >= TEXT_CONTRAST
    text = (f"the screenshot UI's panel blurs the frozen stripes behind it (mean step "
            f"{round(step or 0, 2)} in its side padding against {round(beside_step or 0, 2)} "
            f"beside it), white text keeps {TEXT_CONTRAST}:1 (median grey {grey}), and reopened "
            f"with blur-screenshot false it is opaque (shown {shown[1]}, mean step "
            f"{round(off_step or 0, 2)}, grey {off_grey})")
    return ok, report, text


# The increments of tests/blur-reference/x11-grid-client.py, and the columns
# and rows it starts with.
GRID_INCREMENT, GRID_START = (10, 20), (80, 20)


def resize_strips(rect):
    """(inside, outside) of the resize popup's pill: its side padding, 12px
    inside a 1px border that no glyph reaches (style.css), and as wide a
    strip of the window beside each. Only the middle rows, where the round
    ends stay within the 4px region_stats leaves out at each edge."""
    x, y, width, height = rect
    top = y + height // 2 - 10
    return ([[x + 1, top, 12, 20], [x + width - 13, top, 12, 20]],
            [[x - 16, top, 12, 20], [x + width + 4, top, 12, 20]])


def judge_resize(on_meta, off_meta, on, off):
    """G-SHELL-BLUR-RESIZE: (passed, report, text) from the resize and
    resize-off layers, popup states and frames. The popup is over the
    striped window, so its padding is held to the stripes beside it."""
    layers = [[layer for layer in meta["layers"] if layer["namespace"] == "tuna-resize-popup"]
              for meta in (on_meta, off_meta)]
    shown = [len(found) == 1 for found in layers]
    region = regions_of(on_meta, "tuna-resize-popup")
    region_off = regions_of(off_meta, "tuna-resize-popup")
    popup = on_meta.get("resize_popup") or {}
    size = (popup.get("columns", 0), popup.get("rows", 0))
    rect = layers[0][0]["rect"] if shown[0] else None
    inside, outside = resize_strips(rect) if rect else ([], [])
    counted = centred = False
    if popup and rect:
        x, y, width, height = popup["rect"]
        counted = size == (width // GRID_INCREMENT[0], height // GRID_INCREMENT[1]) \
            and size[0] > GRID_START[0] and size[1] > GRID_START[1]
        centred = abs(2 * rect[0] + rect[2] - 2 * x - width) <= 2 \
            and abs(2 * rect[1] + rect[3] - 2 * y - height) <= 2
    step, grey = region_stats(on, inside)
    beside_step, _ = region_stats(on, outside)
    off_step, off_grey = region_stats(off, inside)
    report = {"shown": shown[0], "shown_when_off": shown[1], "resize_popup": popup, "rect": rect,
              "counted": counted, "centred": centred, "regions": region,
              "regions_when_off": region_off, "strips": inside, "strips_beside": outside,
              "mean_step": step, "median_grey": grey, "beside_mean_step": beside_step,
              "off_mean_step": off_step, "off_median_grey": off_grey}
    ok = all(shown) and counted and centred and bool(region) and not region_off \
        and step is not None and beside_step > SHARP and step < SMOOTH \
        and off_step < 1 and grey > off_grey \
        and (1.05 / (luminance(grey) + 0.05)) >= TEXT_CONTRAST
    text = (f"resizing an X11 window with resize increments shows its size, {size[0]} by {size[1]}, "
            f"in the middle of it (counted {counted}, centred {centred}); the popup commits a blur "
            f"region ({len(region)} rectangles), the window's stripes behind it are blurred (mean "
            f"step {round(step or 0, 2)} against {round(beside_step or 0, 2)} beside it), white "
            f"text keeps {TEXT_CONTRAST}:1 (median grey {grey}), and blur-resize-popups false "
            f"removes the region from the popup still showing (shown {shown[1]}, opaque grey "
            f"{off_grey})")
    return ok, report, text


# How much lighter the live blur draws the bar's lowest rows beside a white
# window: at sigma 30 nearly half of the kernel reaches it, about 17 of 255
# through the bar's tint. And how far the static blur's may be from the same
# rows without the window.
STATIC_BLEED, STATIC_TOLERANCE = 8, 2


def judge_switcher(on_meta, off_meta, on, off):
    """G-SHELL-BLUR-SWITCHER: (passed, report, text) from the switcher and
    switcher-off layers and frames. The window images and the icons are in
    the list's middle, so its 12px side padding tells, between the corners."""
    layers = [{name: [layer for layer in meta["layers"] if layer["namespace"] == name]
               for name in ("tuna-shell-switcher", "tuna-shell-switcher-icons")}
              for meta in (on_meta, off_meta)]
    shown = [all(len(found) == 1 for found in each.values()) for each in layers]
    region = regions_of(on_meta, "tuna-shell-switcher")
    region_off = regions_of(off_meta, "tuna-shell-switcher")
    icons = [regions_of(meta, "tuna-shell-switcher-icons") for meta in (on_meta, off_meta)]
    inside, outside = [], []
    if region:
        left = min(x for x, _, _, _ in region)
        right = max(x + w for x, _, w, _ in region)
        top = min(y for _, y, _, _ in region)
        height = max(y + h for _, y, _, h in region) - top
        rows = (top + height // 4, 12, height // 2)
        inside = [[x, rows[0], rows[1], rows[2]] for x in (left + 1, right - 13)]
        outside = [[x, rows[0], rows[1], rows[2]] for x in (left - 36, right + 24)]
    step, grey = region_stats(on, inside)
    off_step, off_grey = region_stats(off, inside)
    beside_step, _ = region_stats(on, outside)
    report = {"shown": shown[0], "shown_when_off": shown[1], "regions": region,
              "regions_when_off": region_off, "icons_regions": icons, "strips": inside,
              "strips_beside": outside, "mean_step": step, "median_grey": grey,
              "off_mean_step": off_step, "off_median_grey": off_grey,
              "beside_mean_step": beside_step}
    ok = all(shown) and bool(region) and not region_off and icons == [[], []] \
        and step is not None and step < SMOOTH \
        and beside_step is not None and beside_step > SHARP \
        and off_step is not None and off_step < 1 and abs(off_grey - SWITCHER_GREY) <= 3 \
        and grey is not None and grey - off_grey >= 8 \
        and (1.05 / (luminance(grey) + 0.05)) >= TEXT_CONTRAST
    text = (f"the window switcher's list commits a blur region ({len(region)} rectangles) and its "
            f"icons' surface none ({icons == [[], []]}), the stripes behind the list are blurred "
            f"(mean step {round(step or 0, 2)} against {round(beside_step or 0, 2)} beside it), "
            f"white text keeps {TEXT_CONTRAST}:1 (median grey {grey}), and blur-switchers false "
            f"removes the region and leaves the list showing ({shown[1]}), opaque (grey {off_grey})")
    return ok, report, text


def judge_static(metas, images, columns):
    """G-SHELL-BLUR-STATIC: (passed, report, text) from the static-plain,
    live-plain, live-window and static-window layers and frames, over the
    bar's glyph-free columns."""
    names = ("static-plain", "live-plain", "live-window", "static-window")
    windowed = (False, False, True, True)
    bars = [panel_of(meta) or {} for meta in metas]
    sources = [bar.get("blur_source") for bar in bars]
    if not all(bar.get("rect") for bar in bars):
        return False, {"sources": sources}, "the bar is missing from a capture"
    width, height = bars[0]["rect"][2:]
    blurred = all(bar.get("blur_region") == [[0, 0, width, height]] for bar in bars)
    lowest = range(height - 6, height - 2)
    greys = [sum(image.getpixel((x, y)) for x in columns for y in lowest)
             / (len(columns) * len(lowest)) if columns else 0 for image in images]
    steps = [mean_step(image, columns, range(2, height - 2)) for image in images]
    # Below the bar: the white window, or the wallpaper's sharp stripes.
    below = [region_stats(image, [[0, height, width, 40]]) for image in images]
    there = [step < 1 and grey >= 250 if window else step > SHARP
             for (step, grey), window in zip(below, windowed)]
    static_plain, live_plain, live, static = greys
    report = {"sources": dict(zip(names, sources)), "regions": blurred,
              "lowest_rows_mean": dict(zip(names, greys)), "mean_steps": dict(zip(names, steps)),
              "scene_as_expected": dict(zip(names, there)), "columns": len(columns)}
    ok = len(columns) >= 200 and blurred and all(there) \
        and sources == ["static", "live", "live", "static"] \
        and all(step is not None and step < SMOOTH for step in steps) \
        and all(grey > BLACK for grey in greys) \
        and live - live_plain >= STATIC_BLEED and live - static >= STATIC_BLEED \
        and abs(static - static_plain) <= STATIC_TOLERANCE
    text = (f"beside a white window the live blur lightens the bar's lowest rows from "
            f"{round(live_plain, 1)} to {round(live, 1)}, while the static one keeps them at "
            f"{round(static, 1)} ({round(static_plain, 1)} without the window), its stripes smooth "
            f"(mean step {round(steps[3] or 0, 2)}); the state names their sources {sources}")
    return ok, report, text


def judge_power_saver(saver_meta, key_off_meta, over_meta, saver, key_off, over, columns):
    """G-SHELL-BLUR-POWER-SAVER: (passed, report, text) from the power-saver,
    power-saver-key-off and power-saver-over layers and frames, over the
    bar's glyph-free `columns` of the balanced captures. The bar shows an icon
    for the profile, which moves its neighbours: a few columns it now covers
    are left out, and a bar not opaque would lose nearly all of them."""
    bars = [panel_of(meta) or {} for meta in (saver_meta, key_off_meta, over_meta)]
    regions = [bar.get("blur_region") for bar in bars]
    layers = sorted(layer["namespace"] for layer in saver_meta["layers"]
                    if layer.get("blur_region") is not None)
    shown = all(bar.get("rect") for bar in bars)
    width, height = bars[0]["rect"][2:] if shown else (0, 0)
    box = [[0, 0, width, height]]
    dark = set(blank_columns([saver], height)) if shown else set()
    clear = [x for x in columns if x in dark]
    rows = range(2, height - 2)
    brightest = max((saver.getpixel((x, y)) for x in clear for y in rows), default=None)
    steps = [mean_step(image, clear, rows) for image in (key_off, over)]
    lightest = [max((image.getpixel((x, y)) for x in clear for y in rows), default=0)
                for image in (key_off, over)]
    report = {"layers_with_a_region": layers, "popup_regions": regions_of(saver_meta),
              "panel_blur_regions": regions, "columns": len(columns),
              "opaque_columns": len(clear), "brightest": brightest, "mean_steps": steps,
              "brightest_when_back": lightest}
    ok = shown and not layers and not report["popup_regions"] \
        and len(clear) >= 200 and len(clear) >= 0.8 * len(columns) \
        and brightest is not None and brightest <= BLACK \
        and regions[1] == box and regions[2] == box \
        and all(step is not None and step < SMOOTH for step in steps) \
        and all(value > BLACK for value in lightest)
    text = (f"in the Power Saver profile no shell surface keeps a blur region ({layers}) and the bar "
            f"is opaque black (brightest {brightest} over {len(clear)} of {len(columns)} glyph-free "
            f"columns); blur-my-shell power-saver false brings its {width}x{height} region back in "
            f"that profile ({regions[1]}, mean step {round(steps[0] or 0, 2)}), and so does the "
            f"balanced profile with the key on ({regions[2]}, mean step {round(steps[1] or 0, 2)})")
    return ok, report, text


# GNOME 51's lock-screen brightness (tuna_wallpaper::LOCK_BRIGHTNESS), the
# lockscreen pipeline's in run-shell.sh, and how far a brightness measured
# from the captures may be from either.
LOCK_BRIGHTNESS = 0.65
LOCK_PIPELINE_BRIGHTNESS = 0.3
LOCK_TOLERANCE = 0.04


def judge_lock(on_meta, pipeline_meta, off_meta, on, pipeline, off, plain):
    """G-SHELL-BLUR-LOCK: (passed, report, text) from the lock,
    lock-pipeline and lock-off states and frames and an unblurred frame of
    the same wallpaper. It reads the side margins, clear of the clock, and
    measures each brightness against the wallpaper's own mean: the flat
    colour drawn without a picture would keep the ratio between captures."""
    metas = (on_meta, pipeline_meta, off_meta)
    locked = [meta.get("locked") is True for meta in metas]
    blurs = [meta.get("lock_blur") for meta in metas]
    margins = dialog_sides([0, 0, plain.width, plain.height])
    stats = [region_stats(image, margins) for image in (on, pipeline, off)]
    steps = [step for step, _ in stats]
    greys = [grey for _, grey in stats]
    samples = [plain.getpixel((col, row)) for x, y, w, h in margins
               for row in range(y + 4, y + h - 4) for col in range(x + 4, x + w - 4)]
    mean = sum(samples) / len(samples)
    plain_step, _ = region_stats(plain, margins)
    measured = [grey / mean if mean else 0 for grey in greys]
    expected = (LOCK_BRIGHTNESS, LOCK_PIPELINE_BRIGHTNESS, LOCK_BRIGHTNESS)
    report = {"locked": locked, "lock_blur": blurs, "margins": margins, "mean_steps": steps,
              "median_greys": greys, "brightness": measured, "unblurred_mean": mean,
              "unblurred_mean_step": plain_step}
    # Dimmed alone the stripes would step by 0.3 of 255, far over SMOOTH.
    ok = all(locked) and blurs[0] is None and blurs[1] is not None and blurs[2] is None \
        and plain_step > SHARP and all(step < SMOOTH for step in steps) \
        and all(abs(got - want) <= LOCK_TOLERANCE for got, want in zip(measured, expected)) \
        and abs(greys[2] - greys[0]) <= 2
    text = (f"locked without pipelines the wallpaper is GNOME's, blurred (mean step "
            f"{round(steps[0], 2)} against {round(plain_step, 2)} unblurred) at brightness "
            f"{round(measured[0], 3)}; a lockscreen pipeline set while locked draws it at "
            f"{round(measured[1], 3)} (mean step {round(steps[1], 2)}, state {blurs[1]}), and "
            f"lockscreen blur false at {round(measured[2], 3)} again (mean step "
            f"{round(steps[2], 2)}; locked {locked})")
    return ok, report, text


def judge_lock_effects(before_meta, effects_meta, after_meta, before, tinted, after):
    """G-SHELL-BLUR-LOCK-EFFECTS: (passed, report, text) from the
    lock-pipeline, lock-effects and lock-effects-off states and RGB frames.
    The pipeline's red colour effect, set while locked, would take the
    margins past GNOME's brightness; it is capped there."""
    metas = (before_meta, effects_meta, after_meta)
    locked = [meta.get("locked") is True for meta in metas]
    states = [meta.get("lock_effects") for meta in metas]
    margins = dialog_sides([0, 0, tinted.width, tinted.height])
    images = (before, tinted, after)
    medians = [median_rgb(image, margins) for image in images]
    brightest = max(max(tinted.getpixel((col, row))) for x, y, w, h in margins
                    for row in range(y + 4, y + h - 4) for col in range(x + 4, x + w - 4))
    cap = round(LOCK_BRIGHTNESS * 255)
    step, _ = region_stats(tinted.convert("L"), margins)
    report = {"locked": locked, "lock_effects": states, "median_rgb": medians,
              "brightest": brightest, "cap": cap, "mean_step": step}
    plain, (red, green, blue), again = medians
    ok = all(locked) and states[0] is None and states[1] is not None and states[2] is None \
        and max(plain) - min(plain) <= 4 \
        and red - max(green, blue) >= 100 \
        and brightest <= cap \
        and step < SMOOTH \
        and all(abs(got - want) <= 2 for got, want in zip(again, plain))
    text = (f"a red colour effect set on the lockscreen pipeline while locked tints the lock "
            f"background from median RGB {plain} to {medians[1]} (mean step {round(step, 2)}), "
            f"no channel over GNOME's {cap} (brightest {brightest}), and removing it brings "
            f"back {again} (state {states[1]}; locked {locked})")
    return ok, report, text


# The overview's search entry with GNOME's own #404045, as greyscale, and
# the light style's #222226 text.
ENTRY_GREY, DARK_TEXT_GREY = 65, 34


def judge_overview_style(metas, images):
    """G-SHELL-BLUR-OVERVIEW-STYLE: (passed, report, text) from the
    overview-style-light, -dark and -off layers and frames. The median grey
    of the search entry's surface is its fill: its text is a few pixels."""
    found = [[layer for layer in meta["layers"] if layer["namespace"] == "tuna-shell-overview"]
             for meta in metas]
    if not all(len(layers) == 1 for layers in found):
        return False, {"shown": [len(layers) for layers in found]}, \
            "the overview's search entry is missing from a capture"
    greys = [region_stats(image, [layers[0]["rect"]])[1] for layers, image in zip(found, images)]
    if None in greys:
        return False, {"median_grey": greys}, "the overview's search entry has no pixels"
    light, dark, off = greys
    white_on_dark = 1.05 / (luminance(dark) + 0.05)
    dark_on_light = (luminance(light) + 0.05) / (luminance(DARK_TEXT_GREY) + 0.05)
    report = {"median_grey": dict(zip(("light", "dark", "off"), greys)),
              "white_on_dark": white_on_dark, "dark_on_light": dark_on_light}
    ok = light - dark >= 64 and abs(off - ENTRY_GREY) <= 3 \
        and white_on_dark >= TEXT_CONTRAST and dark_on_light >= TEXT_CONTRAST
    text = (f"in the open overview style-components 0 draws the search entry light (median grey "
            f"{light}, dark text at {round(dark_on_light, 1)}:1) and 1 dark ({dark}, white text at "
            f"{round(white_on_dark, 1)}:1), and override-overview-component-style false restores "
            f"GNOME's opaque #404045 ({off})")
    return ok, report, text


def main():
    out = Path(sys.argv[1])
    meta = {step: json.loads((out / f"shell-{step}.json").read_text()) for step in STEPS}
    image = {step: Image.open(out / f"shell-{step}.png").convert("L") for step in STEPS}
    # G-SHELL-BLUR-DASH reads the dash without Blur my Shell's component style.
    meta["overview-style-off"] = json.loads((out / "shell-overview-style-off.json").read_text())
    log = (out / "shell-compositor.log").read_bytes()
    offset = int((out / "shell-off.offset").read_text())
    before = log[:offset].decode(errors="replace")
    report = {"steps": {}}
    panel = panel_of(meta["off"])
    if panel is None:
        sys.exit("tuna-shell-blur: no GTK top bar in the off capture")
    x, y, width, height = panel["rect"]
    box = [[0, 0, width, height]]
    columns = blank_columns([image[s] for s in ("off", "near", "off-again")], height)
    rows = range(2, height - 2)
    for step in STEPS:
        bar = panel_of(meta[step]) or {}
        report["steps"][step] = {
            "panel_rect": bar.get("rect"),
            "panel_blur_region": bar.get("blur_region"),
            "layers_with_a_region": sorted(layer["namespace"] for layer in meta[step]["layers"]
                                           if layer.get("blur_region") is not None),
            "bar_mean_step": mean_step(image[step], columns, rows),
            "bar_brightest": max(image[step].getpixel((c, r)) for c in columns for r in rows)
            if columns else None,
            "bar_mean": sum(image[step].getpixel((c, r)) for c in columns for r in rows)
            / (len(columns) * len(rows)) if columns else None,
        }
    steps = report["steps"]
    report["blank_bar_columns"] = len(columns)
    report["set_blur_region_before_enabling"] = before.count("set_blur_region(")
    report["get_background_effect_before_enabling"] = before.count("get_background_effect(")
    report["wallpaper_mean_step_below_bar"] = mean_step(
        image["on"], list(range(0, image["on"].width - 1)), range(height + 100, height + 140))
    report["shell_blur_states"] = (out / "shell-blur-states.txt").read_text().splitlines() \
        if (out / "shell-blur-states.txt").exists() else []
    lines, failed = [], False

    def verdict(gate, ok, text):
        nonlocal failed
        failed |= not ok
        lines.append(f"{gate} {'pass' if ok else 'fail'} {text}")

    def opaque(step):
        s = steps[step]
        return s["panel_blur_region"] is None and s["bar_brightest"] is not None \
            and s["bar_brightest"] <= BLACK

    enough = len(columns) >= 200 and (x, y) == (0, 0)
    off_ok = enough and opaque("off") and not steps["off"]["layers_with_a_region"] \
        and not steps["off-overview"]["layers_with_a_region"] \
        and report["set_blur_region_before_enabling"] == 0
    verdict("G-SHELL-BLUR-OFF", off_ok,
            "with org.tuna.shell.blur unset (GNOME 51's default) no shell surface commits a "
            "blur region, the overview open or closed, the shell sent set_blur_region "
            f"{report['set_blur_region_before_enabling']} "
            f"times (GTK made {report['get_background_effect_before_enabling']} effect objects) "
            f"and the bar is opaque black (brightest {steps['off']['bar_brightest']} over "
            f"{len(columns)} glyph-free columns)")
    on = steps["on"]
    sharp = report["wallpaper_mean_step_below_bar"]
    panel_ok = enough and on["panel_blur_region"] == box and on["bar_mean_step"] is not None \
        and on["bar_mean_step"] < SMOOTH and sharp is not None and sharp > SHARP \
        and on["bar_brightest"] > BLACK
    verdict("G-SHELL-BLUR-PANEL", panel_ok,
            f"enabled live, the bar commits its whole {width}x{height} box as its blur region "
            f"({on['panel_blur_region']}) and the one-pixel stripes behind it are blurred: mean "
            f"step {round(on['bar_mean_step'] or 0, 2)} in the bar against "
            f"{round(sharp or 0, 2)} in the wallpaper below it, translucent (mean "
            f"{round(on['bar_mean'] or 0, 1)})")
    def dash_of(step):
        return next((layer for layer in meta[step]["layers"]
                     if layer["namespace"] == "tuna-shell-dash"), {})

    styled = dash_of("overview")
    dash = dash_of("overview-style-off")
    region = dash.get("blur_region") or []
    report["dash"] = {"rect": dash.get("rect"), "blur_region": region,
                      "styled_blur_region": styled.get("blur_region")}
    rows_of = sorted({r[1] for r in region})
    widths = {row: sum(r[2] for r in region if r[1] == row) for row in rows_of}
    inside = bool(region) and all(
        r[0] >= 0 and r[1] >= 0 and r[0] + r[2] <= dash["rect"][2] and r[1] + r[3] <= dash["rect"][3]
        for r in region)
    # Rounded: the first row is inset from the widest one at both ends.
    rounded = bool(widths) and widths[rows_of[0]] < max(widths.values())
    dash_ok = inside and rounded and bool(styled) and styled.get("blur_region") is None \
        and all(panel_of(meta[step])["blur_region"] is None for step in ("overview", "overview-style-off"))
    verdict("G-SHELL-BLUR-DASH", dash_ok,
            f"in the overview the bar commits no region (GNOME's see-through bar); the dash commits "
            f"none with Blur my Shell's component style, over the blurred backdrop, and without the "
            f"style its rounded background box ({len(region)} rectangles inside its "
            f"{dash.get('rect')} surface, top row {widths.get(rows_of[0]) if rows_of else None} "
            f"px wide against {max(widths.values()) if widths else None})")
    again = steps["on-again"]
    near_ok = enough and opaque("near") and again["panel_blur_region"] == box \
        and again["bar_mean_step"] is not None and again["bar_mean_step"] < SMOOTH
    verdict("G-SHELL-BLUR-NEAR", near_ok,
            "a maximized window reaching the bar turns it opaque (no region, brightest "
            f"{steps['near']['bar_brightest']}), and once the window is gone the bar commits "
            f"its box again ({again['panel_blur_region']}, mean step "
            f"{round(again['bar_mean_step'] or 0, 2)})")
    live_ok = enough and opaque("off-again") and not steps["off-again"]["layers_with_a_region"]
    verdict("G-SHELL-BLUR-LIVE", live_ok,
            "disabled live, the bar drops its region and turns opaque again (brightest "
            f"{steps['off-again']['bar_brightest']}) without a restart")
    extra_meta = {step: json.loads((out / f"shell-{step}.json").read_text()) for step in EXTRA}
    extra_img = {step: Image.open(out / f"shell-{step}.png").convert("L") for step in EXTRA}
    menu = regions_of(extra_meta["datemenu"])
    menu_step, menu_grey = region_stats(extra_img["datemenu"], menu, median=True)
    menu_plain, _ = region_stats(extra_img["on-again"], menu, median=True)
    banner = regions_of(extra_meta["banner"], "tuna-shell-banners")
    banner_step, banner_grey = region_stats(extra_img["banner"], banner, median=True)
    plain_step, _ = region_stats(extra_img["on-again"], banner, median=True)
    off_step, _ = region_stats(extra_img["banner-off"], banner, median=True)
    report["datemenu"] = {"regions": menu, "median_step": menu_step,
                        "unblurred_median_step": menu_plain, "median_grey": menu_grey}
    report["banner"] = {"regions": banner, "median_step": banner_step, "median_grey": banner_grey,
                        "unblurred_median_step": plain_step, "off_median_step": off_step,
                        "regions_when_off": regions_of(extra_meta["banner-off"], "tuna-shell-banners")}
    menu_ok = bool(menu) and menu_step is not None and menu_plain is not None \
        and menu_step < menu_plain / 2 \
        and menu_grey is not None \
        and (1.05 / (luminance(menu_grey) + 0.05)) >= TEXT_CONTRAST
    verdict("G-SHELL-BLUR-MENU", menu_ok,
            f"the date menu's popup commits a blur region ({len(menu)} rectangles), the stripes "
            f"behind it are blurred (median step {round(menu_step or 0, 2)} against {round(menu_plain or 0, 2)} unblurred) and white text keeps "
            f"{TEXT_CONTRAST}:1 on it (median grey {menu_grey})")
    banner_ok = bool(banner) and not report["banner"]["regions_when_off"] \
        and banner_step is not None and plain_step is not None and banner_step < plain_step / 2 \
        and banner_grey is not None \
        and (1.05 / (luminance(banner_grey) + 0.05)) >= TEXT_CONTRAST
    verdict("G-SHELL-BLUR-BANNER", banner_ok,
            f"a notification's banner makes tuna-shell-banners commit a blur region "
            f"({len(banner)} rectangles), the stripes behind it are smoothed (median step "
            f"{round(banner_step or 0, 2)} against {round(plain_step or 0, 2)} in the "
            f"unblurred on-again capture), white text keeps {TEXT_CONTRAST}:1 (median grey "
            f"{banner_grey}) and the switch removes the region")
    panel_style = panel_of(extra_meta["parts"])
    panel_rgb = median_rgb(
        Image.open(out / "shell-parts.png").convert("RGB"),
        [[column, 4, 1, panel_style["rect"][3] - 8] for column in columns],
        inset=0,
    ) if panel_style and columns else None
    part_popups = [popup for layer in extra_meta["parts-menu"]["layers"]
                   for popup in layer.get("popups", []) if popup.get("blur_region")]
    popup_rects = [
        [popup["origin"][0] + x, popup["origin"][1] + y, width, height]
        for popup in part_popups
        for x, y, width, height in popup["blur_region"]
    ]
    popup_rgb = median_rgb(
        Image.open(out / "shell-parts-menu.png").convert("RGB"), popup_rects
    )
    report["part_styles"] = {
        "panel_median_rgb": panel_rgb,
        "popup_median_rgb": popup_rgb,
    }
    parts_ok = len(columns) >= 200 and len(part_popups) == 1 \
        and part_styles_ok(panel_rgb, popup_rgb)
    verdict("G-SHELL-BLUR-PART-STYLES", parts_ok,
            f"the panel's own pipeline renders red (median RGB {panel_rgb}) while its date-menu "
            f"popup's distinct pipeline renders green (median RGB {popup_rgb})")
    dialog_ok, report["dialog"], dialog_text = judge_dialog(
        extra_meta["dialog"], extra_meta["dialog-off"],
        extra_img["dialog"], extra_img["dialog-off"])
    verdict("G-SHELL-BLUR-DIALOG", dialog_ok, dialog_text)
    shot_ok, report["screenshot"], shot_text = judge_screenshot(
        extra_meta["screenshot"], extra_meta["screenshot-off"],
        extra_img["screenshot"], extra_img["screenshot-off"])
    verdict("G-SHELL-BLUR-SCREENSHOT", shot_ok, shot_text)
    resize_ok, report["resize"], resize_text = judge_resize(
        extra_meta["resize"], extra_meta["resize-off"],
        extra_img["resize"], extra_img["resize-off"])
    verdict("G-SHELL-BLUR-RESIZE", resize_ok, resize_text)
    switcher_ok, report["switcher"], switcher_text = judge_switcher(
        extra_meta["switcher"], extra_meta["switcher-off"],
        extra_img["switcher"], extra_img["switcher-off"])
    verdict("G-SHELL-BLUR-SWITCHER", switcher_ok, switcher_text)
    static_steps = ("static-plain", "live-plain", "live-window", "static-window")
    static_ok, report["static"], static_text = judge_static(
        [extra_meta[step] for step in static_steps],
        [extra_img[step] for step in static_steps], columns)
    verdict("G-SHELL-BLUR-STATIC", static_ok, static_text)
    saver_ok, report["power_saver"], saver_text = judge_power_saver(
        extra_meta["power-saver"], extra_meta["power-saver-key-off"],
        extra_meta["power-saver-over"], extra_img["power-saver"],
        extra_img["power-saver-key-off"], extra_img["power-saver-over"], columns)
    verdict("G-SHELL-BLUR-POWER-SAVER", saver_ok, saver_text)
    osk_ok, report["osk"], osk_text = judge_osk(
        extra_meta["osk"], extra_meta["osk-off"], extra_meta["osk-disabled"],
        extra_img["osk"], extra_img["osk-off"], extra_img["osk-disabled"],
        extra_img["on-again"])
    verdict("G-SHELL-BLUR-OSK", osk_ok, osk_text)
    style_steps = ("overview-style-light", "overview-style-dark", "overview-style-off")
    style_ok, report["overview_style"], style_text = judge_overview_style(
        [extra_meta[step] for step in style_steps], [extra_img[step] for step in style_steps])
    verdict("G-SHELL-BLUR-OVERVIEW-STYLE", style_ok, style_text)
    lock_ok, report["lock"], lock_text = judge_lock(
        extra_meta["lock"], extra_meta["lock-pipeline"], extra_meta["lock-off"],
        extra_img["lock"], extra_img["lock-pipeline"], extra_img["lock-off"],
        extra_img["on-again"])
    verdict("G-SHELL-BLUR-LOCK", lock_ok, lock_text)
    effect_steps = ("lock-pipeline", "lock-effects", "lock-effects-off")
    effects_ok, report["lock_effects"], effects_text = judge_lock_effects(
        *[extra_meta[step] for step in effect_steps],
        *[Image.open(out / f"shell-{step}.png").convert("RGB") for step in effect_steps])
    verdict("G-SHELL-BLUR-LOCK-EFFECTS", effects_ok, effects_text)
    (out / "shell-report.json").write_text(json.dumps(report, indent=1) + "\n")
    with open(out / "assertions.txt", "a") as assertions:
        assertions.write("\n".join(lines) + "\n")
    print("\n".join(lines))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
