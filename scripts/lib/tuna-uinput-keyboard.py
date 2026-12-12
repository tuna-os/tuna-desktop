#!/usr/bin/env python3
"""Emulated keyboard for tuna-drm-smoke's D-OVERVIEW-EXIT and D-KEYBOARD-LEDS.

Creates, through uinput, a plain USB keyboard (every key code below 256,
and Num, Caps and Scroll Lock LEDs), so udev marks it ID_INPUT_KEYBOARD
and libinput hands its keys to the compositor as a real keyboard's and
drives its LEDs as a real keyboard's. While it runs, the text console's
keyboard is off (K_OFF), as in a graphical session (see quiet_console).

Run as root (uinput): takes the command fifo and the reply log as
arguments and opens both itself, so the caller needs no shell redirects
(which sudo would not apply). Reads one command per line and replies
"ok" or "error ..." per line, so a shell driver stays in lockstep (the
protocol of tuna-uinput-touchpad.py). Keys are evdev names without the
KEY_ prefix, case-insensitive (esc, leftmeta, l):

    tap KEY...      press the keys in order, release them in reverse
    plug            add a second keyboard ("Tuna Smoke Keyboard 2")
    tap2 KEY...     tap on the second keyboard
    leds            reply "leds FIRST SECOND": each keyboard's lit LEDs
                    as the kernel holds them (EVIOCGLED), comma-separated
                    names (numl, capsl, scrolll), "-" for none, "absent"
                    for a second keyboard not yet plugged
    quit
"""

import fcntl
import os
import struct
import sys
import time

from evdev import UInput, ecodes as e

NAME = "Tuna Smoke Keyboard"
SECOND = "Tuna Smoke Keyboard 2"
LEDS = {e.LED_NUML: "numl", e.LED_CAPSL: "capsl", e.LED_SCROLLL: "scrolll"}
# A key held for a human-length moment, so nothing reads it as a bounce.
HOLD = 0.03


def code(name):
    value = getattr(e, "KEY_" + name.upper(), None)
    if not isinstance(value, int):
        raise ValueError(f"unknown key {name}")
    return value


# linux/kd.h
KDGKBMODE = 0x4B44
KDSKBMODE = 0x4B45
K_OFF = 0x04


def quiet_console():
    """Turn the text console's keyboard off (K_OFF) as logind does for a
    graphical session's VT. A smoke session runs off any VT, so the
    console would otherwise take the emulated keys too, toggle its own
    lock state and light the keyboards' LEDs itself through the kernel's
    kbd-* LED triggers. Returns what restore_console needs, and a note."""
    try:
        fd = os.open("/dev/tty0", os.O_RDWR | os.O_NOCTTY)
    except OSError as error:
        return None, f"console keyboard left on ({error})"
    try:
        mode = struct.unpack("i", fcntl.ioctl(fd, KDGKBMODE, struct.pack("i", 0)))[0]
        fcntl.ioctl(fd, KDSKBMODE, K_OFF)
    except OSError as error:
        os.close(fd)
        return None, f"console keyboard left on ({error})"
    return (fd, mode), "console keyboard off"


def restore_console(saved):
    if saved is None:
        return
    fd, mode = saved
    try:
        fcntl.ioctl(fd, KDSKBMODE, mode)
    finally:
        os.close(fd)


def lit(device):
    """The LEDs the kernel holds lit for a uinput device: libinput's
    led_update writes EV_LED to the event node, which sets them."""
    names = [LEDS[led] for led in sorted(device.device.leds()) if led in LEDS]
    return ",".join(names) or "-"


def main():
    # The command fifo and the reply log as arguments, opened here, so the
    # caller needs no shell redirects (which sudo would not apply): the
    # driver passes two paths and keeps no file descriptors itself.
    _program, fifo_path, log_path = sys.argv
    log = open(log_path, "w", opener=lambda path, flags: os.open(path, flags, 0o644))
    def say(text):
        print(text, file=log, flush=True)
    keys = sorted({v for k, v in vars(e).items() if k.startswith("KEY_") and isinstance(v, int) and v < 256})
    capabilities = {e.EV_KEY: keys, e.EV_LED: sorted(LEDS)}
    keyboard = UInput(capabilities, name=NAME, vendor=0x1, product=0x1, bustype=e.BUS_USB)
    console, note = quiet_console()
    say(note)
    try:
        run(keyboard, capabilities, fifo_path, say)
    finally:
        restore_console(console)


def run(keyboard, capabilities, fifo_path, say):
    second = None
    # libinput opens the node once udev announces it.
    time.sleep(0.5)
    say("ready")
    with open(fifo_path) as commands:
        for line in commands:
            words = line.split()
            if not words:
                continue
            if words[0] == "quit":
                break
            try:
                if words[0] == "plug" and second is None:
                    second = UInput(capabilities, name=SECOND, vendor=0x1, product=0x2,
                                    bustype=e.BUS_USB)
                    say("ok")
                    continue
                if words[0] == "leds":
                    say(f"leds {lit(keyboard)} {lit(second) if second else 'absent'}")
                    continue
                target = {"tap": keyboard, "tap2": second}.get(words[0])
                if target is None or len(words) < 2:
                    raise ValueError(f"unknown command {line.strip()}")
                codes = [code(word) for word in words[1:]]
                for value in codes:
                    target.write(e.EV_KEY, value, 1)
                    target.syn()
                    time.sleep(HOLD)
                for value in reversed(codes):
                    target.write(e.EV_KEY, value, 0)
                    target.syn()
                    time.sleep(HOLD)
                say("ok")
            except Exception as error:  # reported to the driver, never fatal
                say(f"error {error}")
    if second is not None:
        second.close()
    keyboard.close()


if __name__ == "__main__":
    main()
