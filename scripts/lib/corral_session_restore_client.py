#!/usr/bin/env python3
"""Minimal pure-Python Wayland xdg-session-management test client (P-SY-08, #1632).

Delivered to the guest as a test payload by `scripts/tuna-corral-journey
--session-restore` (never shipped in the tuna-desktop package). Uses only the
Python 3 standard library so it runs on any published Marlin image without a
compiler or GTK 4.23.2.

Usage:
  corral_session_restore_client.py --report FILE [--session ID | --no-session] [--app-id ID]
"""
import argparse
import array
import json
import mmap
import os
import selectors
import socket
import struct
import sys
import tempfile
from pathlib import Path

NAMES = ("main", "aux")
START_SIZE = (420, 300)
CORNER_PX = 24.0
COLORS = (0xFF3465A4, 0xFF73D216)

# Wayland enums
WL_SHM_FORMAT_ARGB8888 = 0
WL_SEAT_CAPABILITY_POINTER = 1
WL_POINTER_BUTTON_LEFT = 0x110
WL_POINTER_BUTTON_PRESSED = 1
XDG_TOPLEVEL_RESIZE_BOTTOM_RIGHT = 10
XDG_TOPLEVEL_STATE_MAXIMIZED = 1
XDG_TOPLEVEL_STATE_FULLSCREEN = 2
XDG_SESSION_REASON_LAUNCH = 1
XDG_SESSION_REASON_SESSION_RESTORE = 3


def wayland_socket_path():
    display = os.environ.get("WAYLAND_DISPLAY") or "wayland-0"
    if os.path.isabs(display):
        return display
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    if not runtime:
        raise RuntimeError("XDG_RUNTIME_DIR is not set")
    return os.path.join(runtime, display)


def pack_str(text):
    if text is None:
        return struct.pack("<I", 0)
    raw = text.encode("utf-8") + b"\x00"
    pad = (-len(raw)) % 4
    return struct.pack("<I", len(raw)) + raw + (b"\x00" * pad)


def unpack_str(buf, offset):
    (length,) = struct.unpack_from("<I", buf, offset)
    offset += 4
    if length == 0:
        return None, offset
    raw = buf[offset : offset + length - 1]
    padded = (length + 3) & ~3
    return raw.decode("utf-8", errors="replace"), offset + padded


def unpack_array(buf, offset):
    (length,) = struct.unpack_from("<I", buf, offset)
    offset += 4
    raw = buf[offset : offset + length]
    padded = (length + 3) & ~3
    return raw, offset + padded


def wl_fixed_to_float(raw):
    (signed,) = struct.unpack("<i", struct.pack("<I", raw))
    return signed / 256.0


def create_shm_fd(size):
    if hasattr(os, "memfd_create"):
        fd = os.memfd_create("tuna-sr-client", os.MFD_CLOEXEC)
        os.ftruncate(fd, size)
        return fd, None
    tmp = tempfile.TemporaryFile()
    fd = tmp.fileno()
    os.ftruncate(fd, size)
    return fd, tmp


