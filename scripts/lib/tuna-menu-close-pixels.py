#!/usr/bin/env python3
"""Check the date menu's close and open, and the OSD's fade and level, in rendered
pixels (G-TRANSIENT-CLOSE-CLOCK, G-TRANSIENT-OPEN-CLOCK, G-TRANSIENT-OSD-CLOCK,
G-TRANSIENT-OSD-LEVEL-CLOCK).

GNOME 51's `BoxPointer.close` is, 75 ms in, a quarter opaque, 4.5 px higher
and 97% of its size about its top centre. `check` predicts that frame from
Tuna's own frames at 0 ms (the menu) and 150 ms (its background) and fails
unless the rendered 75 ms frame matches. The prediction moves the background
with the menu, so it holds only over a flat one, which both checks require
(#3112). It compares Tuna with Tuna against
GNOME's curve values, not with GNOME's pixels.

GNOME 51's `BoxPointer.open` is, 75 ms in, three quarters opaque, 1.5 px
higher and 99% of its size about its top centre. `check-open` predicts that
frame the same way from the closed menu's background and the 150 ms frame.

GNOME 51's OSD fades out over 100 ms ease-out quad, so 50 ms in it is a
quarter opaque, with no rise or scale. `check-osd` predicts that frame the
same way from the full OSD and the background 100 ms in.

GNOME 51's visible OSD eases its level bar over 100 ms ease-out quad, so 50 ms
in the filled edge has moved 75% of the way. `check-level` measures that edge
between Tuna's own frames at 0 and 100 ms.

`check-gnome` holds GNOME 51's own date-menu frames, a
`scripts/tuna-gnome-reference --transient-motion` directory, to `check-open`
and `check`, and prints both results.

`grab` takes a screenshot once the screen has repainted and holds still: the
compositor's state can be published before its frame is on screen.
"""
import argparse
import json
import os
import subprocess
import sys
import time
from array import array

from PIL import Image, ImageChops, ImageStat

ALPHA, DY, SCALE = 0.25, -4.5, 0.97
# A pixel belongs to the menu, or to a change, above this channel difference.
MENU_LEVEL = 8
# The smallest menu (the date menu is larger) and its least changed area.
MIN_WIDTH, MIN_HEIGHT, MIN_PIXELS = 200, 150, 20000
MARGIN = 16
# The middle frame (75 ms, or the OSD's 50 ms): mean error in levels of 255
# over the menu's or OSD's region, and, over the pixels that tell a wrong frame
# apart, its error as a share of that wrong frame's. Half means nearer GNOME's
# frame than the wrong one.
MAX_MEAN, MAX_RATIO = 2.0, 0.5
TELLS_APART, MIN_TELLING = 4, 100
# A flat background: at most this share of the region further than this from
# its median colour.
FLAT_LEVEL, MAX_UNFLAT_SHARE = 16, 0.05
# The last frame (150 ms, or the OSD's 100 ms) against the one from before the
# menu (or OSD) opened.
MAX_LEFT_MEAN, MAX_LEFT_SHARE = 1.0, 0.01
# Two grabs match with at most this many changed pixels (a blinking caret).
MATCH_PIXELS = 100
# A quarter-opaque menu over a near colour changes little per pixel.
GRAB_LEVEL = 4

WRONG = {
    "full opacity": (1.0, DY, SCALE),
    "half opacity": (0.5, DY, SCALE),
    "not drawn": (0.0, DY, SCALE),
    "no rise": (ALPHA, 0.0, SCALE),
    "no scale": (ALPHA, DY, 1.0),
}


OPEN_ALPHA, OPEN_DY, OPEN_SCALE = 0.75, -1.5, 0.99
# GTK draws the open itself, and rasterises the scaled text anew, where the
# compositor draws the close from the retained frame: looser than the close.
OPEN_MAX_MEAN, OPEN_MAX_RATIO = 3.0, 0.75
OPEN_WRONG = {
    "full opacity": (1.0, OPEN_DY, OPEN_SCALE),
    "half opacity": (0.5, OPEN_DY, OPEN_SCALE),
    "not drawn": (0.0, OPEN_DY, OPEN_SCALE),
    "no rise": (OPEN_ALPHA, 0.0, OPEN_SCALE),
    "no scale": (OPEN_ALPHA, OPEN_DY, 1.0),
}


