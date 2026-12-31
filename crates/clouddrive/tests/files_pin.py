"""Runs the Files plugin's Pin and Free Up Space on the bus of tests/contract.rs.

Usage: files_pin.py PLUGIN ITEM OTHER

Keeps ITEM, a local file of a drive that is not synced yet, on this device and
then frees its space, then does the latter again with an edit that is not
synced. Then keeps ITEM and OTHER, a synced file of the drive, as one
selection, with OTHER freed first, and frees the space of both, of which the
ITEM, edited again, is refused. The menu of a kept file, and of two, has no
item to keep them.
Prints JSON: the labels, the state and whether the file is on disk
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
    plugin_path, path, other = sys.argv[1:]
    plugin = load_plugin(plugin_path)
    plugin.is_mounted_drive = lambda _root: True
    told = []
    plugin.notify = lambda _connection, summary, body, *_icon: told.append([summary, body])
    plugin.CLOUD.watch()
    wait_until(lambda: plugin.CLOUD.roots)

    def call(method, path, reply):
        answer = plugin.CLOUD.connection.call_sync(
            plugin.NAME, plugin.PATH, plugin.INTERFACE, method, GLib.Variant("(s)", (path,)),
            GLib.VariantType(reply), Gio.DBusCallFlags.NO_AUTO_START, 10_000, None)
        return answer.unpack()

    def state(path=path):
        return call("GetState", path, "(s)")[0]

    entries = {entry.label: entry for entry in plugin.items_for([path])}
    seen = {"labels": list(entries)}
    entries["Always Keep on This Device"].action()
    wait_until(lambda: state() == "synced" or told)
    seen["kept"] = [state(), os.path.exists(path)]
    wait_until(lambda: path in (plugin.CLOUD.pinned or ()))
    seen["kept_items"] = [entry.label for entry in plugin.items_for([path])
                          if entry.name in ("TunaCloudDrive::KeepOnDevice",
                                            "TunaCloudDrive::FreeUpSpace")]
    entries["Free Up Space"].action()
    wait_until(lambda: state() == "online-only" or told)
    seen["freed"] = [state(), os.path.exists(path)]

    entries["Always Keep on This Device"].action()
    wait_until(lambda: state() == "synced" or told)
    with open(path, "w", encoding="utf-8") as file:
        file.write("edited")
    entries["Free Up Space"].action()
    wait_until(lambda: told)
    seen["told"] = list(told)

    # Both at once, with OTHER online-only, so that keeping them has work for
    # each: the edit is synced by keeping it, then edited again.
    told.clear()
    wait_until(lambda: {path, other} <= (plugin.CLOUD.pinned or set()))
    several = {entry.label: entry for entry in plugin.items_for([path, other])}
    seen["several"] = list(several)
    # After the menu: without a mount, an online-only file has no items.
    call("FreeUpSpace", other, "()")
    # The menu has no item for it, as both were kept when it was built.
    plugin.CLOUD.keep_or_free_each((path, other), "Pin")
    wait_until(lambda: state(path) == state(other) == "synced" or told)
    seen["both_kept"] = [state(path), state(other)]
    with open(path, "w", encoding="utf-8") as file:
        file.write("edited again")
    several["Free Up Space"].action()
    wait_until(lambda: told)
    seen["both_freed"] = [os.path.exists(path), state(other), os.path.exists(other)]
    seen["told_several"] = told
    print(json.dumps(seen))


if __name__ == "__main__":
    main()
