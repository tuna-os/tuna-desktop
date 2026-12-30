"""Runs the Files plugin's Pin and Free Up Space on the bus of tests/contract.rs.

Usage: files_pin.py PLUGIN ITEM

Keeps ITEM, a local file of a drive that is not synced yet, on this device and
then frees its space, then does the latter again with an edit that is not
synced. Prints JSON: the labels, the state and whether the file is on disk
after each step, and the notifications. Only the mount check is a stand-in, as
the test's drive is not mounted, and so is the notification. PyGObject is
required.
"""

import json
import os
import sys

from files_menu import load_plugin, wait_until
from gi.repository import Gio, GLib


def main():
    plugin_path, path = sys.argv[1:]
    plugin = load_plugin(plugin_path)
    plugin.is_mounted_drive = lambda _root: True
    told = []
    plugin.notify = lambda _connection, summary, body, *_icon: told.append([summary, body])
    plugin.CLOUD.watch()
    wait_until(lambda: plugin.CLOUD.roots)

    def state():
        reply = plugin.CLOUD.connection.call_sync(
            plugin.NAME, plugin.PATH, plugin.INTERFACE, "GetState",
            GLib.Variant("(s)", (path,)), None, Gio.DBusCallFlags.NO_AUTO_START, 10_000, None)
        return reply.unpack()[0]

    entries = {entry.label: entry for entry in plugin.items_for([path])}
    seen = {"labels": list(entries)}
    entries["Always Keep on This Device"].action()
    wait_until(lambda: state() == "synced" or told)
    seen["kept"] = [state(), os.path.exists(path)]
    entries["Free Up Space"].action()
    wait_until(lambda: state() == "online-only" or told)
    seen["freed"] = [state(), os.path.exists(path)]

    entries["Always Keep on This Device"].action()
    wait_until(lambda: state() == "synced" or told)
    with open(path, "w", encoding="utf-8") as file:
        file.write("edited")
    entries["Free Up Space"].action()
    wait_until(lambda: told)
    seen["told"] = told
    print(json.dumps(seen))


if __name__ == "__main__":
    main()
