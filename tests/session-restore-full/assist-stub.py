#!/usr/bin/python3
"""A stand-in org.tunaos.Assist1 for G-RESTORE-ASSIST (run.py).

It answers enough of the service for tuna-assist-app to hold an invitation, a
typed code and a consent, and prints each call it gets on a line of its own.
A code typed by a helper is refused; an invitation is claimed at once.
"""
import os

from gi.repository import Gio, GLib

NAME = "org.tunaos.Assist1"
PATH = "/org/tunaos/Assist1"
CODE, LABEL = "RESTORE-CODE-7391", "restore-label-otter"
HOST_ID, HOST_LABEL = "restore-host-id", "restore-host-heron"
KEY = "5eed" * 16
USER = "@restore-helper:example.org"
XML = """<node><interface name="org.tunaos.Assist1">
  <method name="StartInvitation"><arg type="s" direction="out"/><arg type="s" direction="out"/></method>
  <method name="CancelInvitation"/><method name="Allow"/><method name="Refuse"/><method name="End"/>
  <method name="StartBrowsing"/><method name="StopBrowsing"/>
  <method name="ListHosts"><arg type="a(ssb)" direction="out"/></method>
  <method name="OpenFrames"><arg type="h" direction="out"/></method>
  <method name="Pair"><arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="out"/><arg type="s" direction="out"/></method>
  <signal name="StateChanged"><arg type="s"/><arg type="s"/><arg type="s"/></signal>
</interface></node>"""

# The write ends of the frame pipes: no picture ever comes.
writers = []


def called(bus, sender, _path, _interface, method, args, invocation):
    print(" ".join([method, *map(str, args.unpack())]), flush=True)
    if method == "StartInvitation":
        invocation.return_value(GLib.Variant("(ss)", (CODE, LABEL)))

        def claimed():
            bus.emit_signal(sender, PATH, NAME, "StateChanged", GLib.Variant("(sss)", ("paired", KEY, USER)))
            return False

        GLib.timeout_add(1000, claimed)
    elif method == "ListHosts":
        invocation.return_value(GLib.Variant("(a(ssb))", ([(HOST_ID, HOST_LABEL, False)],)))
    elif method == "OpenFrames":
        read, write = os.pipe()
        writers.append(write)
        fds = Gio.UnixFDList.new()
        fds.append(read)
        os.close(read)
        invocation.return_value_with_unix_fd_list(GLib.Variant("(h)", (0,)), fds)
    elif method == "Pair":
        invocation.return_dbus_error("org.tunaos.Assist1.Error.InvalidCode", "refused by the stand-in")
    else:
        invocation.return_value(None)


def main():
    loop = GLib.MainLoop()
    node = Gio.DBusNodeInfo.new_for_xml(XML)

    def acquired(bus, _name):
        bus.register_object(PATH, node.interfaces[0], called, None, None)

    def ready(_bus, _name):
        print("ready", flush=True)

    Gio.bus_own_name(Gio.BusType.SESSION, NAME, Gio.BusNameOwnerFlags.NONE, acquired, ready,
                     lambda *_: loop.quit())
    loop.run()


if __name__ == "__main__":
    main()
