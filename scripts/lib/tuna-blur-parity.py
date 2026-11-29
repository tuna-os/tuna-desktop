#!/usr/bin/python3
"""Judge the rounded-blur parity captures (scripts/tuna-blur-parity).

Usage: tuna-blur-parity.py OUT SCALE...

OUT holds, per compositor (gnome, tuna) and scale S:
  <kind>-S.png        the output's frame, device pixels
  <kind>-S.json       {"scale", "frost_buffer_rect": [x, y, w, h] (logical)},
                      and for Tuna "blur_region": the region it committed
  <kind>-S-frost.log  the GTK frost client's WAYLAND_DEBUG=client log

The frost client (tests/blur-reference/blur-client.py) is a clear
480x320 window whose box, 16 px inside it, has border-radius 32px and
backdrop-filter: blur(24px). GTK 4.24 sends that box as its blur region:
a bitmap of the rounded rectangle filled with cairo at one bit per
logical pixel (gsk/gskblurutils.c region_create_for_rounded_rect),
rebuilt here the same way. Behind it, one-device-pixel black and white
columns: unblurred, every pixel is pure black or white; blurred, they
average to grey. So each device pixel says whether the blur covers it.

Mutter 51 paints a blur region's rectangles as textured quads at their
exact (fractional) framebuffer positions (meta-background-effect.c
meta_background_effect_paint_blur_region), so a device pixel is blurred
exactly when its centre lies in the region. Each capture must match that
mask pixel for pixel; GNOME 51's own capture is judged the same way and
the two masks are compared with each other.

Writes OUT/report.json and OUT/assertions.txt (G-BACKGROUND-BLUR-ROUNDED
lines for the parity ledger); exits nonzero when a gate fails.
"""
import json
import math
import re
import sys
from pathlib import Path

import cairo
from PIL import Image

BOX = (16, 16, 448, 288)
# The output's centre in logical pixels (1920x1200 at the capture's
# scale), and how far around it the pointer sprite may reach.
OUTPUT = (1920, 1200)
CURSOR = 40
RADIUS = 32
# Unblurred stripes stay within this of black or white.
PURE = 40


