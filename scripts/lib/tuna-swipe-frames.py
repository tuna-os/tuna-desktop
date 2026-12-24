#!/usr/bin/env python3
"""Check the frames G-SWIPE-GNOME51 saved of Tuna's side of the swipes.

Usage: tuna-swipe-frames.py REFERENCE.json ARTIFACTS

Every held point and settled state of the GNOME 51 capture needs a frame that
is not blank, and a held frame must differ from its case's settled frame below
the top bar. Nothing here compares Tuna's pixels with GNOME's.
"""
import json
import sys
from pathlib import Path

from PIL import Image, ImageChops

SIZE = (1280, 800)
# The top bar's clock and dots change without the desktop moving.
PANEL = 32
# The share of pixels below the bar that a held swipe moves at the least.
MOVED = 0.01


def load(path):
    """The frame below the top bar, or what is wrong with the file."""
    try:
        image = Image.open(path).convert("RGB")
    except OSError as error:
        return None, f"{path.name}: missing or unreadable ({error})"
    if image.size != SIZE:
        return None, f"{path.name}: {image.width}x{image.height}, not {SIZE[0]}x{SIZE[1]}"
    body = image.crop((0, PANEL, *SIZE))
    if all(low == high for low, high in body.getextrema()):
        return None, f"{path.name}: blank"
    return body, None


def moved(first, second):
    """The share of pixels that differ visibly."""
    difference = ImageChops.difference(first, second).convert("L").point(lambda v: 255 if v > 8 else 0)
    return difference.histogram()[255] / (first.width * first.height)


def problems(reference, directory):
    found = []
    for case in reference["cases"]:
        stem = f"swipe-gnome51-{case['name']}"
        settled, problem = load(directory / f"{stem}-settled.png")
        if problem:
            found.append(problem)
        for index in range(len(case["held"])):
            name = f"{stem}-held-{index}.png"
            held, problem = load(directory / name)
            if problem:
                found.append(problem)
            elif settled and moved(held, settled) < MOVED:
                found.append(f"{name}: the same as the settled desktop, so the held swipe was not drawn")
    return found


def main():
    reference_path, directory = map(Path, sys.argv[1:3])
    found = problems(json.loads(reference_path.read_text()), directory)
    print("\n".join(found), file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
