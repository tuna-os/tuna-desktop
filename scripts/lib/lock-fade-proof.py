#!/usr/bin/env python3
"""Check a manual lock's short-lightbox fade against GNOME 51.

gnome-shell 51.0 js/ui/screenShield.js, for `lock(true)` (Super+L, the
menu's Lock, org.gnome.ScreenSaver.Lock): once the curtain lands,
`_lockScreenShown` takes a beat of MANUAL_FADE_TIME (a GLib timeout,
never adjusted), then `_activateFade(this._shortLightbox,
MANUAL_FADE_TIME)` eases the black lightbox (lightbox.js `lightOn`,
fadeFactor 1, EASE_OUT_QUAD) over an adjusted MANUAL_FADE_TIME; the
screen saver goes active when it ends (`_onShortLightbox`).

tuna-gtk-shell-proof samples the compositor's frozen animation clock and
the nested window's pixels; this recomputes what GNOME draws, apart from
the compositor:

  lock-fade-proof.py alpha ELAPSED [FADE]   the lightbox opacity ELAPSED
                                            ms after the curtain landed
                                            (FADE: the adjusted fade, ms)
  lock-fade-proof.py shade "R G B" "R G B" ALPHA
                                            the first pixel is the second
                                            (the landed lock screen) under
                                            black at ALPHA
"""
import argparse
import sys

MANUAL_FADE_TIME = 300
# 8-bit channels, blended and read back through the nested window.
TOLERANCE = 4


def ease_out_quad(t):
    t = min(max(t, 0.0), 1.0)
    return 1 - (1 - t) * (1 - t)


def alpha(elapsed, fade=MANUAL_FADE_TIME):
    """The short lightbox's opacity `elapsed` ms after the curtain landed."""
    since = elapsed - MANUAL_FADE_TIME
    if since < 0:
        return 0.0
    if fade <= 0:
        return 1.0
    return ease_out_quad(since / fade)


def rgb(text):
    values = [int(v) for v in text.split()]
    if len(values) != 3:
        raise ValueError(f"not an RGB triple: {text!r}")
    return values


def shade(pixel, landed, opacity):
    """Whether `pixel` is `landed` under black at `opacity`; the expected
    pixel either way."""
    want = [round(c * (1 - opacity)) for c in landed]
    return all(abs(p - w) <= TOLERANCE for p, w in zip(pixel, want)), want


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("command", choices=["alpha", "shade"])
    ap.add_argument("args", nargs="+")
    a = ap.parse_args(argv)
    if a.command == "alpha":
        fade = float(a.args[1]) if len(a.args) > 1 else MANUAL_FADE_TIME
        print(f"{alpha(float(a.args[0]), fade):.4f}")
        return 0
    pixel, landed, opacity = rgb(a.args[0]), rgb(a.args[1]), float(a.args[2])
    # Opacity 0 darkens nothing, so there is no black to tell apart: the
    # lit-off lock screen is the landed one even when that is dark.
    if 0 < opacity < 1 and max(landed) - round(max(landed) * (1 - opacity)) <= 2 * TOLERANCE:
        raise SystemExit(f"the landed lock screen {landed} is too dark to measure "
                         f"black at {opacity}")
    ok, want = shade(pixel, landed, opacity)
    if not ok:
        raise SystemExit(f"pixel {pixel} is not the lock screen {landed} under "
                         f"black at {opacity}: want {want}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
