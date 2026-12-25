"""Runs the Files plugin's own functions on the bus of tests/contract.rs.

Usage: files_menu.py PLUGIN NO_PAGE OUTSIDE ITEM...

Prints JSON: the labels for OUTSIDE, the labels and the addresses used for
each ITEM, and the plugin's message for NO_PAGE, an item without a web page.
Only the launcher and the clipboard are stand-ins. PyGObject is required.
"""

import importlib.machinery
import importlib.util
import json
import sys

from gi.repository import Gio, GLib

DEADLINE = 20  # seconds


def load_plugin(path):
    loader = importlib.machinery.SourceFileLoader("tuna_clouddrive_plugin", path)
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


def wait_until(condition):
    """Run the main loop, as Files does, until condition()."""
    expired = []
    timer = GLib.timeout_add_seconds(DEADLINE, lambda: expired.append(True) or True)
    while not condition():
        if expired:
            sys.exit("files_menu.py: no answer in time")
        GLib.MainContext.default().iteration(True)
    GLib.source_remove(timer)


def main():
    plugin_path, no_page, outside, *paths = sys.argv[1:]
    plugin = load_plugin(plugin_path)
    used = []
    plugin.launch = lambda url, _failed: used.append(["launch", url])
    plugin.copy = lambda url, _failed: used.append(["copy", url])

    plugin.CLOUD.watch()
    wait_until(lambda: plugin.CLOUD.roots)
    items = {}
    for path in paths:
        entries = plugin.items_for([path])
        used.clear()
        # The dialogs are version_history.py's and sharing.py's.
        addresses = [e for e in entries
                     if e.name.endswith(("::OpenInBrowser", "::CopyLink"))]
        for count, entry in enumerate(addresses, 1):
            entry.action()
            wait_until(lambda: len(used) == count)
        items[path] = {"labels": [entry.label for entry in entries], "used": list(used)}

    try:
        plugin.CLOUD.connection.call_sync(
            plugin.NAME, plugin.PATH, plugin.INTERFACE, "GetWebUrl",
            GLib.Variant("(s)", (no_page,)), None, Gio.DBusCallFlags.NO_AUTO_START, 10_000, None)
        message = None
    except GLib.Error as error:
        message = plugin.failure_message(error)
    print(json.dumps({
        "outside": [entry.label for entry in plugin.items_for([outside])],
        "items": items,
        "no_page": message,
    }))


if __name__ == "__main__":
    main()