# The OSD's pill (about 250 by 58) and its least changed area.
OSD_SIZE = (150, 40, 5000)
OSD_CURVE = (0.25, 0.0, 1.0)
OSD_WRONG = {
    "full opacity": (1.0, 0.0, 1.0),
    "half opacity": (0.5, 0.0, 1.0),
    "not drawn": (0.0, 0.0, 1.0),
}


# The OSD's level bar: the least width its filled edge must move, and the most
# its rows may span. At 50 ms the edge is at this share of the way, within
# LEVEL_SLACK pixels (linear 0.5 is a quarter of the way short).
LEVEL_CURVE = 0.75
LEVEL_MIN_MOVE, LEVEL_MAX_HEIGHT, LEVEL_SLACK = 60, 12, 5.0
# Pixels allowed to change outside the bar between the level frames.
LEVEL_STILL_PIXELS = 20


class Mismatch(Exception):
    pass


def changed(a, b, level):
    """A mask of the pixels where any channel differs by more than `level`."""
    r, g, bl = ImageChops.difference(a, b).split()
    peak = ImageChops.lighter(ImageChops.lighter(r, g), bl)
    return peak.point(lambda v: 255 if v > level else 0)


def count(mask):
    return mask.histogram()[255]


def below(image, top):
    return image.crop((0, top, image.width, image.height))


def warp(image, pivot, dy, scale):
    """`image`'s channels scaled about `pivot` and moved by `dy`, unrounded."""
    px, py = pivot
    inverse = (1 / scale, 0, px - px / scale,
               0, 1 / scale, py - (py + dy) / scale)
    return [channel.convert("F").transform(
        channel.size, Image.Transform.AFFINE, inverse, Image.Resampling.BILINEAR)
        for channel in image.split()]


def floats(image):
    return array("f", image.tobytes())


def predict(menu, background, pivot, region, alpha, dy, scale):
    """background + alpha * transformed(menu - background), per channel."""
    moved = warp(menu, pivot, dy, scale)
    under = warp(background, pivot, dy, scale)
    out = []
    for base, m, u in zip(background.split(), moved, under):
        out.append([b + alpha * (x - y) for b, x, y in zip(
            base.crop(region).tobytes(), floats(m.crop(region)),
            floats(u.crop(region)))])
    return out


def menu_region(menu, background, frames, what="menu",
                size=(MIN_WIDTH, MIN_HEIGHT, MIN_PIXELS)):
    """The menu's (or OSD's) bounding box and, around it, the region to compare."""
    min_width, min_height, min_pixels = size
    mask = changed(menu, background, MENU_LEVEL)
    box = mask.getbbox()
    pixels = count(mask)
    if (box is None or box[2] - box[0] < min_width or box[3] - box[1] < min_height
            or pixels < min_pixels):
        raise Mismatch(
            f"no {what}-sized difference between the {frames} frames: "
            f"{pixels} pixels in {box}")
    region = (max(box[0] - MARGIN, 0), max(box[1] - MARGIN, 0),
              min(box[2] + MARGIN, menu.width), min(box[3] + MARGIN, menu.height))
    return box, region


def require_flat(background, region, what="menu"):
    """Reject a background the predicted frame would be wrong over."""
    under = background.crop(region)
    median = tuple(ImageStat.Stat(under).median)
    share = count(changed(under, Image.new("RGB", under.size, median), FLAT_LEVEL)) / (
        under.width * under.height)
    if share > MAX_UNFLAT_SHARE:
        raise Mismatch(
            f"the background behind the {what} is not flat: {share:.1%} of pixels "
            f"differ from {median} (max {MAX_UNFLAT_SHARE:.0%}), so no frame "
            f"can be predicted over it")


