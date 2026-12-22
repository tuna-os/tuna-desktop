#!/usr/bin/env python3
"""Check rendered Night Light framebuffer and cursor pixels against GNOME 51 / colord.

Independent reference for colord 1.4.7 `cd-color.c` (`blackbody_data_d65plankian`,
1000..10000 K in 100 K steps with linear interpolation, matching mutter 51.0
`meta-color-profile.c`).
"""
import argparse
import hashlib
import json
from pathlib import Path

# colord 1.4.7 cd-color.c `blackbody_data_d65plankian` (1000 K .. 10000 K).
BLACKBODY_PLANCKIAN = (
    (1.0000, 0.1817, 0.0000),
    (1.0000, 0.2550, 0.0000),
    (1.0000, 0.3094, 0.0000),
    (1.0000, 0.3536, 0.0000),
    (1.0000, 0.3909, 0.0000),
    (1.0000, 0.4232, 0.0000),
    (1.0000, 0.4516, 0.0000),
    (1.0000, 0.4768, 0.0000),
    (1.0000, 0.4992, 0.0000),
    (1.0000, 0.5194, 0.0000),
    (1.0000, 0.5436, 0.0868),
    (1.0000, 0.5662, 0.1407),
    (1.0000, 0.5873, 0.1836),
    (1.0000, 0.6072, 0.2214),
    (1.0000, 0.6260, 0.2559),
    (1.0000, 0.6437, 0.2882),
    (1.0000, 0.6605, 0.3187),
    (1.0000, 0.6765, 0.3479),
    (1.0000, 0.6916, 0.3758),
    (1.0000, 0.7060, 0.4027),
    (1.0000, 0.7198, 0.4286),
    (1.0000, 0.7329, 0.4537),
    (1.0000, 0.7454, 0.4779),
    (1.0000, 0.7574, 0.5015),
    (1.0000, 0.7689, 0.5243),
    (1.0000, 0.7799, 0.5464),
    (1.0000, 0.7904, 0.5679),
    (1.0000, 0.8005, 0.5888),
    (1.0000, 0.8102, 0.6092),
    (1.0000, 0.8196, 0.6289),
    (1.0000, 0.8285, 0.6482),
    (1.0000, 0.8372, 0.6669),
    (1.0000, 0.8455, 0.6851),
    (1.0000, 0.8535, 0.7028),
    (1.0000, 0.8612, 0.7201),
    (1.0000, 0.8686, 0.7369),
    (1.0000, 0.8758, 0.7533),
    (1.0000, 0.8827, 0.7692),
    (1.0000, 0.8893, 0.7848),
    (1.0000, 0.8958, 0.7999),
    (1.0000, 0.9020, 0.8147),
    (1.0000, 0.9096, 0.8284),
    (1.0000, 0.9171, 0.8419),
    (1.0000, 0.9244, 0.8552),
    (1.0000, 0.9316, 0.8684),
    (1.0000, 0.9385, 0.8813),
    (1.0000, 0.9454, 0.8940),
    (1.0000, 0.9520, 0.9066),
    (1.0000, 0.9585, 0.9189),
    (1.0000, 0.9649, 0.9311),
    (1.0000, 0.9711, 0.9431),
    (1.0000, 0.9771, 0.9548),
    (1.0000, 0.9831, 0.9664),
    (1.0000, 0.9888, 0.9778),
    (1.0000, 0.9945, 0.9890),
    (1.0000, 1.0000, 1.0000),
    (0.9895, 0.9935, 1.0000),
    (0.9794, 0.9872, 1.0000),
    (0.9698, 0.9812, 1.0000),
    (0.9605, 0.9754, 1.0000),
    (0.9516, 0.9698, 1.0000),
    (0.9430, 0.9644, 1.0000),
    (0.9348, 0.9592, 1.0000),
    (0.9269, 0.9542, 1.0000),
    (0.9193, 0.9494, 1.0000),
    (0.9119, 0.9447, 1.0000),
    (0.9049, 0.9402, 1.0000),
    (0.8981, 0.9358, 1.0000),
    (0.8915, 0.9316, 1.0000),
    (0.8852, 0.9275, 1.0000),
    (0.8791, 0.9236, 1.0000),
    (0.8732, 0.9197, 1.0000),
    (0.8674, 0.9160, 1.0000),
    (0.8619, 0.9125, 1.0000),
    (0.8566, 0.9090, 1.0000),
    (0.8514, 0.9056, 1.0000),
    (0.8464, 0.9023, 1.0000),
    (0.8415, 0.8991, 1.0000),
    (0.8368, 0.8960, 1.0000),
    (0.8323, 0.8930, 1.0000),
    (0.8278, 0.8901, 1.0000),
    (0.8235, 0.8873, 1.0000),
    (0.8194, 0.8845, 1.0000),
    (0.8153, 0.8818, 1.0000),
    (0.8114, 0.8792, 1.0000),
    (0.8075, 0.8767, 1.0000),
    (0.8038, 0.8742, 1.0000),
    (0.8002, 0.8718, 1.0000),
    (0.7967, 0.8694, 1.0000),
    (0.7932, 0.8671, 1.0000),
    (0.7898, 0.8649, 1.0000),
)


