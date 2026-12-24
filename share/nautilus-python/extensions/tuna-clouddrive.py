# SPDX-License-Identifier: GPL-3.0-or-later
# SPDX-FileCopyrightText: Tuna OS contributors

"""Files: "Open in Browser" and "Copy Link" for files in a cloud folder.

A nautilus-python extension over the cloud drive service's D-Bus interface,
org.tuna.CloudDrive1 (docs/adr/0020-cloud-drive-service.md). Both items use
the address of the page the file already has; neither creates a sharing link.

The menu is built on Files's UI thread, so it only reads the list of cloud
folders kept from when the service appeared on the bus. Every call is
asynchronous and none starts the service. An address or an error's own text
is never logged or shown.

Not installed by any package yet, although the packages ship the service:
ADR 0020 installs this plugin in a later slice.
"""

import pathlib
import sys
import urllib.parse

try:
    from gi.repository import Gio, GLib
except ImportError:  # no PyGObject (the tests)
    Gio = GLib = None

Nautilus = GObject = None
try:
    import gi

    for _version in ("4.1", "4.0"):
        try:
            gi.require_version("Nautilus", _version)
            break
        except ValueError:
            continue
    from gi.repository import GObject, Nautilus  # noqa: F811
except (ImportError, ValueError):  # outside Nautilus (the tests)
    Nautilus = None

NAME = "org.tuna.CloudDrive"
PATH = "/org/tuna/CloudDrive"
INTERFACE = "org.tuna.CloudDrive1"
ERROR_PREFIX = "org.tuna.CloudDrive.Error."
# Milliseconds. GetWebUrl may wait for the storage service.
LIST_TIMEOUT = 10_000
WEB_URL_TIMEOUT = 30_000
NOTIFY_TIMEOUT = 5_000

# Fixed texts without markup characters: a server may read a body as markup.
MESSAGES = {
    "NoWebUrl": "This file has no web page.",
    "NotFound": "The file was not found in the cloud drive.",
    "Offline": "The cloud drive is offline. Try again when you are connected.",
}
OTHER_MESSAGE = "Something went wrong. Try again later."


# --- checks -----------------------------------------------------------------


def cloud_path(file_info):
    """The path of a local file that could be a cloud item, else None."""
    # The scheme first: GVFS gives remote files a local path through FUSE.
    if file_info.get_uri_scheme() != "file" or file_info.is_directory():
        return None
    location = file_info.get_location()
    path = location.get_path() if location is not None else None
    if path is None:
        return None
    try:
        path.encode("utf-8")
    except UnicodeEncodeError:  # D-Bus strings are UTF-8
        return None
    return path


def is_below(root, path):
    """Whether path is strictly below root, by whole components."""
    path = pathlib.PurePosixPath(path)
    return ".." not in path.parts and pathlib.PurePosixPath(root) in path.parents


def is_https(url):
    """Whether url is a plain https address. The service checks this too."""
    if any(c.isspace() or not c.isprintable() for c in url):
        return False
    try:
        parts = urllib.parse.urlsplit(url)
        return parts.scheme == "https" and bool(parts.hostname) and "@" not in parts.netloc
    except ValueError:
        return False


def failure_message(error=None):
    """The fixed text for a failure, chosen by its D-Bus error name only."""
    try:
        name = Gio.DBusError.get_remote_error(error) or ""
    except Exception:  # not a D-Bus error
        name = ""
    if not name.startswith(ERROR_PREFIX):
        return OTHER_MESSAGE
    return MESSAGES.get(name.removeprefix(ERROR_PREFIX), OTHER_MESSAGE)


# --- actions ----------------------------------------------------------------


def notify(connection, summary, body):
    """A notification through org.freedesktop.Notifications, or a line in the
    log when there is no server for it."""
    def log():
        print(f"tuna-clouddrive: {summary}: {body}", file=sys.stderr)

    def sent(connection, result):
        try:
            connection.call_finish(result)
        except Exception:
            log()

    try:
        connection.call(
            "org.freedesktop.Notifications", "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications", "Notify",
            GLib.Variant("(susssasa{sv}i)", (
                "Files", 0, "dialog-error-symbolic", summary, body, [],
                {"desktop-entry": GLib.Variant("s", "org.gnome.Nautilus")}, -1)),
            None, Gio.DBusCallFlags.NONE, NOTIFY_TIMEOUT, None, sent)
    except Exception:
        log()


