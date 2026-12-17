#!/usr/bin/python3
"""Judge Tuna's opt-in shell blur captures (tests/blur-reference/run-shell.sh).

Usage: tuna-shell-blur.py OUT

OUT holds shell-<step>.png and shell-<step>.json for the steps off,
off-overview, on, overview, near, on-again and off-again (run-shell.sh),
shell-compositor.log (with the shell's
WAYLAND_DEBUG=client requests) and shell-off.offset (its size when the
key was set). The wallpaper is one-pixel black and white columns at scale
1, so a bar pixel shows whether the blur covers it: unblurred, neighbours
differ by the stripes' full step through the bar's tint; blurred, they
average out.

Appends to OUT/assertions.txt and writes OUT/shell-report.json:
  G-SHELL-BLUR-OFF    with the key unset (GNOME 51's default) the shell
                      sends no blur region at all, the overview's surfaces
                      included, and the bar is opaque
  G-SHELL-BLUR-PANEL  enabled live, the bar commits its whole box as the
                      region and the stripes behind it are blurred
  G-SHELL-BLUR-DASH   in the overview the bar drops its region (GNOME's
                      see-through bar) and the dash commits its rounded
                      background box
  G-SHELL-BLUR-NEAR   a maximized window turns the bar opaque (no region),
                      and closing it brings the blur back
  G-SHELL-BLUR-LIVE   disabled live, the region goes and the bar is opaque
  G-SHELL-BLUR-BANNER a notification banner commits a region and the
                      stripes behind it are smoothed; Blur my Shell's
                      popup blur-notifications off drops it
  G-SHELL-BLUR-DATE-MENU  the date menu, a popup of the bar, commits one
  G-SHELL-BLUR-DIALOG-BACKDROP  a modal dialog blurs its whole dimmed
                      backdrop; blur-behind-dialogs off leaves its card
  G-SHELL-BLUR-SCREENSHOT  the screenshot UI's panel commits its rounded
                      box, square with screenshot-corner-radius 0
  G-SHELL-BLUR-LOCK   the lock screen keeps GNOME 51's sigma 20 and
                      brightness 0.65 until Blur my Shell's lockscreen
                      pipeline is set, and again with its blur off
  G-SHELL-BLUR-COMPONENTS  style-components 0 (light) draws the
                      overview's search entry lighter than 1 (dark)
  G-SHELL-BLUR-STATIC Blur my Shell's static-blur (on for the bar and the
                      dock by default): a solid white window under the dock
                      does not show through it (the dock matches the
                      blurred wallpaper of static-empty) but does once
                      static-blur is off; while repainting, no new blurred
                      copy is made and no live blur pass is drawn
Exits nonzero when a gate fails.
"""
import json
import sys
from pathlib import Path

from PIL import Image

STEPS = ("off", "off-overview", "on", "overview", "near", "on-again", "off-again")
POPUP_STEPS = ("banner", "banner-off", "date-menu", "dialog", "dialog-behind-off", "screenshot",
               "screenshot-square", "lock-default", "lock-pipeline", "lock-off",
               "components-light", "components-dark")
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


def layer(meta, namespace):
    return next((entry for entry in meta["layers"] if entry["namespace"] == namespace), None)


def area(entry):
    return sum(r[2] * r[3] for r in (entry or {}).get("blur_region") or [])


def rounded(region):
    """The first row of a region is narrower than its widest one."""
    rows = sorted({r[1] for r in region or []})
    widths = {row: sum(r[2] for r in region if r[1] == row) for row in rows}
    return bool(widths) and widths[rows[0]] < max(widths.values())


