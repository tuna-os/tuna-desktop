#!/usr/bin/python3
"""Stand-ins for what the shell tells the user of by itself, for harnesses.

Usage: tuna-notice-stubs.py prepare DIR
       tuna-notice-stubs.py portal|volumes LOG

"prepare" fills DIR for a session that is started with DIR/share first in
XDG_DATA_DIRS and with GVFS_MONITOR_DIR=DIR/monitors: a tour for the
welcome dialog, a file manager, an app that can't start, and D-Bus services that start this file
for the two others. The apps and services write what was asked of them to
DIR/log.

"portal" is gnome-shell's org.gnome.Shell.PortalHelper: it logs
"Authenticate PATH URI".

"volumes" is a gvfs volume monitor (org.gtk.Private.RemoteVolumeMonitor)
in place of the one for udisks. org.tuna.ProofVolumes on the same object
has Plug(name, locked), which adds a USB drive that the session may
mount, and Unplug(). A locked one asks for a password, and isn't mounted
without. It logs "mount NAME", "mounted NAME" and "refused NAME".
"""
import base64
import sys
from pathlib import Path

TOUR = "org.gnome.Tour"
FILES = "org.tuna.ProofFiles"
BROKEN = "org.tuna.ProofBroken"
VOLUMES = "org.tuna.ProofVolumes"
PORTAL = "org.gnome.Shell.PortalHelper"


def prepare(directory):
    share, monitors = directory / "share", directory / "monitors"
    apps, services = share / "applications", share / "dbus-1/services"
    for each in (apps, services, monitors, directory / "drive"):
        each.mkdir(parents=True, exist_ok=True)
    log = directory / "log"
    log.touch()
    for app, name, extra in ((TOUR, "Tour", "NoDisplay=true\n"),
                             (FILES, "Proof Files", "NoDisplay=true\nMimeType=inode/directory;\n")):
        (apps / f"{app}.desktop").write_text(
            f"[Desktop Entry]\nType=Application\nName={name}\n"
            f"Exec=sh -c 'echo \"{name} $1\" >>{log}' sh %U\n{extra}")
    # Its program was there when it was installed, and is gone.
    (apps / f"{BROKEN}.desktop").write_text(
        f"[Desktop Entry]\nType=Application\nName=Proof Broken\nExec={directory}/gone\n"
        "Actions=again;\n\n"
        f"[Desktop Action again]\nName=Try Again\nExec={directory}/gone again\n")
    (apps / "mimeapps.list").write_text(f"[Default Applications]\ninode/directory={FILES}.desktop\n")
    (apps / "mimeinfo.cache").write_text(f"[MIME Cache]\ninode/directory={FILES}.desktop;\n")
    for name, role in ((PORTAL, "portal"), (VOLUMES, "volumes")):
        (services / f"{name}.service").write_text(
            f"[D-BUS Service]\nName={name}\nExec={sys.executable} {Path(__file__).resolve()} {role} {log}\n")
    (monitors / "proof.monitor").write_text(
        f"[RemoteVolumeMonitor]\nName=GProxyVolumeMonitorProof\nDBusName={VOLUMES}\n"
        "IsNative=true\nNativePriority=9\n")


PORTAL_XML = """
<node><interface name="org.gnome.Shell.PortalHelper">
  <method name="Authenticate">
    <arg type="o" direction="in"/><arg type="s" direction="in"/><arg type="u" direction="in"/>
  </method>
  <method name="Close"><arg type="o" direction="in"/></method>
  <signal name="StatusChanged"><arg type="o"/><arg type="u"/></signal>
</interface></node>
"""
DRIVE, VOLUME, MOUNT = "(ssssbbbbbbbbuasa{ss}sa{sv})", "(ssssssbbssa{ss}sa{sv})", "(ssssssbsassa{sv})"
VOLUMES_XML = f"""
<node><interface name="org.gtk.Private.RemoteVolumeMonitor">
  <method name="IsSupported"><arg type="b" direction="out"/></method>
  <method name="List">
    <arg type="a{DRIVE}" direction="out"/><arg type="a{VOLUME}" direction="out"/>
    <arg type="a{MOUNT}" direction="out"/>
  </method>
  <method name="CancelOperation"><arg type="s" direction="in"/><arg type="b" direction="out"/></method>
  <method name="VolumeMount">
    <arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="u" direction="in"/><arg type="s" direction="in"/>
  </method>
  <method name="MountOpReply">
    <arg type="s" direction="in"/><arg type="i" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="i" direction="in"/>
    <arg type="i" direction="in"/><arg type="b" direction="in"/>
  </method>
  <method name="MountOpReply2">
    <arg type="s" direction="in"/><arg type="i" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="i" direction="in"/>
    <arg type="i" direction="in"/><arg type="b" direction="in"/><arg type="a{{sv}}" direction="in"/>
  </method>
</interface>
<interface name="{VOLUMES}">
  <method name="Plug"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
  <method name="Unplug"/>
</interface></node>
"""


