#!/usr/bin/env python3
"""Check the date menu's close in rendered pixels (G-TRANSIENT-CLOSE-CLOCK).

GNOME 51's `BoxPointer.close` is, 75 ms in, a quarter opaque, 4.5 px higher
and 97% of its size about its top centre. `check` predicts that frame from
Tuna's own frames at 0 ms (the menu) and 150 ms (its background) and fails
unless the rendered 75 ms frame matches. It compares Tuna with Tuna against
GNOME's curve values, not with GNOME's pixels.

`grab` takes a screenshot once the screen has repainted and holds still: the
compositor's state can be published before its frame is on screen.
"""
import argparse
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
# The 75 ms frame: mean error in levels of 255 over the menu's region, and,
# over the pixels that tell a wrong close apart, its error as a share of that
# wrong close's. Half means nearer GNOME's frame than the wrong one.
MAX_MEAN, MAX_RATIO = 2.0, 0.5
TELLS_APART, MIN_TELLING = 4, 100
# The 150 ms frame against the one from before the menu opened.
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


def check(before, menu, middle, gone, top):
    """The measured errors, or `Mismatch` naming what is wrong."""
    before, menu, middle, gone = (
        below(image.convert("RGB"), top) for image in (before, menu, middle, gone))
    mask = changed(menu, gone, MENU_LEVEL)
    box = mask.getbbox()
    pixels = count(mask)
    if (box is None or box[2] - box[0] < MIN_WIDTH or box[3] - box[1] < MIN_HEIGHT
            or pixels < MIN_PIXELS):
        raise Mismatch(
            f"no menu-sized difference between the 0 and 150 ms frames: "
            f"{pixels} pixels in {box}")
    region = (max(box[0] - MARGIN, 0), max(box[1] - MARGIN, 0),
              min(box[2] + MARGIN, menu.width), min(box[3] + MARGIN, menu.height))

    left = ImageStat.Stat(ImageChops.difference(before.crop(region), gone.crop(region)))
    left_mean = sum(left.mean) / 3
    left_share = count(changed(before.crop(region), gone.crop(region), MENU_LEVEL)) / (
        (region[2] - region[0]) * (region[3] - region[1]))
    report = {
        "menu": (box[0], box[1] + top, box[2], box[3] + top),
        "left_mean": left_mean, "left_share": left_share,
    }
    summary = (f"menu {report['menu']}; 150 ms against before it opened: "
               f"mean error {left_mean:.3f} (max {MAX_LEFT_MEAN}), "
               f"{left_share:.2%} of pixels changed (max {MAX_LEFT_SHARE:.0%})")
    if left_mean > MAX_LEFT_MEAN or left_share > MAX_LEFT_SHARE:
        raise Mismatch(f"the 150 ms frame still shows a menu; {summary}")

    pivot = ((box[0] + box[2]) / 2, box[1])
    expected = predict(menu, gone, pivot, region, ALPHA, DY, SCALE)
    measured = [channel.crop(region).tobytes() for channel in middle.split()]
    errors = [max(abs(m - e) for m, e in zip(ms, es))
              for ms, es in zip(zip(*measured), zip(*expected))]
    report["mean"] = sum(
        abs(m - e) for ms, es in zip(measured, expected)
        for m, e in zip(ms, es)) / (3 * len(errors))
    report["ratios"] = {}
    failures = []
    details = []
    if report["mean"] > MAX_MEAN:
        failures.append("too far from GNOME's frame")
    for name, (alpha, dy, scale) in WRONG.items():
        wrong = predict(menu, gone, pivot, region, alpha, dy, scale)
        ours = theirs = telling = 0
        for ms, es, ws in zip(zip(*measured), zip(*expected), zip(*wrong)):
            if max(abs(e - w) for e, w in zip(es, ws)) > TELLS_APART:
                telling += 1
                ours += sum(abs(m - e) for m, e in zip(ms, es))
                theirs += sum(abs(m - w) for m, w in zip(ms, ws))
        if telling < MIN_TELLING:
            failures.append(f"cannot tell {name} apart ({telling} pixels)")
            continue
        ratio = ours / theirs if theirs else float("inf")
        report["ratios"][name] = ratio
        details.append(f"{name} {ratio:.3f} ({telling} px, mean error "
                       f"{ours / 3 / telling:.2f} vs {theirs / 3 / telling:.2f})")
        if ratio >= MAX_RATIO:
            failures.append(f"as near {name}")
    summary += (f"; 75 ms mean error {report['mean']:.3f} (max {MAX_MEAN}); "
                f"error ratios (max {MAX_RATIO}): {', '.join(details)}")
    if failures:
        raise Mismatch(f"the 75 ms frame is {'; '.join(failures)}. {summary}")
    report["summary"] = summary
    return report


def scrot(path):
    subprocess.run(["scrot", "-o", str(path)], check=True, stdout=subprocess.DEVNULL)


def grab(out, top, after=None, shoot=scrot, timeout=10.0, pause=0.2):
    """Save to `out` the first screenshot that matches the next one and, given
    the `after` frame, differs from it below the top bar."""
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
        if moving <= MATCH_PIXELS and (repainted is None or repainted > MATCH_PIXELS):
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
    compare = commands.add_parser("check")
    for name in ("before", "menu", "middle", "gone"):
        compare.add_argument(name)
    for command in (shot, compare):
        command.add_argument("--top", type=int, required=True,
                             help="height of the top bar, left out")
    args = parser.parse_args()
    try:
        if args.command == "grab":
            grab(args.out, args.top, after=args.after)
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