def match(menu, background, middle, box, region, curve, wrong_curves,
          max_mean, max_ratio, ms=75):
    """The `ms` frame `middle` against the `curve` (alpha, dy, scale) of the
    menu over its background: mean error, error ratios, what fails and the
    text of the measured errors."""
    pivot = ((box[0] + box[2]) / 2, box[1])
    expected = predict(menu, background, pivot, region, *curve)
    measured = [channel.crop(region).tobytes() for channel in middle.split()]
    mean = sum(
        abs(m - e) for got, es in zip(measured, expected)
        for m, e in zip(got, es)) / (3 * len(measured[0]))
    ratios = {}
    failures = []
    details = []
    if mean > max_mean:
        failures.append("too far from GNOME's frame")
    for name, other in wrong_curves.items():
        wrong = predict(menu, background, pivot, region, *other)
        ours = theirs = telling = 0
        for got, es, ws in zip(zip(*measured), zip(*expected), zip(*wrong)):
            if max(abs(e - w) for e, w in zip(es, ws)) > TELLS_APART:
                telling += 1
                ours += sum(abs(m - e) for m, e in zip(got, es))
                theirs += sum(abs(m - w) for m, w in zip(got, ws))
        if telling < MIN_TELLING:
            failures.append(f"cannot tell {name} apart ({telling} pixels)")
            continue
        ratio = ours / theirs if theirs else float("inf")
        ratios[name] = ratio
        details.append(f"{name} {ratio:.3f} ({telling} px, mean error "
                       f"{ours / 3 / telling:.2f} vs {theirs / 3 / telling:.2f})")
        if ratio >= max_ratio:
            failures.append(f"as near {name}")
    errors = (f"{ms} ms mean error {mean:.3f} (max {max_mean}); "
              f"error ratios (max {max_ratio}): {', '.join(details)}")
    return mean, ratios, failures, errors


def require_gone(before, gone, box, region, top, ms, what):
    """Fail unless the `ms` frame shows the region as before anything opened."""
    left = ImageStat.Stat(ImageChops.difference(before.crop(region), gone.crop(region)))
    left_mean = sum(left.mean) / 3
    left_share = count(changed(before.crop(region), gone.crop(region), MENU_LEVEL)) / (
        (region[2] - region[0]) * (region[3] - region[1]))
    placed = (box[0], box[1] + top, box[2], box[3] + top)
    report = {what.lower(): placed, "left_mean": left_mean, "left_share": left_share}
    summary = (f"{what} {placed}; {ms} ms against before it opened: "
               f"mean error {left_mean:.3f} (max {MAX_LEFT_MEAN}), "
               f"{left_share:.2%} of pixels changed (max {MAX_LEFT_SHARE:.0%})")
    if left_mean > MAX_LEFT_MEAN or left_share > MAX_LEFT_SHARE:
        raise Mismatch(f"the {ms} ms frame still shows the {what}; {summary}")
    return report, summary


def check(before, menu, middle, gone, top):
    """The close's measured errors, or `Mismatch` naming what is wrong."""
    before, menu, middle, gone = (
        below(image.convert("RGB"), top) for image in (before, menu, middle, gone))
    box, region = menu_region(menu, gone, "0 and 150 ms")

    report, summary = require_gone(before, gone, box, region, top, 150, "menu")
    require_flat(gone, region)

    report["mean"], report["ratios"], failures, errors = match(
        menu, gone, middle, box, region, (ALPHA, DY, SCALE), WRONG,
        MAX_MEAN, MAX_RATIO)
    summary += f"; {errors}"
    if failures:
        raise Mismatch(f"the 75 ms frame is {'; '.join(failures)}. {summary}")
    report["summary"] = summary
    return report


def check_open(closed, middle, rest, top):
    """The open's measured errors, or `Mismatch` naming what is wrong."""
    closed, middle, rest = (
        below(image.convert("RGB"), top) for image in (closed, middle, rest))
    box, region = menu_region(rest, closed, "closed and 150 ms")
    require_flat(closed, region)
    report = {"menu": (box[0], box[1] + top, box[2], box[3] + top)}
    report["mean"], report["ratios"], failures, errors = match(
        rest, closed, middle, box, region, (OPEN_ALPHA, OPEN_DY, OPEN_SCALE),
        OPEN_WRONG, OPEN_MAX_MEAN, OPEN_MAX_RATIO)
    summary = f"menu {report['menu']}; {errors}"
    if failures:
        raise Mismatch(f"the 75 ms frame is {'; '.join(failures)}. {summary}")
    report["summary"] = summary
    return report