def blackbody_rgb(kelvin):
    """colord's Planckian blackbody RGB gains for `kelvin` (clamped 1000..10000)."""
    temp = max(1000, min(10000, int(kelvin)))
    quot = temp // 100 - 10
    rem = temp % 100
    a = BLACKBODY_PLANCKIAN[quot]
    if rem == 0:
        return a
    b = BLACKBODY_PLANCKIAN[quot + 1]
    t = rem / 100.0
    return tuple(a[c] + (b[c] - a[c]) * t for c in range(3))


def transform_rgb(rgb, kelvin):
    gains = blackbody_rgb(kelvin)
    return tuple(c * g for c, g in zip(rgb, gains))


def verify_regions(
    baseline,
    current,
    regions,
    kelvin,
    *,
    tolerance=2,
    required_kinds=frozenset(("window", "cursor")),
):
    assert 1000 <= kelvin <= 10000
    assert baseline.size == current.size, (baseline.size, current.size)
    assert {r["kind"] for r in regions} >= required_kinds, (
        f"missing required region kinds {sorted(required_kinds)}"
    )
    names = [r["name"] for r in regions]
    assert len(set(names)) == len(names)
    gains = blackbody_rgb(kelvin)
    results = []
    for region in regions:
        x, y, w, h = region["rect"]
        assert all(type(v) is int for v in region["rect"])
        assert w >= 2 and h >= 2 and x >= 0 and y >= 0
        assert x + w <= baseline.width and y + h <= baseline.height
        expected_base = region.get("baseline")
        count, max_error, max_channel = 0, 0, 0
        for py in range(y, y + h):
            for px in range(x, x + w):
                before = baseline.getpixel((px, py))[:3]
                after = current.getpixel((px, py))[:3]
                if expected_base is not None:
                    base_err = max(abs(a - b) for a, b in zip(before, expected_base))
                    assert base_err <= tolerance, (
                        region["name"],
                        px,
                        py,
                        before,
                        expected_base,
                    )
                max_channel = max(max_channel, max(before))
                expected = tuple(c * g for c, g in zip(before, gains))
                error = max(abs(a - e) for a, e in zip(after, expected))
                max_error = max(error, max_error)
                assert error <= tolerance, (
                    region["name"],
                    px,
                    py,
                    before,
                    after,
                    expected,
                    error,
                )
                count += 1
        assert max_channel >= 100, (region["name"], "baseline too dark to distinguish tint")
        results.append(
            {
                "name": region["name"],
                "kind": region["kind"],
                "rect": region["rect"],
                "pixels": count,
                "maximum_error": max_error,
            }
        )
    return {
        "kelvin": kelvin,
        "gains": list(gains),
        "tolerance": tolerance,
        "regions": results,
    }


def verify_untinted(baseline, screenshot, rect, *, tolerance=2, expected_base=None):
    return verify_regions(
        baseline,
        screenshot,
        [
            {
                "name": "screenshot-untinted",
                "kind": "window",
                "rect": rect,
                **({"baseline": expected_base} if expected_base is not None else {}),
            }
        ],
        6500,
        tolerance=tolerance,
        required_kinds=frozenset(("window",)),
    )


def main():
    from PIL import Image

    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_check = sub.add_parser("check")
    p_check.add_argument("baseline", type=Path)
    p_check.add_argument("current", type=Path)
    p_check.add_argument("--regions", type=Path, required=True)
    p_check.add_argument("--kelvin", type=int, required=True)
    p_check.add_argument("--tolerance", type=int, default=2)
    p_check.add_argument("--required-kinds", default="window,cursor")
    p_check.add_argument("--receipt", type=Path)

    p_shot = sub.add_parser("untinted")
    p_shot.add_argument("baseline", type=Path)
    p_shot.add_argument("screenshot", type=Path)
    p_shot.add_argument("--rect", required=True, help="x,y,w,h")
    p_shot.add_argument("--tolerance", type=int, default=2)
    p_shot.add_argument("--receipt", type=Path)

    args = parser.parse_args()
    if args.cmd == "check":
        regions = json.loads(args.regions.read_text())
        required = frozenset(k for k in args.required_kinds.split(",") if k)
        with Image.open(args.baseline) as a, Image.open(args.current) as b:
            receipt = verify_regions(
                a.convert("RGB"),
                b.convert("RGB"),
                regions,
                args.kelvin,
                tolerance=args.tolerance,
                required_kinds=required,
            )
        receipt["baseline_sha256"] = hashlib.sha256(args.baseline.read_bytes()).hexdigest()
        receipt["current_sha256"] = hashlib.sha256(args.current.read_bytes()).hexdigest()
    else:
        rect = [int(v) for v in args.rect.split(",")]
        with Image.open(args.baseline) as a, Image.open(args.screenshot) as b:
            receipt = verify_untinted(
                a.convert("RGB"),
                b.convert("RGB"),
                rect,
                tolerance=args.tolerance,
            )
        receipt["baseline_sha256"] = hashlib.sha256(args.baseline.read_bytes()).hexdigest()
        receipt["screenshot_sha256"] = hashlib.sha256(args.screenshot.read_bytes()).hexdigest()

    if args.receipt:
        args.receipt.write_text(json.dumps(receipt, indent=2) + "\n")
    print(json.dumps(receipt))


if __name__ == "__main__":
    main()
