"""Sends a file with the Files plugin's own functions, on the bus of
tests/contract.rs.

Usage: send.py PLUGIN SOURCE FOLDER

It activates Send to Cloud Drive for SOURCE and chooses FOLDER. Prints JSON:
the labels of SOURCE's items and the text of the notification. Only the folder
chooser and the notification are stand-ins. PyGObject is required.
"""

import json
import sys

from files_menu import load_plugin, wait_until


def main():
    plugin_path, source, folder = sys.argv[1:]
    plugin = load_plugin(plugin_path)
    said = []
    plugin.choose_folder = lambda _start, chosen: chosen(folder)
    plugin.notify = lambda _connection, _summary, body, _icon=None: said.append(body)
    plugin.CLOUD.watch()
    wait_until(lambda: plugin.CLOUD.roots)
    items = plugin.items_for([source])
    [item] = items
    item.action()
    wait_until(lambda: said)
    [body] = said
    print(json.dumps({"labels": [i.label for i in items], "said": body}))


if __name__ == "__main__":
    main()
