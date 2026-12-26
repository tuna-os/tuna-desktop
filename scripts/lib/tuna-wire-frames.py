#!/usr/bin/env python3
"""Print the `wl_surface.frame` callbacks a WAYLAND_DEBUG=client log never saw
answered, as `surface:callback` pairs, or `none` (#3241).

Usage: tuna-wire-frames.py LOG
"""

import re
import sys

REQUEST = re.compile(r"-> (wl_surface[#@]\d+)\.frame\(new id (wl_callback[#@]\d+)\)")
DONE = re.compile(r"(wl_callback[#@]\d+)\.done\(")


def outstanding(lines):
    pending = {}
    for line in lines:
        if match := REQUEST.search(line):
            pending[match[2]] = match[1]
        elif match := DONE.search(line):
            pending.pop(match[1], None)
    return [f"{surface}:{callback}" for callback, surface in pending.items()]


def main():
    with open(sys.argv[1], encoding="utf-8", errors="replace") as log:
        print(" ".join(outstanding(log)) or "none")


if __name__ == "__main__":
    main()