def display():
    gi.require_version("Gdk", "4.0")
    from gi.repository import Gdk
    return Gdk.Display.get_default()


def launch(url, failed):
    """Open url in the default browser; failed() reports a later failure."""
    def launched(_source, result):
        try:
            Gio.AppInfo.launch_default_for_uri_finish(result)
        except Exception:
            failed()

    # The context lets the browser raise its window.
    Gio.AppInfo.launch_default_for_uri_async(
        url, display().get_app_launch_context(), None, launched)


def copy(url, _failed):
    """Put url on the clipboard as text."""
    display().get_clipboard().set(url)


class CloudDrive:
    """The service's cloud folders, kept while it is on the bus."""

    def __init__(self):
        self.watch_id = None
        self.connection = None
        self.owner = None
        self.roots = ()

    def watch(self):
        """Follow the service's bus name, without starting it."""
        if self.watch_id is None:
            self.watch_id = Gio.bus_watch_name(
                Gio.BusType.SESSION, NAME, Gio.BusNameWatcherFlags.NONE,
                self.appeared, self.vanished)

    def appeared(self, connection, _name, owner):
        self.connection, self.owner, self.roots = connection, owner, ()

        def listed(connection, result):
            if self.owner != owner:  # the answer of a service that is gone
                return
            try:
                folders, = connection.call_finish(result).unpack()
            except Exception:
                print("tuna-clouddrive: cannot list the cloud folders", file=sys.stderr)
                return
            self.roots = tuple(root for _name, root in folders)

        self.call("ListFolders", None, "(a(ss))", LIST_TIMEOUT, listed)

    def vanished(self, _connection, _name):
        self.owner, self.roots = None, ()

    def call(self, method, params, reply, timeout, done):
        self.connection.call(NAME, PATH, INTERFACE, method, params, GLib.VariantType(reply),
                             Gio.DBusCallFlags.NO_AUTO_START, timeout, None, done)

    def use_address(self, path, use, summary):
        """Ask for the web address of path and give it to use(url, failed).
        Never raises; a failure is one notification."""
        def failed(error=None):
            notify(self.connection, summary, failure_message(error))

        def answered(connection, result):
            try:
                url, = connection.call_finish(result).unpack()
                if is_https(url):
                    use(url, failed)
                else:
                    failed()
            except Exception as error:
                failed(error)

        try:
            self.call("GetWebUrl", GLib.Variant("(s)", (path,)), "(s)", WEB_URL_TIMEOUT, answered)
        except Exception as error:
            failed(error)


CLOUD = CloudDrive()


# --- the menu model ---------------------------------------------------------


class Item:
    """A menu entry independent of Nautilus: action is a callable."""

    def __init__(self, name, label, action):
        self.name, self.label, self.action = name, label, action

    def __repr__(self):
        return f"Item({self.name!r}, {self.label!r})"


def items_for(paths, cloud=CLOUD):
    """The entries for a selection, given as cloud_path() of each file."""
    if len(paths) != 1 or paths[0] is None:
        return []
    path = paths[0]
    if not any(is_below(root, path) for root in cloud.roots):
        return []
    return [
        Item("TunaCloudDrive::OpenInBrowser", "Open in Browser",
             lambda: cloud.use_address(path, launch, "Could not open in the browser")),
        Item("TunaCloudDrive::CopyLink", "Copy Link",
             lambda: cloud.use_address(path, copy, "Could not copy the link")),
    ]


if Nautilus is not None:
    def _menu_item(item):
        out = Nautilus.MenuItem(name=item.name, label=item.label)
        out.connect("activate", lambda _menu_item: item.action())
        return out

    class TunaCloudDriveMenuProvider(GObject.GObject, Nautilus.MenuProvider):
        """Open in Browser / Copy Link in the file menu."""

        def __init__(self):
            super().__init__()
            try:
                CLOUD.watch()
            except Exception:  # no items, but Files still works
                print("tuna-clouddrive: cannot watch the session bus", file=sys.stderr)

        def get_file_items(self, files):
            try:
                return [_menu_item(i) for i in items_for([cloud_path(f) for f in files])]
            except Exception:  # never break the context menu
                print("tuna-clouddrive: cannot build the menu", file=sys.stderr)
                return []
