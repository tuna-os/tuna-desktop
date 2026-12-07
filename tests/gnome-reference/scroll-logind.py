#!/usr/bin/python3
"""The logind Mutter 51's native backend needs, for G-SCROLL-PARITY's reference.

scripts/tuna-scroll-parity-proof runs `mutter --display-server` on a vkms
card in the GNOME 51 reference container so its libinput seat reads the
same uinput devices Tuna Desktop's does. Mutter finds its session with
GetSessionByPID (no XDG_SESSION_ID), its seat from the session's Seat, and
opens every DRM and evdev node through TakeDevice; this serves exactly that
on the private system bus, opening the nodes itself as Mutter's own test
logind does (src/tests/dbusmock-templates/logind.py: open_file_direct).
"""

import os
import re

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

BUS = "org.freedesktop.login1"
ROOT = "/org/freedesktop/login1"
SESSION = f"{ROOT}/session/scroll"
SEAT = f"{ROOT}/seat/seat0"
PROPS = "org.freedesktop.DBus.Properties"


class Props(dbus.service.Object):
    iface = ""
    props = {}

    @dbus.service.method(PROPS, in_signature="ss", out_signature="v")
    def Get(self, iface, name):
        return self.props[name]

    @dbus.service.method(PROPS, in_signature="s", out_signature="a{sv}")
    def GetAll(self, iface):
        return self.props if iface == self.iface else {}


class Manager(Props):
    iface = "org.freedesktop.login1.Manager"

    @dbus.service.method(iface, in_signature="u", out_signature="o")
    def GetSessionByPID(self, pid):
        return dbus.ObjectPath(SESSION)

    @dbus.service.method(iface, in_signature="s", out_signature="o")
    def GetSession(self, session_id):
        return dbus.ObjectPath(SESSION)

    @dbus.service.method(iface, in_signature="ssss", out_signature="h")
    def Inhibit(self, what, who, why, mode):
        return dbus.types.UnixFd(os.open("/dev/null", os.O_RDONLY))


class Seat(Props):
    iface = "org.freedesktop.login1.Seat"
    props = {"Id": "seat0", "CanGraphical": True}

    @dbus.service.method(iface, in_signature="u", out_signature="")
    def SwitchTo(self, vt):
        pass


class Session(Props):
    iface = "org.freedesktop.login1.Session"
    props = {
        "Id": "scroll",
        "Active": True,
        "Remote": False,
        "Type": "wayland",
        "Class": "user",
        "State": "active",
        "VTNr": dbus.UInt32(0),
        "Seat": dbus.Struct(("seat0", dbus.ObjectPath(SEAT)), signature="so"),
    }

    @dbus.service.method(iface, in_signature="b", out_signature="")
    def TakeControl(self, force):
        pass

    @dbus.service.method(iface, in_signature="", out_signature="")
    def ReleaseControl(self):
        pass

    @dbus.service.method(iface, in_signature="uu", out_signature="hb")
    def TakeDevice(self, major, minor):
        with open(f"/sys/dev/char/{major}:{minor}/uevent") as uevent:
            name = re.search(r"^DEVNAME=(.*)$", uevent.read(), re.M)
        if not name:
            raise dbus.exceptions.DBusException(f"no device {major}:{minor}")
        fd = os.open("/dev/" + name[1], os.O_RDWR | os.O_CLOEXEC | os.O_NONBLOCK)
        unix_fd = dbus.types.UnixFd(fd)
        os.close(fd)
        return (unix_fd, False)

    @dbus.service.method(iface, in_signature="uu", out_signature="")
    def ReleaseDevice(self, major, minor):
        pass

    @dbus.service.method(iface, in_signature="ssu", out_signature="")
    def SetBrightness(self, subsystem, name, value):
        pass


def main():
    DBusGMainLoop(set_as_default=True)
    bus = dbus.SystemBus()
    name = dbus.service.BusName(BUS, bus)
    objects = [Manager(bus, ROOT), Seat(bus, SEAT), Session(bus, SESSION)]
    print("logind ready", flush=True)
    GLib.MainLoop().run()
    del name, objects


if __name__ == "__main__":
    main()
