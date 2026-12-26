#!/usr/bin/python3
"""One app asking org.gtk.MountOperationHandler for its mount prompts (#361).

Usage: tuna-mount-handler-client.py REQUESTS REPLIES

Follows REQUESTS, whose lines are TAG<TAB>METHOD<TAB>ARGUMENTS (a JSON
array), and sends each from the same bus connection without waiting for the
ones before it. Each answer is appended to REPLIES as "TAG CODE DETAILS",
CODE being the GMountOperationResult and DETAILS sorted JSON, or as
"TAG error MESSAGE". Close has no result; it logs "TAG done". Runs until
killed.
"""
import json
import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

NAME = "org.gtk.MountOperationHandler"
PATH = "/org/gtk/MountOperationHandler"
# As GTK spells it (gtkdbusinterfaces.xml).
INTERFACE = "org.Gtk.MountOperationHandler"
SIGNATURES = {
    "AskPassword": "(sssssu)",
    "AskQuestion": "(sssas)",
    "ShowProcesses": "(sssaias)",
    "Close": "()",
}

requests = open(sys.argv[1], encoding="utf-8")
replies = open(sys.argv[2], "a", encoding="utf-8", buffering=1)
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
partial = ""


def answered(connection, result, tag):
    try:
        reply = connection.call_finish(result).unpack()
    except GLib.Error as error:
        print(f"{tag} error {error.message}", file=replies)
        return
    if reply:
        code, details = reply
        print(f"{tag} {code} {json.dumps(details, sort_keys=True)}", file=replies)
    else:
        print(f"{tag} done", file=replies)


def follow():
    global partial
    partial += requests.read()
    *lines, partial = partial.split("\n")
    for line in lines:
        tag, method, arguments = line.split("\t")
        parameters = GLib.Variant(SIGNATURES[method], tuple(json.loads(arguments)))
        bus.call(NAME, PATH, INTERFACE, method, parameters, None,
                 Gio.DBusCallFlags.NONE, GLib.MAXINT, None, answered, tag)
    return GLib.SOURCE_CONTINUE


GLib.timeout_add(100, follow)
GLib.MainLoop().run()