class Portal:
    name, path, xml = PORTAL, "/org/gnome/Shell/PortalHelper", PORTAL_XML

    def call(self, bus, method, args, invocation):
        note(" ".join([method, *map(str, args[:2])]))
        invocation.return_value(None)


# What opens a locked drive.
PASSPHRASE = b"opens the stick"


class Volumes:
    name, path, xml = VOLUMES, "/org/gtk/Private/RemoteVolumeMonitor", VOLUMES_XML
    iface = "org.gtk.Private.RemoteVolumeMonitor"

    def __init__(self):
        self.plugged = None
        self.locked = self.mounted = False
        # The password dialog's id, and the call that waits for it.
        self.asked = None

    def volume(self):
        icon = ". GThemedIcon drive-removable-media"
        return ("volume", self.plugged, icon, icon, "", "", True, True, "", "drive" if self.mounted else "",
                {"class": "device", "unix-device": "/dev/proof"}, "", {})

    def mount(self):
        icon = ". GThemedIcon drive-removable-media"
        root = (Path(LOG).parent / "drive").as_uri()
        return ("drive", self.plugged, icon, icon, "", root, True, "volume", [], "", {})

    def emit(self, bus, signal, thing):
        kind = VOLUME if signal.startswith("Volume") else MOUNT
        bus.emit_signal(None, self.path, self.iface, signal,
                        GLib.Variant(f"(ss{kind})", (VOLUMES, thing[0], thing)))

    def mount_it(self, bus):
        self.mounted = True
        self.emit(bus, "MountAdded", self.mount())
        self.emit(bus, "VolumeChanged", self.volume())
        note(f"mounted {self.plugged}")

    def call(self, bus, method, args, invocation):
        answer = None
        if method == "IsSupported":
            answer = GLib.Variant("(b)", (True,))
        elif method == "List":
            volumes = [self.volume()] if self.plugged else []
            mounts = [self.mount()] if self.mounted else []
            answer = GLib.Variant(f"(a{DRIVE}a{VOLUME}a{MOUNT})", ([], volumes, mounts))
        elif method == "CancelOperation":
            answer = GLib.Variant("(b)", (False,))
        elif method == "Plug":
            self.plugged, self.locked = args
            self.emit(bus, "VolumeAdded", self.volume())
        elif method == "Unplug" and self.plugged:
            volume, mount = self.volume(), self.mount()
            if self.mounted:
                self.mounted = False
                self.emit(bus, "MountRemoved", mount)
            self.emit(bus, "VolumeRemoved", volume)
            self.plugged = None
        elif method == "VolumeMount":
            note(f"mount {self.plugged}")
            operation = args[3]
            if self.locked and operation:
                self.asked = invocation
                bus.emit_signal(invocation.get_sender(), self.path, self.iface, "MountOpAskPassword",
                                GLib.Variant("(sssssu)", (VOLUMES, operation, "Enter a passphrase", "", "", 1)))
                return
            if self.locked:
                self.refuse(invocation)
                return
            self.mount_it(bus)
        elif method.startswith("MountOpReply") and self.asked:
            invocation.return_value(None)
            asked, self.asked = self.asked, None
            # 0 is "handled". GVfs sends the password in Base64, with the zero at its end.
            if args[1] != 0:
                self.refuse(asked)
            elif base64.b64decode(args[4]).rstrip(b"\0") == PASSPHRASE:
                self.mount_it(bus)
                asked.return_value(None)
            else:
                note(f"wrong passphrase for {self.plugged}")
                # As UDisks says it.
                asked.return_error_literal(
                    Gio.io_error_quark(), Gio.IOErrorEnum.FAILED,
                    "Error unlocking /dev/proof: Failed to activate device: Incorrect passphrase")
            return
        invocation.return_value(answer)

    def refuse(self, invocation):
        note(f"refused {self.plugged}")
        # G_IO_ERROR_FAILED_HANDLED: the user was asked and knows.
        invocation.return_error_literal(Gio.io_error_quark(), Gio.IOErrorEnum.FAILED_HANDLED, "cancelled")


def note(line):
    with open(LOG, "a", encoding="utf-8") as log:
        log.write(line + "\n")


if __name__ == "__main__":
    if len(sys.argv) != 3 or sys.argv[1] not in ("prepare", "portal", "volumes"):
        sys.exit(__doc__)
    if sys.argv[1] == "prepare":
        prepare(Path(sys.argv[2]).resolve())
        sys.exit()
    from gi.repository import Gio, GLib

    LOG = sys.argv[2]
    stand_in = Portal() if sys.argv[1] == "portal" else Volumes()

    def on_bus(bus, _name):
        for interface in Gio.DBusNodeInfo.new_for_xml(stand_in.xml).interfaces:
            bus.register_object(
                stand_in.path, interface,
                lambda conn, _sender, _path, _iface, method, args, invocation:
                stand_in.call(conn, method, args.unpack(), invocation), None, None)

    loop = GLib.MainLoop()
    Gio.bus_own_name(Gio.BusType.SESSION, stand_in.name, Gio.BusNameOwnerFlags.NONE,
                     on_bus, None, lambda *_: loop.quit())
    loop.run()
