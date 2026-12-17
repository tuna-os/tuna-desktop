#!/usr/bin/python3
"""H-CAST-REMOVED's wait for xdg-desktop-portal-gnome's display state.

The hotplug storm casts through a backend it has just started. The
backend resolves restore data against the DisplayConfig state its
tracker fetches asynchronously after start; a Start that arrives first
opens the picker dialog and times out. scripts/lib/tuna_display_state_watch.py
tells the harness which state each peer has actually received.
"""
import os
from pathlib import Path
import signal
import subprocess
import sys
import textwrap
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from gi.repository import Gio, GLib  # noqa: E402
from tuna_display_state_watch import DisplayStateWatch, Replies  # noqa: E402

SERVER = textwrap.dedent("""
    import sys
    from gi.repository import Gio, GLib
    XML = '''<node><interface name="org.gnome.Mutter.DisplayConfig">
      <method name="GetCurrentState"><arg type="u" direction="out"/>
        <arg type="a((ssss)a(siiddada{sv})a{sv})" direction="out"/>
        <arg type="a(iiduba(ssss)a{sv})" direction="out"/><arg type="a{sv}" direction="out"/></method>
      <method name="Bump"/></interface></node>'''
    conn = Gio.DBusConnection.new_for_address_sync(sys.argv[1],
        Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None)
    state = {"serial": 1}
    def call(_c, _s, _p, _i, method, _args, invocation):
        if method == "Bump":
            state["serial"] += 1
            invocation.return_value(None)
        else:
            invocation.return_value(GLib.Variant("(ua((ssss)a(siiddada{sv})a{sv})a(iiduba(ssss)a{sv})a{sv})",
                                                 (state["serial"], [], [], {})))
    conn.register_object("/org/gnome/Mutter/DisplayConfig",
                         Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0], call, None, None)
    conn.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
                   GLib.Variant("(su)", ("org.gnome.Mutter.DisplayConfig", 4)), None, 0, 5000, None)
    print("ready", flush=True)
    GLib.MainLoop().run()
""")


class RepliesTest(unittest.TestCase):
    def test_only_the_reply_to_a_peers_own_call_counts(self):
        replies = Replies()
        self.assertIsNone(replies.serial_of(":1.9"))
        replies.call(":1.9", 4)
        # Another peer's reply with the same serial, and an unrelated
        # return to this peer, are not its display state.
        replies.reply(":1.8", 4, 7)
        replies.reply(":1.9", 5, 7)
        self.assertIsNone(replies.serial_of(":1.9"))
        replies.reply(":1.9", 4, 7)
        self.assertEqual(replies.serial_of(":1.9"), 7)

    def test_the_latest_reply_replaces_the_state(self):
        replies = Replies()
        replies.call(":1.9", 4)
        replies.reply(":1.9", 4, 7)
        replies.call(":1.9", 10)
        self.assertEqual(replies.serial_of(":1.9"), 7, "a pending resync keeps the old state")
        replies.reply(":1.9", 10, 8)
        self.assertEqual(replies.serial_of(":1.9"), 8)


class DisplayStateWatchTest(unittest.TestCase):
    def setUp(self):
        bus = subprocess.check_output(["dbus-daemon", "--session", "--fork", "--print-address=1",
                                       "--print-pid=1"], text=True).splitlines()
        self.address, self.bus_pid = bus[0], int(bus[1])
        self.addCleanup(os.kill, self.bus_pid, signal.SIGTERM)
        self.server = subprocess.Popen([sys.executable, "-c", SERVER, self.address], stdout=subprocess.PIPE,
                                       text=True)
        self.addCleanup(self.server.wait, 5)
        self.addCleanup(self.server.terminate)
        self.addCleanup(self.server.stdout.close)
        self.assertEqual(self.server.stdout.readline().strip(), "ready")

    def connect(self):
        conn = Gio.DBusConnection.new_for_address_sync(
            self.address,
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None, None)
        self.addCleanup(conn.close_sync, None)
        return conn

    def call(self, conn, method):
        return conn.call_sync("org.gnome.Mutter.DisplayConfig", "/org/gnome/Mutter/DisplayConfig",
                              "org.gnome.Mutter.DisplayConfig", method, None, None,
                              Gio.DBusCallFlags.NONE, 5000, None)

    def settle(self, predicate):
        deadline = time.monotonic() + 5
        while not predicate():
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.01)

    def test_a_started_peer_holds_no_state_until_its_reply_arrives(self):
        tool = self.connect()
        owner = tool.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                               "GetNameOwner", GLib.Variant("(s)", ("org.gnome.Mutter.DisplayConfig",)),
                               None, Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]
        watch = DisplayStateWatch(self.address, owner)
        self.addCleanup(watch.close)
        portal = self.connect()
        backend = portal.get_unique_name()
        # Owning a connection (or a name) says nothing about the state.
        self.assertIsNone(watch.serial_of(backend))
        # The harness's own reads are not the backend's.
        self.assertEqual(self.call(tool, "GetCurrentState").get_child_value(0).get_uint32(), 1)
        self.assertIsNone(watch.serial_of(backend))
        self.call(portal, "GetCurrentState")
        self.settle(lambda: watch.serial_of(backend) == 1)
        # MonitorsChanged: the backend holds the new state only once its
        # resync's reply arrived.
        self.call(tool, "Bump")
        self.assertEqual(watch.serial_of(backend), 1)
        self.call(portal, "GetCurrentState")
        self.settle(lambda: watch.serial_of(backend) == 2)
        # Observing calls never made the monitor answer one (the bus
        # disconnects a monitor that sends).
        self.assertFalse(watch.conn.is_closed())


if __name__ == "__main__":
    unittest.main()
