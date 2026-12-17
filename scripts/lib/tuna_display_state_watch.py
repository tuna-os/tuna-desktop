"""Which DisplayConfig state each session-bus peer last received.

xdg-desktop-portal-gnome resolves a screencast's restore data against
its display state tracker (displaystatetracker.c), which calls
org.gnome.Mutter.DisplayConfig GetCurrentState asynchronously once the
name appears and again on every MonitorsChanged. Until that reply
arrives, ScreenCast Start finds no monitor for the restore data and
opens the picker dialog instead (screencast.c restore_stream_from_data).
Owning its bus name does not mean the backend has read the state, so a
harness that starts the backend and casts at once races it.

DisplayStateWatch is a D-Bus monitor on the session bus that pairs every
GetCurrentState call with its reply and records, per caller, the serial
of the last state delivered to it. Replies reach a GDBus peer's main
context in bus order, ahead of any method call sent after them.
"""

from gi.repository import Gio, GLib

DISPLAY_CONFIG = "org.gnome.Mutter.DisplayConfig"


class Replies:
    """GetCurrentState calls and replies as the bus delivered them."""

    def __init__(self):
        self.calls = set()
        self.serials = {}

    def call(self, sender, serial):
        self.calls.add((sender, serial))

    def reply(self, destination, reply_serial, state_serial):
        """A method return; only the answer to a recorded call counts."""
        if (destination, reply_serial) in self.calls:
            self.calls.discard((destination, reply_serial))
            self.serials[destination] = state_serial

    def serial_of(self, peer):
        """The serial of the last state delivered to `peer`, or None."""
        return self.serials.get(peer)


class DisplayStateWatch:
    """Monitor the session bus at `address` for the GetCurrentState
    replies of `display_config_owner`, the unique name serving
    DisplayConfig."""

    def __init__(self, address, display_config_owner):
        self.replies = Replies()
        self.conn = Gio.DBusConnection.new_for_address_sync(
            address,
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
            | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None, None)
        self.own = self.conn.get_unique_name()
        self.conn.add_filter(self._filter, None)
        rules = [f"type='method_call',interface='{DISPLAY_CONFIG}',member='GetCurrentState'",
                 f"type='method_return',sender='{display_config_owner}'"]
        self.conn.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                            "org.freedesktop.DBus.Monitoring", "BecomeMonitor",
                            GLib.Variant("(asu)", (rules, 0)), None,
                            Gio.DBusCallFlags.NONE, 5000, None)

    def _filter(self, _conn, message, incoming, _data):
        # Only what the bus addresses to this connection reaches GDBus: a
        # monitor that answered an observed call would be disconnected.
        if not incoming or message.get_destination() in (None, self.own):
            return message
        kind = message.get_message_type()
        if kind == Gio.DBusMessageType.METHOD_CALL:
            self.replies.call(message.get_sender(), message.get_serial())
        elif kind == Gio.DBusMessageType.METHOD_RETURN:
            body = message.get_body()
            if body is not None and body.get_type_string().startswith("(u"):
                self.replies.reply(message.get_destination(), message.get_reply_serial(),
                                   body.get_child_value(0).get_uint32())
        return None

    def serial_of(self, peer):
        return self.replies.serial_of(peer)

    def close(self):
        self.conn.close_sync(None)
