"""Compare an app's selected-area screenshot, or the color it picked, with the
screen it was taken from.

Images are (width, height, rgb bytes, 3 per pixel, no padding)."""

# The screenshot UI draws its 2px frame and its corner handles (24px discs
# on a 2px wider shadow) over the area; only what lies inside is compared.
INSET = 16


def crop(image, x, y, width, height):
    """The `width`x`height` area of `image` at (`x`, `y`)."""
    full_width, full_height, data = image
    if x < 0 or y < 0 or width < 1 or height < 1 or x + width > full_width or y + height > full_height:
        raise ValueError(f"area {(x, y, width, height)} is outside {full_width}x{full_height}")
    rows = (data[3 * (row * full_width + x):3 * (row * full_width + x + width)]
            for row in range(y, y + height))
    return width, height, b"".join(rows)


def pixel(image, x, y):
    """The (red, green, blue) bytes of `image` at (`x`, `y`)."""
    return tuple(crop(image, x, y, 1, 1)[2])


def check_color(color, wanted, tolerance=1):
    """Require the portal's `color` (three doubles, 0 to 1) to be the pixel
    `wanted` (three bytes), each channel within `tolerance` of 255."""
    if len(color) != 3 or not all(0 <= channel <= 1 for channel in color):
        raise ValueError(f"{color} is not a color")
    if any(abs(channel * 255 - byte) > tolerance + 1e-6 for channel, byte in zip(color, wanted)):
        raise ValueError(f"picked {color}, but the screen has {wanted}")


def difference(a, b):
    """Mean absolute channel difference of two images of one size."""
    if a[:2] != b[:2] or len(a[2]) != len(b[2]):
        raise ValueError(f"sizes differ: {a[:2]} and {b[:2]}")
    return sum(abs(x - y) for x, y in zip(a[2], b[2])) / len(a[2])


def check_area(shot, screen, area, tolerance=4.0, shift=40):
    """Require `shot` to be exactly `area` (x, y, width, height) of
    `screen`. The same pixels `shift` px to the side must not match, so a
    plain backdrop or a wrong offset cannot pass."""
    x, y, width, height = area
    if shot[:2] != (width, height):
        raise ValueError(f"the picture is {shot[0]}x{shot[1]}, the selected area {width}x{height}")
    inner = width - 2 * INSET - shift, height - 2 * INSET
    taken = crop(shot, INSET, INSET, *inner)
    selected = difference(taken, crop(screen, x + INSET, y + INSET, *inner))
    beside = difference(taken, crop(screen, x + INSET + shift, y + INSET, *inner))
    if selected > tolerance:
        raise ValueError(f"the picture is not the selected area (mean difference {selected:.2f})")
    if beside <= selected + 1:
        raise ValueError(f"the area is too plain to tell its place (mean difference {beside:.2f} beside it)")
    return {"selected": selected, "beside": beside}
