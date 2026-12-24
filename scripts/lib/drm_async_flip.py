#!/usr/bin/env python3
"""Ask the kernel whether a card takes async page flips (D-TEARING-CONTROL, #2660).

Usage: drm_async_flip.py /dev/dri/cardN

Prints JSON: {"legacy": bool, "atomic": bool}, from DRM_CAP_ASYNC_PAGE_FLIP
and DRM_CAP_ATOMIC_ASYNC_PAGE_FLIP. A kernel that does not know a
capability does not have it.
"""

import ctypes
import errno
import fcntl
import json
import os
import sys

import drm_kms_readback as kms

DRM_CAP_ASYNC_PAGE_FLIP = 0x7
DRM_CAP_ATOMIC_ASYNC_PAGE_FLIP = 0x15


class GetCap(ctypes.Structure):
    _fields_ = [("capability", ctypes.c_uint64), ("value", ctypes.c_uint64)]


GET_CAP = kms.iowr(0x0C, ctypes.sizeof(GetCap))


def capable(fd, capability, ioctl=fcntl.ioctl):
    request = GetCap(capability, 0)
    try:
        ioctl(fd, GET_CAP, request)
    except OSError as error:
        if error.errno == errno.EINVAL:
            return False
        raise
    return request.value == 1


def main():
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    fd = os.open(sys.argv[1], os.O_RDWR | os.O_CLOEXEC)
    try:
        print(json.dumps({
            "legacy": capable(fd, DRM_CAP_ASYNC_PAGE_FLIP),
            "atomic": capable(fd, DRM_CAP_ATOMIC_ASYNC_PAGE_FLIP),
        }))
    finally:
        os.close(fd)


if __name__ == "__main__":
    main()
