#!/usr/bin/env python3
"""Read a card's cursor planes straight from the kernel (D-CURSOR-PLANE, #1931).

Usage: drm_cursor_plane.py /dev/dri/cardN DEBUGFS_STATE

Prints JSON: a list of {"plane": id, "crtc": "crtc-0"|null, "fb": id,
"position": [x, y]|null}, one per plane whose KMS `type` property is
Cursor. The type comes from the KMS GET ioctls, the rest from the DRM
debugfs `state` file, so nothing here depends on the compositor's word. A
card without a cursor plane, or one the state file does not list, is an
error, never an empty answer. Run it as root: debugfs is root's.
"""

import ctypes
import fcntl
import json
import os
import re
import sys

import drm_kms_readback as kms

DRM_MODE_OBJECT_PLANE = 0xEEEEEEEE
DRM_PLANE_TYPE_CURSOR = 2


class PlaneRes(ctypes.Structure):
    _fields_ = [("plane_id_ptr", ctypes.c_uint64), ("count_planes", ctypes.c_uint32)]


GETPLANERESOURCES = kms.iowr(0xB5, ctypes.sizeof(PlaneRes))


def plane_ids(path, kind):
    """The object ids of the card's planes of KMS type `kind`."""
    fd = os.open(path, os.O_RDONLY | os.O_CLOEXEC)
    try:
        # Only such clients are told of primary and cursor planes.
        fcntl.ioctl(fd, kms.SET_CLIENT_CAP, kms.SetClientCap(kms.DRM_CLIENT_CAP_UNIVERSAL_PLANES, 1))
        count = PlaneRes()
        fcntl.ioctl(fd, GETPLANERESOURCES, count)
        ids = (ctypes.c_uint32 * count.count_planes)()
        full = PlaneRes(plane_id_ptr=ctypes.addressof(ids), count_planes=count.count_planes)
        fcntl.ioctl(fd, GETPLANERESOURCES, full)
        return [plane for plane in list(ids)[: full.count_planes]
                if kms.object_properties(fd, plane, DRM_MODE_OBJECT_PLANE).get("type")
                == kind]
    finally:
        os.close(fd)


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
                row = planes[plane] = {"plane": plane, "crtc": None, "fb": 0, "position": None}
            continue
        # The plane's own fields are indented once, its framebuffer's twice.
        field = re.match(r"\t(crtc|fb|crtc-pos)=(.*)", line)
        if row is None or not field:
            continue
        key, value = field.groups()
        if key == "crtc":
            row["crtc"] = None if value == "(null)" else value
        elif key == "fb":
            row["fb"] = int(value)
        else:
            x, y = re.fullmatch(r"\d+x\d+([+-]\d+)([+-]\d+)", value).groups()
            row["position"] = [int(x), int(y)]
    return planes


def cursor_planes(ids, text):
    planes = parse_state(text)
    if not ids:
        raise ValueError("the card has no cursor plane")
    missing = [plane for plane in ids if plane not in planes]
    if missing:
        raise ValueError(f"the debugfs state lists no plane {missing}")
    return [planes[plane] for plane in ids]


def main():
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    with open(sys.argv[2], encoding="utf-8") as stream:
        text = stream.read()
    try:
        print(json.dumps(cursor_planes(plane_ids(sys.argv[1], DRM_PLANE_TYPE_CURSOR), text)))
    except ValueError as error:
        raise SystemExit(f"drm_cursor_plane: {error}")


if __name__ == "__main__":
    main()
