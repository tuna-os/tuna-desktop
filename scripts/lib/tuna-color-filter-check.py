#!/usr/bin/python3
"""Check a frame of the colour-filter probe window against the filter (#1643).

Usage: tuna-color-filter-check.py PNG STATE FILTER

PNG is a frame (scrot, or a compositor screenshot) and STATE the
compositor state saved with it: the probe window's rect, and
`color_filter`. FILTER is the org.tuna.shell.ColorFilter nick the frame
must show, or `none`.

This is an independent reference for crates/compositor/src/color_filter.rs:
Machado, Oliveira and Fernandes 2009's severity 1.0 simulation matrices,
Fidaner et al. 2005's daltonization `I + E (I - S)`, BT.709 luminance,
all on linear light decoded from the gamma-2.2 blending space. The
compositor's published matrix must match it, and the centre of each band
of the probe window must show the band's colour through it within three
levels per channel.
"""
import json
import sys

from PIL import Image

BANDS = [(200, 40, 40), (40, 160, 60), (50, 70, 200)]
TOLERANCE = 3

PROTANOPIA = [[0.152286, 1.052583, -0.204868],
              [0.114503, 0.786281, 0.099216],
              [-0.003882, -0.048116, 1.051998]]
DEUTERANOPIA = [[0.367322, 0.860646, -0.227968],
                [0.280085, 0.672501, 0.047413],
                [-0.011820, 0.042940, 0.968881]]
TRITANOPIA = [[1.255528, -0.076749, -0.178779],
              [-0.078411, 0.930809, 0.147602],
              [0.004733, 0.691367, 0.303900]]
RED_ERROR = [[0, 0, 0], [0.7, 1, 0], [0.7, 0, 1]]
BLUE_ERROR = [[1, 0, 0.7], [0, 1, 0.7], [0, 0, 0]]
IDENTITY = [[1, 0, 0], [0, 1, 0], [0, 0, 1]]


def mul(a, b):
    return [[sum(a[i][k] * b[k][j] for k in range(3)) for j in range(3)] for i in range(3)]


def correction(sim, shift):
    error = [[IDENTITY[i][j] - sim[i][j] for j in range(3)] for i in range(3)]
    shifted = mul(shift, error)
    return [[IDENTITY[i][j] + shifted[i][j] for j in range(3)] for i in range(3)]


MATRICES = {
    "protanopia-simulation": PROTANOPIA,
    "deuteranopia-simulation": DEUTERANOPIA,
    "tritanopia-simulation": TRITANOPIA,
    "protanopia-correction": correction(PROTANOPIA, RED_ERROR),
    "deuteranopia-correction": correction(DEUTERANOPIA, RED_ERROR),
    "tritanopia-correction": correction(TRITANOPIA, BLUE_ERROR),
    "grayscale": [[0.2126, 0.7152, 0.0722]] * 3,
}


def expected(nick, rgb):
    if nick == "none":
        return rgb
    m = MATRICES[nick]
    lin = [(v / 255) ** 2.2 for v in rgb]
    out = []
    for row in m:
        v = sum(row[j] * lin[j] for j in range(3))
        v = (abs(v) ** (1 / 2.2)) * (1 if v >= 0 else -1)
        out.append(round(min(max(v, 0.0), 1.0) * 255))
    return tuple(out)


def main():
    png, state_path, nick = sys.argv[1:4]
    with open(state_path, encoding="utf-8") as fh:
        state = json.load(fh)
    published = state.get("color_filter") or {}
    if published.get("filter") != nick:
        sys.exit(f"compositor shows filter {published.get('filter')!r}, want {nick!r}")
    if nick == "none":
        if published.get("matrix") is not None:
            sys.exit(f"no filter, yet the compositor publishes {published.get('matrix')}")
    else:
        got = published.get("matrix")
        want = MATRICES[nick]
        if not got or any(abs(got[i][j] - want[i][j]) > 1e-4 for i in range(3) for j in range(3)):
            sys.exit(f"{nick}: compositor matrix {got} differs from the reference {want}")
    rects = [w["rect"] for w in state.get("windows", []) if w.get("app_id") == "org.tuna.ColorFilterProbe"]
    if len(rects) != 1:
        sys.exit(f"expected one probe window, found {len(rects)}")
    x, y, w, h = rects[0]
    image = Image.open(png).convert("RGB")
    report = []
    for i, rgb in enumerate(BANDS):
        cx = int(x + w * (i + 0.5) / len(BANDS))
        cy = int(y + h / 2)
        pixels = [image.getpixel((cx + dx, cy + dy)) for dx in range(-8, 9, 4) for dy in range(-8, 9, 4)]
        want = expected(nick, rgb)
        for got in pixels:
            if any(abs(got[k] - want[k]) > TOLERANCE for k in range(3)):
                sys.exit(f"{nick}: band {rgb} at ({cx},{cy}) drew {got}, want {want} (±{TOLERANCE})")
        report.append(f"{rgb}->{pixels[0]}")
    print(" ".join(report))


if __name__ == "__main__":
    main()
