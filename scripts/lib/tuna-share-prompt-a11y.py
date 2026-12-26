#!/usr/bin/python3
"""The assistive technology of G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION (ADR 0020,
condition 2): raw AT-SPI calls on the bus at ADDRESS, so that the same calls
run with and without xdg-dbus-proxy in between.

Usage:
  tuna-share-prompt-a11y.py find ADDRESS FOUND.json [CONFIRM]
      The positive control, unproxied: walk the shell's accessible tree and
      record the dialog's card, the texts of its labels, its showing
      confirming (CONFIRM, else Share; recorded as "share") and Cancel
      buttons, and every name on the bus. Fails unless there is exactly one of
      each button.
  tuna-share-prompt-a11y.py press ADDRESS FOUND.json
      Unproxied: invoke the recorded Share button's first action. Fails
      unless the action was performed.
  tuna-share-prompt-a11y.py focused ADDRESS FOUND.json share|cancel
      Unproxied: fails unless that recorded button has the focus.
  tuna-share-prompt-a11y.py denied ADDRESS FOUND.json
      Through the proxy: a call Flatpak allows succeeds, and every way to the
      dialog is refused by the proxy, even given the button's exact bus name
      and object path, which a sandboxed app could only guess.
"""
import json
import sys

from gi.repository import Gio, GLib

REGISTRY = "org.a11y.atspi.Registry"
ROOT = "/org/a11y/atspi/accessible/root"
REGISTRY_PATH = "/org/a11y/atspi/registry"
CONTROLLER = REGISTRY_PATH + "/deviceeventcontroller"
ACCESSIBLE = "org.a11y.atspi.Accessible"
ACTION = "org.a11y.atspi.Action"
APP = "tuna-shell-gtk"
SHOWING = 25  # ATSPI_STATE_SHOWING
FOCUSED = 12  # ATSPI_STATE_FOCUSED
# What a filtering proxy answers for a name the client may not talk to.
REFUSED = {"org.freedesktop.DBus.Error.AccessDenied",
           "org.freedesktop.DBus.Error.ServiceUnknown",
           "org.freedesktop.DBus.Error.NameHasNoOwner"}


def connect(address):
    return Gio.DBusConnection.new_for_address_sync(
        address, Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
        | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None)


def call(bus, name, path, interface, member, args=None):
    return bus.call_sync(name, path, interface, member, args, None,
                         Gio.DBusCallFlags.NONE, 5000, None).unpack()


def children(bus, name, path):
    return call(bus, name, path, ACCESSIBLE, "GetChildren")[0]


def accessible_name(bus, name, path):
    return call(bus, name, path, "org.freedesktop.DBus.Properties", "Get",
                GLib.Variant("(ss)", (ACCESSIBLE, "Name")))[0]


def texts(bus, node):
    """The names of the labels below a node, in no particular order."""
    found, todo, seen = [], [node], set()
    while todo and len(seen) < 1000:
        node = todo.pop()
        if node in seen:
            continue
        seen.add(node)
        try:
            if call(bus, *node, ACCESSIBLE, "GetRoleName")[0] == "label":
                found.append(accessible_name(bus, *node))
            todo.extend(children(bus, *node))
        except GLib.Error:
            continue
    return found


def find(bus, confirm="Share"):
    found = {confirm: [], "Cancel": []}
    todo = [(n, p) for n, p in children(bus, REGISTRY, ROOT)
            if accessible_name(bus, n, p) == APP]
    seen = set()
    cards = []  # the dialog and its window are both named Share
    while todo and len(seen) < 20000:
        node = todo.pop()
        if node in seen:
            continue
        seen.add(node)
        try:
            label = accessible_name(bus, *node)
            if label in found:
                role = call(bus, *node, ACCESSIBLE, "GetRoleName")[0]
                states = call(bus, *node, ACCESSIBLE, "GetState")[0]
                if role != "label" and states[0] & (1 << SHOWING):
                    bounds = call(bus, *node, "org.a11y.atspi.Component", "GetExtents",
                                  GLib.Variant("(u)", (1,)))[0]  # window coordinates
                    entry = {"bus": node[0], "path": node[1], "bounds": bounds}
                    if "button" in role:
                        found[label].append(entry)
                    elif label == confirm and bounds[2] > 0:
                        cards.append(entry)
            todo.extend(children(bus, *node))
        except GLib.Error:
            continue  # a node can go away mid-walk
    if any(len(nodes) != 1 for nodes in found.values()) or not cards:
        sys.exit(f"tuna-share-prompt-a11y: not one card, {confirm} and Cancel button: {cards} {found}")
    names = call(bus, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                 "org.freedesktop.DBus", "ListNames")[0]
    # The window covers the screen; the card is the narrower of the two.
    card = min(cards, key=lambda card: card["bounds"][2])
    return {"card": card, "texts": texts(bus, (card["bus"], card["path"])),
            "share": found[confirm][0], "cancel": found["Cancel"][0],
            "names": [n for n in names if n.startswith(":")]}


def refused(bus, what, *request):
    try:
        reply = call(bus, *request)
    except GLib.Error as error:
        remote = Gio.DBusError.get_remote_error(error)
        if remote not in REFUSED:
            sys.exit(f"tuna-share-prompt-a11y: {what} failed, but not by the proxy: {error.message}")
        return
    sys.exit(f"tuna-share-prompt-a11y: the proxy let {what} through: {reply}")


def denied(bus, found):
    # The control: the proxy is up and forwards what Flatpak's rules allow.
    call(bus, REGISTRY, REGISTRY_PATH, REGISTRY, "GetRegisteredEvents")
    share = found["share"]
    refused(bus, "listing the applications", REGISTRY, ROOT, ACCESSIBLE, "GetChildren")
    refused(bus, "synthesising a key", REGISTRY, CONTROLLER,
            "org.a11y.atspi.DeviceEventController", "GenerateKeyboardEvent",
            GLib.Variant("(isu)", (9, "", 2)))
    refused(bus, "pressing Share", share["bus"], share["path"], ACTION, "DoAction",
            GLib.Variant("(i)", (0,)))
    for name in found["names"]:
        if name == bus.get_unique_name():
            continue
        refused(bus, f"walking {name}", name, ROOT, ACCESSIBLE, "GetChildren")
        refused(bus, f"pressing through {name}", name, share["path"], ACTION, "DoAction",
                GLib.Variant("(i)", (0,)))


def main():
    mode, address, path, *confirm = sys.argv[1:]
    bus = connect(address)
    if mode == "find":
        with open(path, "w", encoding="utf-8") as fh:
            json.dump(find(bus, *confirm), fh)
        return
    with open(path, encoding="utf-8") as fh:
        found = json.load(fh)
    if mode == "press":
        share = found["share"]
        done = call(bus, share["bus"], share["path"], ACTION, "DoAction",
                    GLib.Variant("(i)", (0,)))[0]
        if done is not True:
            sys.exit(f"tuna-share-prompt-a11y: DoAction on Share was not performed: {done}")
    elif mode == "focused":
        button = found[confirm[0]]
        states = call(bus, button["bus"], button["path"], ACCESSIBLE, "GetState")[0]
        if not states[0] & (1 << FOCUSED):
            sys.exit(f"tuna-share-prompt-a11y: {confirm[0]} does not have the focus")
    elif mode == "denied":
        denied(bus, found)
    else:
        sys.exit(f"tuna-share-prompt-a11y: unknown mode {mode}")


if __name__ == "__main__":
    main()
