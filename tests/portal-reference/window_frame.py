#!/usr/bin/env python3
"""Verify the PNG decoded by the window-only PipeWire consumer."""
import json
import sys

SOURCE = (0xd8, 0x24, 0xa1)
DECOY = (0x18, 0xb9, 0x67)


def check_frame(width, height, stride, channels, pixels):
    if not (0 < width < 1280 and 0 < height < 800):
        raise ValueError(f"expected a window-sized frame, got {width}x{height}")

    selected = decoy = samples = 0
    # The fixture paints solid backgrounds. Sample throughout the frame,
    # not just the center, to catch monitor crops and unrelated content.
    for y in range(0, height, max(1, height // 64)):
        for x in range(0, width, max(1, width // 64)):
            start = y * stride + x * channels
            pixel = pixels[start:start + 3]
            selected += all(abs(p - c) <= 8 for p, c in zip(pixel, SOURCE, strict=True))
            decoy += all(abs(p - c) <= 8 for p, c in zip(pixel, DECOY, strict=True))
            samples += 1
    if selected * 10 < samples or decoy:
        raise ValueError(f"wrong window pixels: source={selected}, decoy={decoy}, samples={samples}")
    return {"width": width, "height": height, "source_samples": selected,
            "decoy_samples": decoy, "samples": samples}


if __name__ == "__main__":
    import gi

    gi.require_version("GdkPixbuf", "2.0")
    from gi.repository import GdkPixbuf

    frame = GdkPixbuf.Pixbuf.new_from_file(sys.argv[1])
    print(json.dumps(check_frame(frame.get_width(), frame.get_height(), frame.get_rowstride(),
                                 frame.get_n_channels(), frame.get_pixels()), indent=2))