def median_step(image, entry, inset):
    """Median step between horizontal neighbours inside a layer's blur
    region (global pixels), `inset` px in from each rectangle's edges."""
    x0, y0 = entry["rect"][0], entry["rect"][1]
    steps = []
    for rx, ry, rw, rh in entry.get("blur_region") or []:
        for y in range(y0 + ry + inset, y0 + ry + rh - inset, 2):
            for x in range(x0 + rx + inset, x0 + rx + rw - inset - 1):
                if 0 <= x < image.width - 1 and 0 <= y < image.height:
                    steps.append(abs(image.getpixel((x + 1, y)) - image.getpixel((x, y))))
    steps.sort()
    return steps[len(steps) // 2] if steps else None


def popup_gates(out, verdict, report):
    """The pop-ups' gates (#1946)."""
    meta = {step: json.loads((out / f"shell-{step}.json").read_text()) for step in POPUP_STEPS}
    image = {step: Image.open(out / f"shell-{step}.png").convert("L") for step in POPUP_STEPS}
    banner = layer(meta["banner"], "tuna-shell-banners") or {}
    banner_off = layer(meta["banner-off"], "tuna-shell-banners") or {}
    step = median_step(image["banner"], banner, 16) if banner.get("blur_region") else None
    report["banner"] = {"rect": banner.get("rect"), "blur_region": banner.get("blur_region"),
                        "median_step": step, "off_blur_region": banner_off.get("blur_region")}
    verdict("G-SHELL-BLUR-BANNER",
            bool(banner.get("blur_region")) and step is not None and step < SMOOTH
            and bool(banner_off) and banner_off.get("blur_region") is None,
            f"the banner commits {len(banner.get('blur_region') or [])} rectangles inside its "
            f"{banner.get('rect')} surface and the stripes behind are smoothed (median step "
            f"{step}); with blur-notifications off it commits none "
            f"({banner_off.get('blur_region')})")
    menus = [entry for entry in meta["date-menu"]["layers"]
             if entry.get("parent") == "tuna-panel" and entry.get("blur_region")]
    report["date_menu"] = menus
    verdict("G-SHELL-BLUR-DATE-MENU", len(menus) >= 1 and all(rounded(m["blur_region"]) for m in menus),
            f"the date menu, a popup of the bar listed in layers[], commits its rounded box "
            f"({[(m['rect'], len(m['blur_region'])) for m in menus]})")
    run = layer(meta["dialog"], "tuna-run-dialog") or {}
    run_off = layer(meta["dialog-behind-off"], "tuna-run-dialog") or {}
    whole = run.get("rect", [0, 0, 0, 0])[2] * run.get("rect", [0, 0, 0, 0])[3]
    report["dialog"] = {"rect": run.get("rect"), "area": area(run), "off_area": area(run_off)}
    verdict("G-SHELL-BLUR-DIALOG-BACKDROP",
            whole > 0 and area(run) == whole and 0 < area(run_off) < whole,
            f"the run dialog blurs its whole dimmed backdrop ({area(run)} of {whole} px), and "
            f"with blur-behind-dialogs off only its card ({area(run_off)} px)")
    shot = next((e for e in meta["screenshot"]["layers"]
                 if e["namespace"] == "tuna-screenshot-ui" and e.get("blur_region")), {})
    square = next((e for e in meta["screenshot-square"]["layers"]
                   if e["namespace"] == "tuna-screenshot-ui" and e.get("blur_region")), {})
    report["screenshot"] = {"blur_region": shot.get("blur_region"),
                            "square_blur_region": square.get("blur_region")}
    verdict("G-SHELL-BLUR-SCREENSHOT",
            rounded(shot.get("blur_region")) and len(square.get("blur_region") or []) == 1,
            f"the screenshot panel commits its rounded box ({len(shot.get('blur_region') or [])} "
            f"rectangles), one rectangle with screenshot-corner-radius 0 "
            f"({square.get('blur_region')})")
    looks = {s: meta[s].get("lock_blur") or {} for s in ("lock-default", "lock-pipeline", "lock-off")}
    report["lock_blur"] = looks

    def look(s):
        return (looks[s].get("sigma"), round(looks[s].get("brightness") or 0, 3))
    verdict("G-SHELL-BLUR-LOCK",
            look("lock-default") == (20, 0.65) and look("lock-pipeline") == (25, 0.5)
            and look("lock-off") == (20, 0.65),
            f"the lock screen's blur is GNOME 51's {look('lock-default')} by default, the "
            f"lockscreen pipeline's {look('lock-pipeline')} once set (radius 50, brightness "
            f"0.5), and GNOME's {look('lock-off')} with its blur off")
    search = layer(meta["components-light"], "tuna-overview-search") or {}
    lighter = darker = 0
    if search:
        x, y, w, h = search["rect"]
        for py in range(y, min(y + h, 200), 2):
            for px in range(x, x + w, 2):
                a = image["components-light"].getpixel((px, py))
                b = image["components-dark"].getpixel((px, py))
                lighter += a - b > 60
                darker += b - a > 60
    report["components"] = {"search_rect": search.get("rect"), "lighter": lighter, "darker": darker}
    verdict("G-SHELL-BLUR-COMPONENTS", lighter >= 500 and darker < lighter // 10,
            f"style-components light draws the overview's search entry lighter than dark "
            f"({lighter} sampled pixels lighter by 60, {darker} darker)")


STATIC_STEPS = ("static-empty", "static", "static-later", "dynamic")
# The dock's backdrop over the white window: static within this of the
# wallpaper-only frame, live at least this much brighter.
STATIC_SAME = 12
STATIC_SHOWS = 30


def median(values):
    values = sorted(values)
    return values[len(values) // 2] if values else None


def static_gate(out, height, columns, rows):
    """G-SHELL-BLUR-STATIC from the static-* and dynamic captures."""
    meta = {s: json.loads((out / f"shell-{s}.json").read_text()) for s in STATIC_STEPS}
    image = {s: Image.open(out / f"shell-{s}.png").convert("L") for s in STATIC_STEPS}
    dash = next((layer for layer in meta["static"]["layers"]
                 if layer["namespace"] == "tuna-shell-dash"), {})
    region = dash.get("blur_region") or []
    rect = dash.get("rect")
    report = {"dock_rect": rect, "dock_region_rects": len(region)}
    if not rect or not region:
        report["verdict"] = "no dock with a blur region over the white window"
        return False, report
    x0, y0 = rect[0], rect[1]
    # The dock's region, away from its rounded corners: the median keeps
    # its few icons out.
    pixels = [(x0 + r[0] + dx, y0 + r[1] + dy) for r in region if r[2] > 64
              for dy in range(2, r[3] - 2, 3) for dx in range(16, r[2] - 16, 3)]
    dock = {s: median([image[s].getpixel(p) for p in pixels]) for s in STATIC_STEPS}
    # The bar's lowest rows: the live blur reads the window below them.
    low = range(max(2, height - 6), height - 2)
    bar = {s: sum(image[s].getpixel((c, r)) for c in columns for r in low)
           / (len(columns) * len(low)) if columns else None for s in STATIC_STEPS}
    flags = {s: {layer["namespace"]: layer.get("blur_static") for layer in meta[s]["layers"]
                 if layer.get("blur_region") is not None} for s in STATIC_STEPS}
    counters = {s: meta[s].get("static_blur") or {} for s in STATIC_STEPS}
    white = any(w.get("app_id") == "org.tuna.BlurProbe.White" for w in meta["static"]["windows"])
    report.update({"dock_median": dock, "bar_low_rows_mean": bar, "blur_static": flags,
                   "counters": counters, "white_window": white})
    before, after = counters["static"], counters["static-later"]
    flags_ok = all(flags[s].get(ns) is True for s in STATIC_STEPS[:3]
                   for ns in ("tuna-panel", "tuna-shell-dash")) \
        and all(flags["dynamic"].get(ns) is False for ns in ("tuna-panel", "tuna-shell-dash"))
    hidden = None not in (dock["static"], dock["static-empty"]) \
        and abs(dock["static"] - dock["static-empty"]) <= STATIC_SAME \
        and abs(dock["static-later"] - dock["static-empty"]) <= STATIC_SAME
    shows = None not in (dock["dynamic"], dock["static"]) \
        and dock["dynamic"] >= dock["static"] + STATIC_SHOWS
    cached = before.get("computed") is not None \
        and before.get("computed") == after.get("computed") \
        and after.get("computed", 0) <= 2 \
        and after.get("frames", 0) > before.get("frames", 0) \
        and after.get("live_passes") == before.get("live_passes")
    ok = white and flags_ok and hidden and shows and cached
    report["verdict"] = (
        f"with static-blur (Blur my Shell's default for the bar and the dock) a solid white "
        f"window under the dock does not show through: dock median {dock['static']} against "
        f"{dock['static-empty']} over the wallpaper alone (within {STATIC_SAME}); with it off "
        f"the live blur shows it, {dock['dynamic']} (want >= +{STATIC_SHOWS}). Bar's lowest rows "
        f"{round(bar['static'] or 0, 1)} static, {round(bar['dynamic'] or 0, 1)} live. While "
        f"repainting, blurred copies made {before.get('computed')} -> {after.get('computed')}, "
        f"static frames {before.get('frames')} -> {after.get('frames')}, live blur passes "
        f"{before.get('live_passes')} -> {after.get('live_passes')}; blur_static flags {flags_ok}")
    return ok, report


def main():
    out = Path(sys.argv[1])
    meta = {step: json.loads((out / f"shell-{step}.json").read_text()) for step in STEPS}
    image = {step: Image.open(out / f"shell-{step}.png").convert("L") for step in STEPS}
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
    dash = next((layer for layer in meta["overview"]["layers"]
                 if layer["namespace"] == "tuna-shell-dash"), {})
    region = dash.get("blur_region") or []
    report["dash"] = {"rect": dash.get("rect"), "blur_region": region}
    rows_of = sorted({r[1] for r in region})
    widths = {row: sum(r[2] for r in region if r[1] == row) for row in rows_of}
    inside = bool(region) and all(
        r[0] >= 0 and r[1] >= 0 and r[0] + r[2] <= dash["rect"][2] and r[1] + r[3] <= dash["rect"][3]
        for r in region)
    # Rounded: the first row is inset from the widest one at both ends.
    rounded = bool(widths) and widths[rows_of[0]] < max(widths.values())
    dash_ok = inside and rounded and steps["overview"]["panel_blur_region"] is None
    verdict("G-SHELL-BLUR-DASH", dash_ok,
            f"in the overview the bar commits no region (GNOME's see-through bar) and the dash "
            f"commits its rounded background box ({len(region)} rectangles inside its "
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
    popup_gates(out, verdict, report)
    static_ok, static_text = static_gate(out, height, columns, rows)
    report["static"] = static_text
    verdict("G-SHELL-BLUR-STATIC", static_ok, static_text["verdict"])
    (out / "shell-report.json").write_text(json.dumps(report, indent=1) + "\n")
    with open(out / "assertions.txt", "a") as assertions:
        assertions.write("\n".join(lines) + "\n")
    print("\n".join(lines))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
