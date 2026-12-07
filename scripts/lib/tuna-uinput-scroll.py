#!/usr/bin/env python3
"""Scrolling devices for G-SCROLL-PARITY (scripts/tuna-scroll-parity-proof).

Creates, through uinput, the scrolling hardware the proof compares Mutter
51 and Tuna Desktop on, each as the kernel presents it:

  touchpad  himachal's FocalTech FTCS0038:00 2808:0106 I2C HID clickpad
            (113 x 70 mm, 13 units/mm, five MT slots, no pressure; the
            `libinput record` description of the real device), so
            libinput applies the same touchpad code paths and quirks
  wheel     a mouse with a classic REL_WHEEL/REL_HWHEEL (one 15 degree
            detent per event, value120 120)
  hires     a mouse with REL_WHEEL_HI_RES/REL_HWHEEL_HI_RES as well
            (Logitech HID++ and most current mice): fractions of a detent,
            the legacy REL_WHEEL once per full detent, as the kernel sends

Runs as root (uinput) and reads one command per line on stdin, replying
"ok" or "error ..." per line, so the driver stays in lockstep:

  nudge                       move the wheel mouse 100 units down-right
                              (the pointer enters the window under it)
  scroll DX DY MS [HOLD]      two fingers rest, travel DX, DY mm (right,
                              down positive) over MS ms at the sensor's
                              ~100 Hz, rest HOLD ms (default 0), lift
  wheel AXIS N [GAP]          N classic detents (negative: up/left) on
                              AXIS v or h, GAP ms apart (default 80)
  hires AXIS STEP COUNT [GAP] COUNT hi-res events of STEP value120 units,
                              with the legacy event at every full detent
  quit
"""

import sys
import time

from evdev import AbsInfo, UInput, ecodes as e

TOUCHPAD_NAME = "FTCS0038:00 2808:0106 Touchpad"
# BUS_I2C, FocalTech, as `libinput record` reports the real device.
TOUCHPAD_ID = dict(bustype=0x18, vendor=0x2808, product=0x0106, version=0x0100)
MAX_X, MAX_Y, RES = 1481, 911, 13
SLOTS = 5
FINGER_SPACING_MM = 20.0
REPORT_INTERVAL = 0.01
TOOLS = {1: e.BTN_TOOL_FINGER, 2: e.BTN_TOOL_DOUBLETAP, 3: e.BTN_TOOL_TRIPLETAP,
         4: e.BTN_TOOL_QUADTAP, 5: e.BTN_TOOL_QUINTTAP}


def create_touchpad():
    return UInput(
        {
            e.EV_KEY: [e.BTN_LEFT, e.BTN_TOUCH, *TOOLS.values()],
            e.EV_ABS: [
                (e.ABS_X, AbsInfo(0, 0, MAX_X, 0, 0, RES)),
                (e.ABS_Y, AbsInfo(0, 0, MAX_Y, 0, 0, RES)),
                (e.ABS_MT_SLOT, AbsInfo(0, 0, SLOTS - 1, 0, 0, 0)),
                (e.ABS_MT_POSITION_X, AbsInfo(0, 0, MAX_X, 0, 0, RES)),
                (e.ABS_MT_POSITION_Y, AbsInfo(0, 0, MAX_Y, 0, 0, RES)),
                (e.ABS_MT_TOOL_TYPE, AbsInfo(0, 0, 2, 0, 0, 0)),
                (e.ABS_MT_TRACKING_ID, AbsInfo(0, 0, 65535, 0, 0, 0)),
            ],
        },
        name=TOUCHPAD_NAME,
        input_props=[e.INPUT_PROP_POINTER, e.INPUT_PROP_BUTTONPAD],
        **TOUCHPAD_ID,
    )


def create_mouse(name, hires):
    rel = [e.REL_X, e.REL_Y, e.REL_WHEEL, e.REL_HWHEEL]
    if hires:
        rel += [e.REL_WHEEL_HI_RES, e.REL_HWHEEL_HI_RES]
    return UInput(
        {e.EV_KEY: [e.BTN_LEFT, e.BTN_RIGHT, e.BTN_MIDDLE], e.EV_REL: rel},
        name=name, bustype=e.BUS_USB, vendor=0x1d6b, product=0x0300 + hires,
    )