def check_osd(before, full, middle, gone, top):
    """The OSD fade-out's measured errors, or `Mismatch` naming what is wrong."""
    before, full, middle, gone = (
        below(image.convert("RGB"), top) for image in (before, full, middle, gone))
    box, region = menu_region(full, gone, "full and 100 ms", "OSD", OSD_SIZE)
    report, summary = require_gone(before, gone, box, region, top, 100, "OSD")
    require_flat(gone, region, "OSD")
    report["mean"], report["ratios"], failures, errors = match(
        full, gone, middle, box, region, OSD_CURVE, OSD_WRONG,
        MAX_MEAN, MAX_RATIO, ms=50)
    summary += f"; {errors}"
    if failures:
        raise Mismatch(f"the 50 ms frame is {'; '.join(failures)}. {summary}")
    report["summary"] = summary
    return report


def filled_width(start, frame, end, box):
    """How far `frame`'s fill has moved from `start`'s toward `end`'s in the
    bar `box`: the columns more than half filled, which must run unbroken
    from the left."""
    a, f, b = (image.crop(box).convert("L") for image in (start, frame, end))
    width, height = a.size
    pa, pf, pb = (image.tobytes() for image in (a, f, b))
    filled = []
    for x in range(width):
        column = range(x, width * height, width)
        full = sum(pb[i] - pa[i] for i in column)
        filled.append(full > 0 and sum(pf[i] - pa[i] for i in column) > full / 2)
    edge = sum(filled)
    if not all(filled[:edge]):
        raise Mismatch(
            f"the 50 ms level edge is broken: {edge} filled columns are not "
            f"one run from the start")
    return edge


def check_level(start, middle, end, top):
    """The level ease's measured edge, or `Mismatch` naming what is wrong."""
    start, middle, end = (
        below(image.convert("RGB"), top) for image in (start, middle, end))
    box = changed(start, end, MENU_LEVEL).getbbox()
    if (box is None or box[2] - box[0] < LEVEL_MIN_MOVE
            or box[3] - box[1] > LEVEL_MAX_HEIGHT):
        raise Mismatch(
            f"the 0 and 100 ms frames differ by no level bar moving at least "
            f"{LEVEL_MIN_MOVE} px (did the OSD start to hide?): {box}")
    if ImageStat.Stat(end.crop(box).convert("L")).mean[0] <= ImageStat.Stat(
            start.crop(box).convert("L")).mean[0]:
        raise Mismatch(f"the level did not rise between 0 and 100 ms: {box}")
    for ms, frame in ((50, middle), (100, end)):
        outside = changed(start, frame, MENU_LEVEL)
        outside.paste(0, (box[0] - 1, box[1] - 1, box[2] + 1, box[3] + 1))
        if count(outside) > LEVEL_STILL_PIXELS:
            raise Mismatch(
                f"the {ms} ms frame changed outside the level bar (did the OSD "
                f"start to hide?): {count(outside)} pixels in {outside.getbbox()}")
    total = filled_width(start, end, end, box)
    edge = filled_width(start, middle, end, box)
    expected = LEVEL_CURVE * total
    summary = (f"level bar {(box[0], box[1] + top, box[2], box[3] + top)}; "
               f"50 ms level edge {edge} px of {total} from the start "
               f"(GNOME {expected:.1f} +- {LEVEL_SLACK}, linear {total / 2:.1f})")
    if abs(edge - expected) > LEVEL_SLACK:
        raise Mismatch(f"the 50 ms level edge is off GNOME's curve. {summary}")
    return {"share": edge / total, "summary": summary}


# The frames of GNOME's capture that stand for each check's arguments, as
# (family, ms). GNOME draws the menu at opacity 0 at 0 ms of its open and at
# 150 ms of its close, so those are the closed menu.
GNOME_CHECKS = (
    ("open", check_open, (
        ("panel-menu-open", 0), ("panel-menu-open", 75),
        ("panel-menu-open", 150))),
    ("close", check, (
        ("panel-menu-open", 0), ("panel-menu-close", 0),
        ("panel-menu-close", 75), ("panel-menu-close", 150))),
)


