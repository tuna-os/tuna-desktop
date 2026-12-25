"""Lists and restores versions with the Files plugin's own functions, on the
bus of tests/contract.rs.

Usage: version_history.py PLUGIN ITEM...

For each ITEM it activates Version History, chooses the newest version,
cancels once and then confirms. Prints JSON: for each ITEM the number of
versions and the text the dialog shows afterwards. Only the dialog is a
stand-in. PyGObject is required.
"""

import json
import sys

from files_menu import load_plugin, wait_until


class Dialog:
    def __init__(self):
        self.yes, self.busy, self.said = False, False, None

    def confirm(self, _question, answer):
        answer(self.yes)

    def set_busy(self, busy):
        self.busy = busy

    def say(self, text):
        self.said = text

    def is_open(self):
        return True


def main():
    plugin_path, *paths = sys.argv[1:]
    plugin = load_plugin(plugin_path)
    shown = []
    plugin.show_history = shown.append
    plugin.CLOUD.watch()
    wait_until(lambda: plugin.CLOUD.roots)
    seen = {}
    for path in paths:
        [item] = [i for i in plugin.items_for([path]) if i.name.endswith("::VersionHistory")]
        shown.clear()
        item.action()
        wait_until(lambda: shown)
        [history] = shown
        dialog = Dialog()
        history.restore(0, dialog)
        if dialog.busy or dialog.said:
            sys.exit("version_history.py: cancel did something")
        dialog.yes = True
        history.restore(0, dialog)
        wait_until(lambda: dialog.said and not dialog.busy)
        seen[path] = {"versions": len(history.entries), "said": dialog.said}
    print(json.dumps(seen))


if __name__ == "__main__":
    main()