class Touchpad:
    def __init__(self):
        self.dev = create_touchpad()
        self.tracking = 0

    def _report(self, points):
        for slot, (x, y) in enumerate(points):
            self.dev.write(e.EV_ABS, e.ABS_MT_SLOT, slot)
            self.dev.write(e.EV_ABS, e.ABS_MT_POSITION_X, round(x))
            self.dev.write(e.EV_ABS, e.ABS_MT_POSITION_Y, round(y))
        self.dev.write(e.EV_ABS, e.ABS_X, round(points[0][0]))
        self.dev.write(e.EV_ABS, e.ABS_Y, round(points[0][1]))
        self.dev.syn()

    def scroll(self, dx_mm, dy_mm, ms, hold_ms=0):
        n = 2
        cx, cy = MAX_X / 2 - dx_mm * RES / 2, MAX_Y / 2 - dy_mm * RES / 2
        spacing = FINGER_SPACING_MM * RES
        points = [(cx + (i - (n - 1) / 2) * spacing, cy) for i in range(n)]
        for slot in range(n):
            self.dev.write(e.EV_ABS, e.ABS_MT_SLOT, slot)
            self.tracking += 1
            self.dev.write(e.EV_ABS, e.ABS_MT_TRACKING_ID, self.tracking)
            self.dev.write(e.EV_ABS, e.ABS_MT_TOOL_TYPE, 0)
        self.dev.write(e.EV_KEY, e.BTN_TOUCH, 1)
        self.dev.write(e.EV_KEY, TOOLS[n], 1)
        self._report(points)
        time.sleep(0.05)
        steps = max(1, round(ms / 1000 / REPORT_INTERVAL))
        for step in range(1, steps + 1):
            f = step / steps
            self._report([(x + dx_mm * RES * f, y + dy_mm * RES * f) for x, y in points])
            time.sleep(REPORT_INTERVAL)
        if hold_ms:
            time.sleep(hold_ms / 1000)
        for slot in range(n):
            self.dev.write(e.EV_ABS, e.ABS_MT_SLOT, slot)
            self.dev.write(e.EV_ABS, e.ABS_MT_TRACKING_ID, -1)
        self.dev.write(e.EV_KEY, e.BTN_TOUCH, 0)
        self.dev.write(e.EV_KEY, TOOLS[n], 0)
        self.dev.syn()


def main():
    touchpad = Touchpad()
    wheel = create_mouse("Tuna scroll-parity wheel mouse", False)
    hires = create_mouse("Tuna scroll-parity hi-res mouse", True)
    print("ready", flush=True)
    try:
        for line in sys.stdin:
            words = line.split()
            if not words:
                continue
            try:
                cmd, args = words[0], words[1:]
                if cmd == "quit":
                    print("ok", flush=True)
                    break
                if cmd == "nudge":
                    # Off the screen's top-left edge, where a compositor
                    # may start the pointer, towards the middle.
                    for _ in range(5):
                        wheel.write(e.EV_REL, e.REL_X, 20)
                        wheel.write(e.EV_REL, e.REL_Y, 20)
                        wheel.syn()
                        time.sleep(0.02)
                elif cmd == "scroll":
                    dx, dy, ms = float(args[0]), float(args[1]), float(args[2])
                    hold = float(args[3]) if len(args) > 3 else 0.0
                    touchpad.scroll(dx, dy, ms, hold)
                elif cmd == "wheel":
                    code = e.REL_WHEEL if args[0] == "v" else e.REL_HWHEEL
                    n, gap = int(args[1]), float(args[2]) if len(args) > 2 else 80.0
                    # REL_WHEEL is positive away from the user (up).
                    sign = -1 if (n > 0) == (args[0] == "v") else 1
                    for _ in range(abs(n)):
                        wheel.write(e.EV_REL, code, sign)
                        wheel.syn()
                        time.sleep(gap / 1000)
                elif cmd == "hires":
                    vertical = args[0] == "v"
                    step, count = int(args[1]), int(args[2])
                    gap = float(args[3]) if len(args) > 3 else 15.0
                    hi = e.REL_WHEEL_HI_RES if vertical else e.REL_HWHEEL_HI_RES
                    lo = e.REL_WHEEL if vertical else e.REL_HWHEEL
                    # Down (vertical) and right are positive here, as in
                    # wl_pointer; the kernel's vertical wheel is up-positive.
                    sign = -1 if vertical else 1
                    acc = 0
                    for _ in range(count):
                        hires.write(e.EV_REL, hi, sign * step)
                        acc += step
                        if abs(acc) >= 120:
                            hires.write(e.EV_REL, lo, sign * (1 if acc > 0 else -1))
                            acc -= 120 if acc > 0 else -120
                        hires.syn()
                        time.sleep(gap / 1000)
                else:
                    raise ValueError(f"unknown command {cmd}")
                print("ok", flush=True)
            except Exception as error:  # noqa: BLE001 - reported to the driver
                print(f"error {error}", flush=True)
    finally:
        for dev in (touchpad.dev, wheel, hires):
            dev.close()


if __name__ == "__main__":
    main()
