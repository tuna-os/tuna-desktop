#!/usr/bin/env python3
"""Compare the cursor Tuna drew against GNOME 51's own sprite (#1523).

REFERENCE is a sprite GNOME Shell 51 rendered (tests/gnome-reference/cursor,
a straight-alpha PNG of its premultiplied ARGB32 surface). It is composed
over BACKGROUND (the solid probe window under the pointer) the way the
compositor blends a premultiplied image, then compared pixel by pixel with
the capture at the pointer minus the hotspot. A 2 px ring around the
sprite must be the background, so a larger or displaced image fails too.

With a capture path it reads the pointer from xdotool and retries scrot
for up to 10 seconds (the frame may still be on its way).
"""
import argparse
import json
from pathlib import Path
import subprocess
import time
from PIL import Image

RING = 2


def expected(reference, background):
    """REFERENCE over BACKGROUND, premultiplied source-over in 8 bits."""
    out = []
    for r, g, b, a in reference.convert("RGBA").getdata():
        # Cairo's PNG writer unpremultiplied with rounding; undo it.
        premultiplied = [(c * a + 127) // 255 for c in (r, g, b)]
        out.append(tuple(min(255, p + (bg * (255 - a) + 127) // 255)
                         for p, bg in zip(premultiplied, background)))
    image = Image.new("RGB", reference.size)
    image.putdata(out)
    return image


def verify(capture, x, y, reference, hot, background, tolerance):
    left, top = x - hot[0], y - hot[1]
    w, h = reference.size
    assert left >= RING and top >= RING, "sprite too close to the capture edge"
    assert left + w + RING <= capture.width and top + h + RING <= capture.height
    want = expected(reference, background)
    got = capture.convert("RGB").crop((left, top, left + w, top + h))
    worst, differing = 0, 0
    for a, b in zip(got.getdata(), want.getdata()):
        d = max(abs(p - q) for p, q in zip(a, b))
        worst = max(worst, d)
        differing += d > tolerance
    ring = capture.convert("RGB").crop((left - RING, top - RING, left + w + RING, top + h + RING))
    stray = [(px, py) for py in range(ring.height) for px in range(ring.width)
             if (px < RING or py < RING or px >= w + RING or py >= h + RING)
             and max(abs(p - q) for p, q in zip(ring.getpixel((px, py)), background)) > tolerance]
    assert not stray, f"drawn outside GNOME's {w}x{h} sprite at {stray[:4]}"
    assert differing == 0, f"{differing} of {w * h} pixels differ by more than {tolerance} (worst {worst})"
    return {"pointer_root": [x, y], "sprite_root": [left, top], "size": [w, h],
            "hotspot": hot, "max_difference": worst, "tolerance": tolerance}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("png", type=Path, help="where to write the capture")
    parser.add_argument("reference", type=Path)
    parser.add_argument("manifest_key", help="SHAPE-SCALE in the reference manifest")
    parser.add_argument("rgb", help="comma-separated background RGB bytes")
    parser.add_argument("--tolerance", type=int, default=2)
    args = parser.parse_args()
    background = tuple(int(v) for v in args.rgb.split(","))
    manifest = json.loads((args.reference.parent / "manifest.json").read_text())
    entry = manifest["shapes"][args.manifest_key]
    reference = Image.open(args.reference)
    assert list(reference.size) == [entry["width"], entry["height"]]
    location = dict(line.split("=", 1) for line in subprocess.check_output(
        ["xdotool", "getmouselocation", "--shell"], text=True, timeout=5).splitlines())
    x, y = int(location["X"]), int(location["Y"])
    deadline = time.monotonic() + 10
    while True:
        subprocess.run(["scrot", "-o", str(args.png)], check=True, timeout=5)
        try:
            with Image.open(args.png) as capture:
                receipt = verify(capture, x, y, reference, entry["hot"], background, args.tolerance)
            break
        except AssertionError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.25)
    receipt["reference"] = str(args.reference)
    args.png.with_suffix(".json").write_text(json.dumps(receipt, indent=2) + "\n")
    print(json.dumps(receipt))
