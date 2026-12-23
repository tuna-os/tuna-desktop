#!/usr/bin/env python3
"""Check an extension menu's switch and progress rows (#1971).

Usage: tuna-a11y-menu-rows.py APP_NAME ROW=STATE...

STATE is `on` or `off` for a switch row, or a progress row's fraction.
Prints each row's accessible object path as JSON: a row updated in place
keeps its path, a rebuilt one gets a new one. Exit 1 unless every row is
showing in its state.
"""
import json
import sys

import pyatspi


def find(acc, name):
    """The first showing control named `name`; a label only names one."""
    if (acc.name == name and acc.getRoleName() != "label"
            and acc.getState().contains(pyatspi.STATE_SHOWING)):
        return acc
    for i in range(acc.childCount):
        child = acc.getChildAtIndex(i)
        found = child is not None and find(child, name)
        if found:
            return found
    return None


def matches(acc, state):
    if state in ("on", "off"):
        states = acc.getState()
        checked = (states.contains(pyatspi.STATE_CHECKED)
                   or states.contains(pyatspi.STATE_PRESSED))
        return checked == (state == "on")
    return abs(acc.queryValue().currentValue - float(state)) < 0.001


def main():
    app_name, *rows = sys.argv[1:]
    desktop = pyatspi.Registry.getDesktop(0)
    apps = [desktop.getChildAtIndex(i) for i in range(desktop.childCount)]
    app = next((a for a in apps if a is not None and a.name == app_name), None)
    if app is None:
        print(f"tuna-a11y-menu-rows: no {app_name}", file=sys.stderr)
        return 1
    paths = {}
    for row in rows:
        name, state = row.rsplit("=", 1)
        acc = find(app, name)
        if acc is None or not matches(acc, state):
            print(f"tuna-a11y-menu-rows: {name} is not showing {state}", file=sys.stderr)
            return 1
        paths[name] = acc.path
    print(json.dumps(paths))
    return 0


if __name__ == "__main__":
    sys.exit(main())
