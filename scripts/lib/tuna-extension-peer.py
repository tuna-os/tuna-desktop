#!/usr/bin/env python3
"""An extension that behaves as badly as its first argument says.

Tuna's shells start it like any other (docs/extensions.md). MODE is one of

- good: a panel button named after the second argument, and nothing bad;
- show: also a menu in the panel, a toggle with one, and an answer to every search;
- mark-TONE-BADGE: marks the power button, with a badge that is "none", "dot" or a number;
- hang: draws, then never answers again;
- flood: sends thousands of messages at once;
- crash: draws, then exits;
- undeclared: draws a quick settings toggle, which its manifest has to leave out;
- stranger: says that it is another extension;
- garbage: a frame that isn't JSON;
- huge: a frame over the limit;
- silent: never says hello.

Every start appends a line to the file in the third argument, together with the descriptors that
the shell left open for it.

Usage: tuna-extension-peer.py MODE LABEL LOG
"""

import json
import os
import socket
import struct
import sys
import time

MODE, LABEL, LOG = sys.argv[1:4]


ICON = "face-smile-symbolic"
# One of each kind of row; those of a toggle's menu have separators too.
ROWS = [
    {"kind": "header", "label": "Devices"},
    {"id": "one", "label": "Pixel 8", "icon": "phone-symbolic", "checked": True, "kind": "radio"},
    {"id": "two", "label": "Galaxy Tab", "kind": "radio"},
    {"id": "switch", "label": "Conversation", "subtitle": "Lowers the sound", "kind": "switch", "checked": True},
    {"id": "progress", "label": "photo.jpg", "kind": "progress", "fraction": 0.4},
    {"id": "more", "label": "Exit Nodes", "kind": "submenu"},
    {"id": "node", "label": "Toronto", "parent": "more"},
    {"id": "grey", "label": "Not Now", "sensitive": False},
    {"id": "settings", "label": "Settings"},
]


def descriptors():
    found = []
    for name in sorted(os.listdir("/proc/self/fd"), key=int):
        try:
            found.append(f"{name}={os.readlink('/proc/self/fd/' + name)}")
        except OSError:
            pass  # The listing's own.
    return " ".join(found)


def main():
    with open(LOG, "a", encoding="utf-8") as log:
        print(MODE, os.getpid(), descriptors(), file=log)
    with socket.socket(fileno=0) as stream, stream.makefile("rwb") as channel:
        def raw(data):
            channel.write(struct.pack(">I", len(data)) + data)
            channel.flush()

        def send(kind, **fields):
            raw(json.dumps({"type": kind, **fields}).encode())

        def draw(label):
            send("set-indicator", key="peer", icon=ICON, label=label)

        if MODE == "silent":
            time.sleep(3600)
        own = os.environ["TUNA_EXTENSION_ID"]
        send("hello", api=1, id="org.tuna.extensions.Other" if MODE == "stranger" else own)
        while header := channel.read(4):
            (length,) = struct.unpack(">I", header)
            event = json.loads(channel.read(length))
            if event["type"] == "welcome":
                draw(LABEL)
                if MODE == "show":
                    send("set-panel-menu", key="menu", icon=ICON, label="Menu", tooltip="Peer menu", items=ROWS,
                         placement={"box": "left", "position": 1})
                    send("set-toggle", key="toggle", title=LABEL, subtitle="Connected", icon=ICON, active=True,
                         items=[*ROWS[:4], {"kind": "separator"}, *ROWS[4:]])
                if MODE.startswith("mark-"):
                    _, tone, badge = MODE.split("-")
                    badge = {"badge": int(badge) if badge.isdigit() else badge} if badge != "none" else {}
                    send("set-decoration", key="mark", anchor="quick-settings-power", tone=tone, **badge)
                if MODE == "hang":
                    time.sleep(3600)
                elif MODE == "flood":
                    for turn in range(5000):
                        draw(f"{LABEL} {turn}")
                elif MODE == "crash":
                    time.sleep(0.5)
                    sys.exit(1)
                elif MODE == "undeclared":
                    send("set-toggle", key="t", title=LABEL, icon=ICON, active=True)
                elif MODE == "garbage":
                    raw(b"{")
                elif MODE == "huge":
                    raw(b" " * (64 * 1024 + 1))
            elif event["type"] == "search":
                send("search-results", serial=event["serial"], results=[
                    {"id": str(n), "label": f"Result {n}", "subtitle": "From an extension", "icon": ICON}
                    for n in (1, 2)])
            elif event["type"] == "ping":
                send("pong", serial=event["serial"])
            elif event["type"] == "shutdown":
                break


if __name__ == "__main__":
    try:
        main()
    except (BrokenPipeError, ConnectionResetError):
        pass  # The shell hung up, as it should.
