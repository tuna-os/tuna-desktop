#!/usr/bin/env python3
"""Read what a card's primary planes scan out from the kernel (D-DIRECT-SCANOUT, #1045).

Usage: drm_primary_plane.py [--overlay] /dev/dri/cardN DEBUGFS_STATE

Prints JSON: a list of {"plane": id, "crtc": "crtc-0"|null, "fb": id,
"size": [w, h]|null, "pitch": bytes|null}, one per plane whose KMS `type`
property is Primary, from the DRM debugfs `state` file. The pitch is the
framebuffer's first plane's: it tells a client's buffer from the
compositor's when the client pads its rows. Run it as root: debugfs is
root's. With --overlay, the same for the overlay planes (D-OVERLAY-PLANES,
#3503).
"""

import json
import re
import sys

import drm_cursor_plane

DRM_PLANE_TYPE_OVERLAY = 0
DRM_PLANE_TYPE_PRIMARY = 1


def parse_state(text):
    """{plane id: row} from a debugfs `state` file (drm_atomic_print_new_state)."""
    planes = {}
    row = None
    for line in text.splitlines():
        header = re.match(r"(\w+)\[(\d+)\]:", line)
        if header:
            row = None
            if header[1] == "plane":
                plane = int(header[2])
                row = planes[plane] = {"plane": plane, "crtc": None, "fb": 0, "size": None, "pitch": None}
            continue
        # The plane's own fields are indented once, its framebuffer's more.
        field = re.match(r"\t+(crtc|fb|size|pitch\[0\])=(.*)", line)
        if row is None or not field:
            continue
        key, value = field.groups()
        if key == "crtc":
            row["crtc"] = None if value == "(null)" else value
        elif key == "size":
            # The buffer object below the framebuffer has a size too, in bytes.
            if "x" in value:
                row["size"] = [int(side) for side in value.split("x")]
        elif key == "fb":
            row["fb"] = int(value)
        else:
            row["pitch"] = int(value)
    return planes


def primary_planes(ids, text, kind="primary"):
    planes = parse_state(text)
    missing = [plane for plane in ids if plane not in planes]
    if not ids or missing:
        raise ValueError(f"the debugfs state lists no {kind} plane {missing}")
    return [planes[plane] for plane in ids]


def overlay_planes(ids, text):
    return primary_planes(ids, text, "overlay")


def main():
    args = sys.argv[1:]
    overlay = args[:1] == ["--overlay"]
    if overlay:
        del args[0]
    if len(args) != 2:
        raise SystemExit(__doc__)
    with open(args[1], encoding="utf-8") as stream:
        text = stream.read()
    kind, read = ((DRM_PLANE_TYPE_OVERLAY, overlay_planes) if overlay
                  else (DRM_PLANE_TYPE_PRIMARY, primary_planes))
    try:
        ids = drm_cursor_plane.plane_ids(args[0], kind)
        print(json.dumps(read(ids, text)))
    except ValueError as error:
        raise SystemExit(f"drm_primary_plane: {error}")


if __name__ == "__main__":
    main()