def gtk_region():
    """GTK 4.24's blur region for the frost box, as a set of logical pixels.

    region_create_for_rounded_rect: the rounded rectangle's path
    (gsk_rounded_rect_path: a sub-path of four quarter ellipses, here
    circles) filled into a CAIRO_FORMAT_A1 bitmap the size of its bounds.
    """
    x, y, w, h = BOX
    surface = cairo.ImageSurface(cairo.FORMAT_A1, w, h)
    cr = cairo.Context(surface)
    r = RADIUS
    cr.new_sub_path()
    cr.arc(w - r, r, r, -math.pi / 2, 0)
    cr.arc(w - r, h - r, r, 0, math.pi / 2)
    cr.arc(r, h - r, r, math.pi / 2, math.pi)
    cr.arc(r, r, r, math.pi, 3 * math.pi / 2)
    cr.close_path()
    cr.fill()
    surface.flush()
    data, stride = surface.get_data(), surface.get_stride()
    little = sys.byteorder == "little"
    pixels = set()
    for row in range(h):
        for col in range(w):
            byte = data[row * stride + col // 8]
            bit = (byte >> (col % 8)) & 1 if little else (byte >> (7 - col % 8)) & 1
            if bit:
                pixels.add((x + col, y + row))
    return pixels


def rect_pixels(rects):
    return {(x + i, y + j) for x, y, w, h in rects for j in range(h) for i in range(w)}


def sent_region(log):
    """The last blur region the client set, from its WAYLAND_DEBUG log."""
    regions, current = {}, None
    for line in Path(log).read_text(errors="replace").splitlines():
        if m := re.search(r"create_region\(new id wl_region#(\d+)\)", line):
            regions[m[1]] = []
        elif m := re.search(r"wl_region#(\d+)\.add\((-?\d+), (-?\d+), (\d+), (\d+)\)", line):
            regions.setdefault(m[1], []).append(tuple(map(int, m.groups()[1:])))
        elif m := re.search(r"ext_background_effect_surface_v1#\d+\.set_blur_region\((?:wl_region#(\d+)|nil)\)", line):
            current = list(regions.get(m[1], [])) if m[1] else None
    return current


def row_spans(pixels):
    """Each row's first and last x, for the report."""
    spans = {}
    for x, y in pixels:
        lo, hi = spans.get(y, (x, x))
        spans[y] = (min(lo, x), max(hi, x))
    return spans


def stripe(v, px):
    """Whether V is what the stripes show at device column PX."""
    return abs(v - (255 if px % 2 else 0)) <= PURE


def judge(png, scale, origin, region):
    global CENTRE
    CENTRE = (OUTPUT[0] / scale / 2, OUTPUT[1] / scale / 2)
    """Compare the blurred pixels of PNG around the frost window with the
    pixel-centre mask of REGION at ORIGIN (logical) and SCALE."""
    image = Image.open(png).convert("L")
    ox, oy, ow, oh = origin
    x0, y0 = math.floor(ox * scale) - 4, math.floor(oy * scale) - 4
    x1, y1 = math.ceil((ox + ow) * scale) + 4, math.ceil((oy + oh) * scale) + 4
    width, height = x1 - x0, y1 - y0
    data = image.crop((x0, y0, x1, y1)).tobytes()
    want, got = set(), set()
    values = []
    for j in range(height):
        for i in range(width):
            px, py = x0 + i, y0 + j
            lx = math.floor((px + 0.5) / scale - ox)
            ly = math.floor((py + 0.5) / scale - oy)
            # The nested compositor's pointer sprite sits where its
            # pointer starts, the output's centre (no input reaches the
            # nested window to move it); GNOME's cast leaves the cursor
            # out. Both captures skip that box alike.
            if abs(px - CENTRE[0] * scale) < CURSOR * scale and abs(py - CENTRE[1] * scale) < CURSOR * scale:
                continue
            inside = (lx, ly) in region
            v = data[j * width + i]
            # The stripes show black on even device columns and white on
            # odd ones. A pixel is unblurred stripes when it and a
            # neighbour in its row show them (a dark blurred pixel may
            # match black, but never with white beside it).
            blurred = not (stripe(data[j * width + i], px) and any(
                0 <= i + d < width and stripe(data[j * width + i + d], px + d) for d in (-1, 1)))
            if inside:
                want.add((px, py))
            if blurred:
                got.add((px, py))
            # The region's interior, two logical pixels from its edge.
            if all((lx + dx, ly + dy) in region for dx in (-2, 2) for dy in (-2, 2)):
                values.append(v)
    extents = (min(x for x, _ in region), min(y for _, y in region),
               max(x for x, _ in region) + 1, max(y for _, y in region) + 1)
    cut_out = 0
    for px, py in got - want:
        lx = (px + 0.5) / scale - ox
        ly = (py + 0.5) / scale - oy
        if extents[0] <= lx < extents[2] and extents[1] <= ly < extents[3]:
            cut_out += 1
    mean = sum(values) / len(values)
    spread = math.sqrt(sum((v - mean) ** 2 for v in values) / len(values))
    return {
        "device_origin": [ox * scale, oy * scale],
        "region_pixels": len(want),
        "blurred_pixels": len(got),
        "unblurred_in_region": len(want - got),
        "blurred_outside_region": len(got - want),
        "blurred_in_corner_cut_outs": cut_out,
        "interior_mean": round(mean, 2),
        "interior_stddev": round(spread, 2),
        "mask": got,
        "want": want,
    }


def main():
    out = Path(sys.argv[1])
    scales = sys.argv[2:]
    expected = gtk_region()
    report = {"gtk_region_pixels": len(expected), "gtk_region_rows": {}, "scales": {}}
    report["gtk_region_rows"] = {str(y): list(s) for y, s in sorted(row_spans(expected).items())
                                 if y < BOX[1] + RADIUS or y >= BOX[1] + BOX[3] - RADIUS}
    lines, failed = [], False

    def verdict(gate, ok, text):
        nonlocal failed
        failed |= not ok
        lines.append(f"{gate} {'pass' if ok else 'fail'} {text}")

    for scale in scales:
        s = float(scale)
        suffix = "" if s == 1 else f"-{scale.replace('.', '')}"
        entry = report["scales"][scale] = {}
        masks = {}
        for kind in ("tuna", "gnome"):
            meta = json.loads((out / f"{kind}-{scale}.json").read_text())
            sent = sent_region(out / f"{kind}-{scale}-frost.log")
            sent_px = rect_pixels(sent) if sent else set()
            result = judge(out / f"{kind}-{scale}.png", s, meta["frost_buffer_rect"], sent_px)
            masks[kind] = (result.pop("mask"), result.pop("want"), result["device_origin"])
            result["scale"] = meta["scale"]
            result["sent_rects"] = len(sent or [])
            result["sent_matches_gtk"] = sent_px == expected
            if kind == "tuna":
                committed = meta.get("blur_region")
                result["committed_matches_sent"] = committed is not None and \
                    rect_pixels(committed) == sent_px
            entry[kind] = result
        tuna, gnome = entry["tuna"], entry["gnome"]
        # The two compositors' blurred pixels, each relative to its own
        # window origin (equal when both place the window alike).
        (tm, _, to), (gm, _, go) = masks["tuna"], masks["gnome"]
        shift = (round(go[0] - to[0]), round(go[1] - to[1]))
        moved = {(x + shift[0], y + shift[1]) for x, y in tm}
        entry["tuna_vs_gnome_mask_difference"] = len(moved ^ gm)
        entry["tuna_vs_gnome_interior_mean_difference"] = round(
            abs(tuna["interior_mean"] - gnome["interior_mean"]), 2)
        region_ok = tuna["sent_matches_gtk"] and tuna["committed_matches_sent"] and \
            abs(tuna["scale"] - s) < 1e-6
        verdict(f"G-BACKGROUND-BLUR-ROUNDED-REGION{suffix}", region_ok,
                f"at {scale} GTK 4.24 sends its rounded box ({tuna['sent_rects']} rectangles, "
                f"{len(expected)} logical pixels, corner rows inset as cairo fills it) and the "
                "compositor commits exactly that region")
        shape_ok = tuna["unblurred_in_region"] == 0 and tuna["blurred_outside_region"] == 0
        verdict(f"G-BACKGROUND-BLUR-ROUNDED{suffix}", shape_ok,
                f"at {scale} every one of the {tuna['region_pixels']} device pixels whose centre "
                f"lies in the region is blurred and none outside it "
                f"({tuna['unblurred_in_region']} unblurred inside, {tuna['blurred_outside_region']} "
                f"blurred outside, {tuna['blurred_in_corner_cut_outs']} in the corner cut-outs)")
        gnome_ok = gnome["sent_matches_gtk"] and gnome["unblurred_in_region"] == 0 and \
            gnome["blurred_outside_region"] == 0 and entry["tuna_vs_gnome_mask_difference"] == 0
        grey = (f"interior grey {tuna['interior_mean']} (σ {tuna['interior_stddev']}) against "
                f"GNOME's {gnome['interior_mean']} (σ {gnome['interior_stddev']})")
        if s == 1:
            # The blur itself: one-pixel stripes average to the same grey
            # with the same grain.
            gnome_ok &= entry["tuna_vs_gnome_interior_mean_difference"] <= 1 and \
                abs(tuna["interior_stddev"] - gnome["interior_stddev"]) <= 1
        else:
            # GNOME 51 draws the right pixels at a fractional scale but
            # fills them from the wrong part of the frame (a gradient, not
            # the stripes' grey): recorded, not matched.
            grey += " (GNOME 51's fractional-scale blur content is not compared)"
        verdict(f"G-BACKGROUND-BLUR-ROUNDED-GNOME{suffix}", gnome_ok,
                f"at {scale} GNOME 51 blurs the same region from the same client "
                f"({gnome['unblurred_in_region']} unblurred inside, "
                f"{gnome['blurred_outside_region']} blurred outside) and its blurred pixels "
                f"differ from Tuna Desktop's in {entry['tuna_vs_gnome_mask_difference']}; {grey}")
    (out / "report.json").write_text(json.dumps(report, indent=1) + "\n")
    (out / "assertions.txt").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
