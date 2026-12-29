"""Runs the Files plugin's emblem functions on the bus of tests/contract.rs.

Usage: files_emblems.py PLUGIN PIN ITEM...

Asks for the emblem of each ITEM, a local path, then pins PIN, one of them, and
asks again for each file that the service's signals invalidated, as Files does.
Prints JSON: the emblems of each ITEM at first, and those of PIN after the Pin.
Only the Nautilus file is a stand-in. PyGObject is required.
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
            sys.exit("files_emblems.py: no answer in time")
        GLib.MainContext.default().iteration(True)
    GLib.source_remove(timer)


class LocalFile:
    """The Nautilus.FileInfo of a local file."""

    def __init__(self, path):
        self.path, self.emblems, self.stale = path, [], False

    def get_uri_scheme(self):
        return "file"

    def is_directory(self):
        return False

    def get_location(self):
        return Gio.File.new_for_path(self.path)

    def add_emblem(self, name):
        self.emblems.append(name)

    def invalidate_extension_info(self):
        self.emblems, self.stale = [], True


def emblems_of(plugin, info):
    info.emblems, info.stale = [], False
    done = []
    if plugin.EMBLEMS.query(info, lambda: done.append(True)) is not None:
        wait_until(lambda: done)
    return list(info.emblems)


def main():
    plugin_path, pin, *paths = sys.argv[1:]
    plugin = load_plugin(plugin_path)
    plugin.CLOUD.watch()
    wait_until(lambda: plugin.CLOUD.roots)
    infos = {path: LocalFile(path) for path in paths}
    before = {path: emblems_of(plugin, info) for path, info in infos.items()}

    info, finished = infos[pin], []

    def pinned(connection, result):
        connection.call_finish(result)
        finished.append(True)

    plugin.CLOUD.call("Pin", GLib.Variant("(s)", (pin,)), "()", DEADLINE * 1000, pinned)
    wait_until(lambda: finished and info.stale)
    after = []

    def settled():
        after[:] = emblems_of(plugin, info)
        return not info.stale

    wait_until(settled)
    print(json.dumps({"before": before, "after": after}))


if __name__ == "__main__":
    main()