def check_gnome(directory):
    """Run both menu checks on GNOME's capture, printing each result; whether
    both passed."""
    path = os.path.join(directory, "transient-motion.json")
    try:
        with open(path) as file:
            families = json.load(file)["families"]
        samples = {
            (name, sample["t_ms"]): sample
            for name in ("panel-menu-open", "panel-menu-close")
            for sample in families.get(name, {}).get("samples", [])}
        # The date menu at rest hangs right under the top bar.
        rest = samples["panel-menu-open", 150]["actors"]["menu"]
        top = round(rest["position"][1])
    except (OSError, ValueError, KeyError, TypeError, IndexError) as error:
        raise Mismatch(
            f"no top-bar height from the date menu at rest in {path}: "
            f"{error!r}") from error

    def load(key):
        png = samples.get(key, {}).get("png", "{} at {} ms".format(*key))
        try:
            with Image.open(os.path.join(directory, png)) as image:
                return image.convert("RGB")
        except OSError as error:
            raise Mismatch(f"missing frame {png}: {error}") from error

    passed = True
    for name, compare, keys in GNOME_CHECKS:
        try:
            result = compare(*[load(key) for key in keys], top)["summary"]
            print(f"GNOME menu {name}: pass: {result}")
        except Mismatch as error:
            passed = False
            print(f"GNOME menu {name}: FAIL: {error}")
    return passed


def scrot(path):
    subprocess.run(["scrot", "-o", str(path)], check=True, stdout=subprocess.DEVNULL)


def grab(out, top, after=None, shoot=scrot, timeout=10.0, pause=0.2,
         min_changed=MATCH_PIXELS):
    """Save to `out` the first screenshot that matches the next one and, given
    the `after` frame, differs from it below the top bar in more than
    `min_changed` pixels."""
    first, second = f"{out}.first.png", f"{out}.second.png"

    def load(path):
        with Image.open(path) as image:
            return below(image.convert("RGB"), top)

    previous = None if after is None else (
        below(after.convert("RGB"), top) if isinstance(after, Image.Image)
        else load(after))
    deadline = time.monotonic() + timeout
    while True:
        shoot(first)
        time.sleep(pause)
        shoot(second)
        a, b = load(first), load(second)
        moving = count(changed(a, b, GRAB_LEVEL))
        repainted = None if previous is None else count(changed(previous, b, GRAB_LEVEL))
        if moving <= MATCH_PIXELS and (repainted is None or repainted > min_changed):
            os.replace(second, out)
            os.remove(first)
            return
        if time.monotonic() > deadline:
            raise Mismatch(
                f"no repaint held still within {timeout} s: {moving} pixels "
                f"changed between grabs, {repainted} from the previous frame")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    shot = commands.add_parser("grab")
    shot.add_argument("out")
    shot.add_argument("--after")
    shot.add_argument("--min-changed", type=int, default=MATCH_PIXELS)
    compare = commands.add_parser("check")
    for name in ("before", "menu", "middle", "gone"):
        compare.add_argument(name)
    opening = commands.add_parser("check-open")
    for name in ("closed", "middle", "rest"):
        opening.add_argument(name)
    fading = commands.add_parser("check-osd")
    for name in ("before", "full", "middle", "gone"):
        fading.add_argument(name)
    easing = commands.add_parser("check-level")
    for name in ("start", "middle", "end"):
        easing.add_argument(name)
    gnome = commands.add_parser("check-gnome")
    gnome.add_argument("capture", help="GNOME's transient-motion directory")
    for command in (shot, compare, opening, fading, easing):
        command.add_argument("--top", type=int, required=True,
                             help="height of the top bar, left out")
    args = parser.parse_args()
    try:
        if args.command == "grab":
            grab(args.out, args.top, after=args.after,
                 min_changed=args.min_changed)
        elif args.command == "check-gnome":
            return 0 if check_gnome(args.capture) else 1
        elif args.command == "check-level":
            images = [Image.open(p) for p in (args.start, args.middle, args.end)]
            print(check_level(*images, args.top)["summary"])
        elif args.command == "check-open":
            images = [Image.open(p) for p in (args.closed, args.middle, args.rest)]
            print(check_open(*images, args.top)["summary"])
        elif args.command == "check-osd":
            images = [Image.open(p) for p in
                      (args.before, args.full, args.middle, args.gone)]
            print(check_osd(*images, args.top)["summary"])
        else:
            images = [Image.open(p) for p in
                      (args.before, args.menu, args.middle, args.gone)]
            print(check(*images, args.top)["summary"])
    except Mismatch as error:
        print(error, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
