"""Lists shares with the Files plugin's own functions, on the bus of
tests/contract.rs.

Usage: sharing.py PLUGIN ITEM...

For each ITEM it activates Sharing. Prints JSON: for each ITEM the rows and the
summary the dialog is given, or the text of the notification. Only the dialog
and the notification are stand-ins. PyGObject is required.
"""

import json
import sys

from files_menu import load_plugin, wait_until


def main():
    plugin_path, *paths = sys.argv[1:]
    plugin = load_plugin(plugin_path)
    shown, failed = [], []
    plugin.show_sharing = shown.append
    plugin.notify = lambda _connection, _summary, body: failed.append(body)
    plugin.CLOUD.watch()
    wait_until(lambda: plugin.CLOUD.roots)
    seen = {}
    for path in paths:
        [item] = [i for i in plugin.items_for([path]) if i.name.endswith("::Sharing")]
        shown.clear()
        failed.clear()
        item.action()
        wait_until(lambda: shown or failed)
        if shown:
            [sharing] = shown
            seen[path] = {"rows": sharing.rows, "summary": sharing.summary}
        else:
            [body] = failed
            seen[path] = {"failed": body}
    print(json.dumps(seen))


if __name__ == "__main__":
    main()