class WaylandClient:
    def __init__(self, app_id="org.tuna.SessionRestoreJourney"):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(wayland_socket_path())
        self.next_id = 2  # 1 is wl_display
        self.objects = {1: ("wl_display", None)}
        self.globals = {}
        self.bound = {}
        self.callbacks_done = set()
        self.app_id = app_id
        self.session_id = None
        self.events = []
        self.windows = []
        self.pointer = None  # (window_index, x, y)
        self.changed = False
        self.recv_buf = bytearray()
        self.closed = False

    def alloc_id(self, interface, tag=None):
        oid = self.next_id
        self.next_id += 1
        self.objects[oid] = (interface, tag)
        return oid

    def send(self, oid, opcode, payload=b"", fds=()):
        size = 8 + len(payload)
        msg = struct.pack("<II", oid, (size << 16) | opcode) + payload
        if fds:
            self.sock.sendmsg([msg], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", fds))])
        else:
            self.sock.sendall(msg)

    def sync(self):
        cb = self.alloc_id("wl_callback")
        self.send(1, 0, struct.pack("<I", cb))
        while cb not in self.callbacks_done and not self.closed:
            self.dispatch_once()

    def get_registry(self):
        reg = self.alloc_id("wl_registry")
        self.send(1, 1, struct.pack("<I", reg))
        self.bound["wl_registry"] = reg
        return reg

    def bind_global(self, interface, max_version):
        if interface not in self.globals:
            raise RuntimeError(f"missing Wayland global: {interface}")
        name, avail = self.globals[interface]
        ver = min(avail, max_version)
        oid = self.alloc_id(interface)
        payload = struct.pack("<I", name) + pack_str(interface) + struct.pack("<II", ver, oid)
        self.send(self.bound["wl_registry"], 0, payload)
        self.bound[interface] = (oid, ver)
        return oid

    def log(self, event):
        self.events.append(event)
        self.changed = True

    def write_report(self, report_path):
        if not self.changed:
            return
        self.changed = False
        body = {
            "pid": os.getpid(),
            "session_id": self.session_id,
            "events": list(self.events),
            "sizes": [list(w["size"]) for w in self.windows],
        }
        tmp = report_path.with_suffix(".tmp")
        tmp.write_text(json.dumps(body))
        os.replace(tmp, report_path)

    def draw_window(self, index):
        win = self.windows[index]
        pw, ph = win["pending"]
        w, h = START_SIZE if (pw <= 0 or ph <= 0) else (pw, ph)
        stride = w * 4
        size = stride * h
        fd, holder = create_shm_fd(size)
        try:
            row = struct.pack("<I", COLORS[index % len(COLORS)]) * w
            with mmap.mmap(fd, size) as mm:
                mm.write(row * h)
            shm_oid, _ = self.bound["wl_shm"]
            pool_oid = self.alloc_id("wl_shm_pool")
            self.send(shm_oid, 0, struct.pack("<Ii", pool_oid, size), fds=[fd])
        finally:
            if holder is not None:
                holder.close()
            else:
                os.close(fd)
        buf_oid = self.alloc_id("wl_buffer")
        self.send(pool_oid, 0, struct.pack("<IiiiiI", buf_oid, 0, w, h, stride, WL_SHM_FORMAT_ARGB8888))
        self.send(pool_oid, 1)  # wl_shm_pool.destroy
        self.send(win["surface"], 1, struct.pack("<Iii", buf_oid, 0, 0))  # wl_surface.attach
        self.send(win["surface"], 2, struct.pack("<iiii", 0, 0, w, h))  # wl_surface.damage
        self.send(win["surface"], 6)  # wl_surface.commit
        old_buf = win.get("buffer")
        win["buffer"] = buf_oid
        if old_buf is not None:
            self.send(old_buf, 0)  # wl_buffer.destroy
        win["size"] = (w, h)
        self.changed = True

    def dispatch_once(self):
        chunk = self.sock.recv(65536)
        if not chunk:
            self.closed = True
            return
        self.recv_buf.extend(chunk)
        while len(self.recv_buf) >= 8:
            oid, header = struct.unpack_from("<II", self.recv_buf, 0)
            size = header >> 16
            opcode = header & 0xFFFF
            if size < 8:
                raise RuntimeError(f"invalid Wayland message size {size}")
            if len(self.recv_buf) < size:
                break
            body = bytes(self.recv_buf[8:size])
            del self.recv_buf[:size]
            self.handle_event(oid, opcode, body)

    def handle_event(self, oid, opcode, body):
        iface, tag = self.objects.get(oid, (None, None))
        if iface == "wl_display":
            if opcode == 0:  # error
                target, code = struct.unpack_from("<II", body, 0)
                msg, _ = unpack_str(body, 8)
                raise RuntimeError(f"wl_display error on {target} code={code}: {msg}")
            if opcode == 1:  # delete_id
                (dead,) = struct.unpack_from("<I", body, 0)
                self.objects.pop(dead, None)
        elif iface == "wl_callback":
            if opcode == 0:
                self.callbacks_done.add(oid)
        elif iface == "wl_registry":
            if opcode == 0:  # global
                (name,) = struct.unpack_from("<I", body, 0)
                iface_name, off = unpack_str(body, 4)
                (version,) = struct.unpack_from("<I", body, off)
                self.globals[iface_name] = (name, version)
        elif iface == "wl_seat":
            if opcode == 0:  # capabilities
                (caps,) = struct.unpack_from("<I", body, 0)
                if (caps & WL_SEAT_CAPABILITY_POINTER) and "wl_pointer" not in self.bound:
                    seat_oid, _ = self.bound["wl_seat"]
                    ptr_oid = self.alloc_id("wl_pointer")
                    self.send(seat_oid, 0, struct.pack("<I", ptr_oid))
                    self.bound["wl_pointer"] = ptr_oid
        elif iface == "wl_pointer":
            if opcode == 0:  # enter
                _serial, surface_oid, sx, sy = struct.unpack_from("<IIII", body, 0)
                idx = next((i for i, w in enumerate(self.windows) if w["surface"] == surface_oid), None)
                self.pointer = (idx, wl_fixed_to_float(sx), wl_fixed_to_float(sy)) if idx is not None else None
            elif opcode == 1:  # leave
                self.pointer = None
            elif opcode == 2:  # motion
                _time, sx, sy = struct.unpack_from("<III", body, 0)
                if self.pointer is not None:
                    self.pointer = (self.pointer[0], wl_fixed_to_float(sx), wl_fixed_to_float(sy))
            elif opcode == 3:  # button
                serial, _time, button, state = struct.unpack_from("<IIII", body, 0)
                if (
                    button == WL_POINTER_BUTTON_LEFT
                    and state == WL_POINTER_BUTTON_PRESSED
                    and self.pointer is not None
                    and "wl_seat" in self.bound
                ):
                    idx, x, y = self.pointer
                    win = self.windows[idx]
                    w, h = win["size"]
                    seat_oid, _ = self.bound["wl_seat"]
                    if w > 0 and h > 0 and x >= w - CORNER_PX and y >= h - CORNER_PX:
                        self.send(
                            win["toplevel"],
                            6,
                            struct.pack("<III", seat_oid, serial, XDG_TOPLEVEL_RESIZE_BOTTOM_RIGHT),
                        )
                        self.log(f"resize {NAMES[idx]}")
                    else:
                        self.send(win["toplevel"], 5, struct.pack("<II", seat_oid, serial))
                        self.log(f"move {NAMES[idx]}")
        elif iface == "xdg_wm_base":
            if opcode == 0:  # ping
                (serial,) = struct.unpack_from("<I", body, 0)
                wm_oid, _ = self.bound["xdg_wm_base"]
                self.send(wm_oid, 3, struct.pack("<I", serial))  # pong
        elif iface == "xdg_toplevel":
            if opcode == 0:  # configure
                w, h = struct.unpack_from("<ii", body, 0)
                states_raw, _ = unpack_array(body, 8)
                states = list(struct.unpack(f"<{len(states_raw) // 4}I", states_raw))
                self.windows[tag]["pending"] = (w, h)
                self.windows[tag]["states"] = states
                self.log(f"configure {NAMES[tag]} {w}x{h}")
            elif opcode == 1:  # close
                self.log(f"close {NAMES[tag]}")
                self.closed = True
        elif iface == "xdg_surface":
            if opcode == 0:  # configure
                (serial,) = struct.unpack_from("<I", body, 0)
                self.send(oid, 4, struct.pack("<I", serial))  # ack_configure
                self.draw_window(tag)
        elif iface == "xdg_session_v1":
            if opcode == 0:  # created
                sid, _ = unpack_str(body, 0)
                self.session_id = sid
                self.log("session created")
            elif opcode == 1:  # restored
                self.log("session restored")
            elif opcode == 2:  # replaced
                self.log("session replaced")
        elif iface == "xdg_toplevel_session_v1":
            if opcode == 0:  # restored
                self.log(f"restored {NAMES[tag]}")

    def setup(self, *, session_mode, session_id):
        self.get_registry()
        self.sync()
        self.bind_global("wl_compositor", 4)
        self.bind_global("wl_shm", 1)
        self.bind_global("xdg_wm_base", 1)
        if "wl_seat" in self.globals:
            self.bind_global("wl_seat", 5)
        session_oid = None
        if session_mode != "none":
            sm_oid = self.bind_global("xdg_session_manager_v1", 1)
            session_oid = self.alloc_id("xdg_session_v1")
            if session_mode == "restore":
                self.session_id = session_id
                payload = struct.pack("<II", session_oid, XDG_SESSION_REASON_SESSION_RESTORE) + pack_str(session_id)
            else:
                payload = struct.pack("<II", session_oid, XDG_SESSION_REASON_LAUNCH) + pack_str(None)
            self.send(sm_oid, 1, payload)  # get_session
        # Second roundtrip collects wl_seat capabilities and session created/restored.
        self.sync()

        comp_oid, _ = self.bound["wl_compositor"]
        wm_oid, _ = self.bound["xdg_wm_base"]
        for idx, name in enumerate(NAMES):
            surface = self.alloc_id("wl_surface", idx)
            self.send(comp_oid, 0, struct.pack("<I", surface))
            xdg_surface = self.alloc_id("xdg_surface", idx)
            self.send(wm_oid, 2, struct.pack("<II", xdg_surface, surface))
            toplevel = self.alloc_id("xdg_toplevel", idx)
            self.send(xdg_surface, 1, struct.pack("<I", toplevel))
            self.send(toplevel, 2, pack_str(f"Session {name}"))
            self.send(toplevel, 3, pack_str(self.app_id))
            if session_oid is not None:
                ts_oid = self.alloc_id("xdg_toplevel_session_v1", idx)
                req = 3 if session_mode == "restore" else 2  # restore_toplevel vs add_toplevel
                self.send(session_oid, req, struct.pack("<II", ts_oid, toplevel) + pack_str(name))
            self.send(surface, 6)  # wl_surface.commit (after restore_toplevel/add_toplevel)
            self.windows.append({
                "name": name,
                "surface": surface,
                "xdg_surface": xdg_surface,
                "toplevel": toplevel,
                "pending": (0, 0),
                "size": (0, 0),
                "states": [],
                "buffer": None,
            })
        self.changed = True

    def run(self, report_path):
        sel = selectors.DefaultSelector()
        sel.register(self.sock, selectors.EVENT_READ)
        self.write_report(report_path)
        while not self.closed:
            for key, _ in sel.select(timeout=1.0):
                if key.fileobj is self.sock:
                    self.dispatch_once()
                    self.write_report(report_path)
        self.write_report(report_path)


def parse_args(argv=None):
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--report", type=Path, required=True)
    group = p.add_mutually_exclusive_group()
    group.add_argument("--session", metavar="ID")
    group.add_argument("--no-session", action="store_true")
    p.add_argument("--app-id", default="org.tuna.SessionRestoreJourney")
    return p.parse_args(argv)


def main(argv=None):
    args = parse_args(argv)
    mode = "none" if args.no_session else ("restore" if args.session else "new")
    client = WaylandClient(app_id=args.app_id)
    client.setup(session_mode=mode, session_id=args.session)
    client.run(args.report)
    return 0


if __name__ == "__main__":
    sys.exit(main())
