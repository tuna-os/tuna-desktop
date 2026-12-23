#!/usr/bin/env python3
"""Read what a card's primary planes scan out from the kernel (D-DIRECT-SCANOUT, #1045).

Usage: drm_primary_plane.py /dev/dri/cardN DEBUGFS_STATE

Prints JSON: a list of {"plane": id, "crtc": "crtc-0"|null, "fb": id,
"size": [w, h]|null, "pitch": bytes|null}, one per plane whose KMS `type`
property is Primary, from the DRM debugfs `state` file. The pitch is the
framebuffer's first plane's: it tells a client's buffer from the
compositor's when the client pads its rows. Run it as root: debugfs is
root's.
"""

import json
import re
import sys

import drm_cursor_plane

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
            row["size"] = [int(side) for side in value.split("x")]
        elif key == "fb":
            row["fb"] = int(value)
        else:
            row["pitch"] = int(value)
    return planes


def primary_planes(ids, text):
    planes = parse_state(text)
    missing = [plane for plane in ids if plane not in planes]
    if not ids or missing:
        raise ValueError(f"the debugfs state lists no primary plane {missing}")
    return [planes[plane] for plane in ids]


def main():
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    with open(sys.argv[2], encoding="utf-8") as stream:
        text = stream.read()
    try:
        ids = drm_cursor_plane.plane_ids(sys.argv[1], DRM_PLANE_TYPE_PRIMARY)
        print(json.dumps(primary_planes(ids, text)))
    except ValueError as error:
        raise SystemExit(f"drm_primary_plane: {error}")


if __name__ == "__main__":
    main()
