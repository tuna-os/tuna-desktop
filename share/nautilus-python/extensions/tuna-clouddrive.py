# SPDX-License-Identifier: GPL-3.0-or-later
# SPDX-FileCopyrightText: Tuna OS contributors

"""Files: "Open in Browser", "Copy Link", "Version History" and "Sharing" for
cloud files.

A nautilus-python extension over the cloud drive service's D-Bus interface,
org.tuna.CloudDrive1 (docs/adr/0020-cloud-drive-service.md). The first two use
the address of the page the file already has; neither creates a sharing link.
Version History lists the file's earlier versions in a dialog and restores one
after a confirmation. Sharing lists the shares of the file in a dialog; it is
read-only and cannot change who can see the file.

The menu is built on Files's UI thread, so it only reads the list of cloud
folders kept from when the service appeared on the bus. Every call is
asynchronous and none starts the service. An address, a version id or an
error's own text is never logged or shown, and a share's name is shown as plain
text but never logged.

The packages install it beside the service. Nothing starts the service yet, so
the items appear only while someone runs it. It has not been tested inside a
running Nautilus.
"""

import pathlib
import sys
import time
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
# Milliseconds. GetWebUrl, ListVersions and ListShares may wait for the storage
# service.
LIST_TIMEOUT = 10_000
WEB_URL_TIMEOUT = 30_000
VERSIONS_TIMEOUT = 30_000
SHARES_TIMEOUT = 30_000
# G_MAXINT: no timeout. RestoreVersion may download the whole file.
RESTORE_TIMEOUT = 2**31 - 1
NOTIFY_TIMEOUT = 5_000

# Fixed texts without markup characters: a server may read a body as markup.
MESSAGES = {
    "NoWebUrl": "This file has no web page.",
    "NotFound": "The file was not found in the cloud drive.",
    "Offline": "The cloud drive is offline. Try again when you are connected.",
}
OTHER_MESSAGE = "Something went wrong. Try again later."

VERSIONS_MESSAGES = {
    "UnsyncedChanges": "This file has changes that are not synced yet. Sync it first.",
    "NoVersions": "This file has no version history.",
    "WebOnly": "This item only exists on the web. Use Open in Browser to see its history.",
    "Offline": MESSAGES["Offline"],
    "NotFound": MESSAGES["NotFound"],
}

# A restore can fail after the server has done it, when the download that
# follows fails or the reply is lost. Such texts must not say otherwise.
RESTORE_MESSAGES = {
    "UnsyncedChanges": "This file has changes that are not synced yet. "
                       "Sync it, then try again.",
    "NoVersions": VERSIONS_MESSAGES["NoVersions"],
    "WebOnly": VERSIONS_MESSAGES["WebOnly"],
    "Offline": "The cloud drive is offline. The version may have been restored. "
               "Check the file when you are connected.",
    "NotFound": "The file or the version was not found. The version may have been "
                "restored. Check the file.",
}
RESTORE_OTHER_MESSAGE = ("Something went wrong. The version may have been restored. "
                         "Check the file before you try again.")
RESTORED_MESSAGE = "The version was restored."

SHARES_MESSAGES = {
    "NoSharing": "Sharing is not available for this file.",
    "Offline": MESSAGES["Offline"],
    "NotFound": MESSAGES["NotFound"],
}
SHARE_KINDS = {"person": "Person", "group": "Group",
               "public-link": "Anyone with the link"}
SHARE_ACCESS = {"view": "can view", "edit": "can edit"}
# The list has only the file's own shares, so it never tells who cannot see it.
SHARES_CAVEAT = ("Only shares of this file itself are listed. Others may still have "
                 "access, for example through a shared folder.")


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


def failure_message(error=None, messages=MESSAGES, other=OTHER_MESSAGE):
    """The fixed text for a failure, chosen by its D-Bus error name only."""
    try:
        name = Gio.DBusError.get_remote_error(error) or ""
    except Exception:  # not a D-Bus error
        name = ""
    if not name.startswith(ERROR_PREFIX):
        return other
    return messages.get(name.removeprefix(ERROR_PREFIX), other)


# --- formatting -------------------------------------------------------------


def size_text(size):
    """A size in bytes, in decimal units as Files shows them."""
    if size < 1000:
        return f"{size} byte" if size == 1 else f"{size} bytes"
    for unit in ("kB", "MB", "GB", "TB", "PB", "EB"):
        size /= 1000
        if round(size, 1) < 1000 or unit == "EB":
            return f"{size:.1f} {unit}"


def version_text(modified, size):
    """A version's local date and time, from Unix seconds, and its size."""
    try:
        when = time.strftime("%x %H:%M", time.localtime(modified))
    except (OverflowError, OSError, ValueError):  # the service's number
        when = "Unknown date"
    return f"{when} \u2014 {size_text(size)}"


def share_row(kind, access, name):
    """A share as (its kind and access, the recipient's name or empty). The
    name stays apart, so that it cannot pose as the rest of the row."""
    text = (f"{SHARE_KINDS.get(kind, 'Other share')} \u2014 "
            f"{SHARE_ACCESS.get(access, 'access unknown')}")
    return text, "" if kind == "public-link" else name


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

    def show_versions(self, path):
        """Ask for the earlier versions of path and show them. Never raises; a
        failure is one notification."""
        def failed(error=None):
            notify(self.connection, "Could not show the version history",
                   failure_message(error, VERSIONS_MESSAGES))

        def answered(connection, result):
            try:
                versions, = connection.call_finish(result).unpack()
                show_history(History(self, path, versions))
            except Exception as error:
                failed(error)

        try:
            self.call("ListVersions", GLib.Variant("(s)", (path,)), "(a(sxt))",
                      VERSIONS_TIMEOUT, answered)
        except Exception as error:
            failed(error)

    def show_shares(self, path):
        """Ask for the shares of path and show them. Never raises; a failure is
        one notification."""
        def failed(error=None):
            notify(self.connection, "Could not show the sharing",
                   failure_message(error, SHARES_MESSAGES))

        def answered(connection, result):
            try:
                shares, = connection.call_finish(result).unpack()
                show_sharing(Sharing(path, shares))
            except Exception as error:
                failed(error)

        try:
            self.call("ListShares", GLib.Variant("(s)", (path,)), "(a(sss))",
                      SHARES_TIMEOUT, answered)
        except Exception as error:
            failed(error)


CLOUD = CloudDrive()


# --- version history --------------------------------------------------------


class Entry:
    def __init__(self, version_id, text):
        self.version_id, self.text = version_id, text


class History:
    """The versions of one file, and restoring one of them.

    The dialog is given to restore() as view: confirm(question, answer) calls
    answer(bool); set_busy(bool) disables the Restore buttons; say(text) shows
    an outcome; is_open() tells whether it can still be seen.
    """

    def __init__(self, cloud, path, versions):
        self.cloud, self.path = cloud, path
        self.entries = [Entry(version_id, version_text(modified, size))
                        for version_id, modified, size in versions]
        self.summary = ("Versions of this file, as listed by the cloud drive."
                        if self.entries else "There are no earlier versions of this file.")
        self.running = False

    def restore(self, index, view):
        """Restore entries[index], after a confirmation."""
        if self.running:
            return
        entry = self.entries[index]

        def answer(yes):
            if yes and not self.running:
                self.send(entry, view)

        view.confirm(f"Restore the version from {entry.text}?", answer)

    def send(self, entry, view):
        def finished(text):
            self.running = False
            if view.is_open():
                view.set_busy(False)
                view.say(text)
            else:
                notify(self.cloud.connection, "Version History", text)

        def failed(error=None):
            finished(failure_message(error, RESTORE_MESSAGES, RESTORE_OTHER_MESSAGE))

        def answered(connection, result):
            try:
                connection.call_finish(result)
            except Exception as error:
                failed(error)
            else:
                finished(RESTORED_MESSAGE)

        self.running = True
        view.set_busy(True)
        try:
            self.cloud.call("RestoreVersion", GLib.Variant("(ss)", (self.path, entry.version_id)),
                            "()", RESTORE_TIMEOUT, answered)
        except Exception as error:
            failed(error)


class HistoryWindow:
    """The GTK 4 dialog of a History."""

    def __init__(self, history, gtk):
        self.history, self.gtk, self.open, self.buttons = history, gtk, True, []
        self.window = gtk.Window(title="Version History", default_width=420, default_height=360)
        box = gtk.Box(orientation=gtk.Orientation.VERTICAL, spacing=12,
                      margin_top=12, margin_bottom=12, margin_start=12, margin_end=12)

        def label(text):
            return gtk.Label(label=text, wrap=True, xalign=0)

        # A Label shows plain text: a file name is never read as markup.
        name = label(pathlib.PurePosixPath(history.path).name)
        name.add_css_class("heading")
        box.append(name)
        box.append(label(history.summary))

        rows = gtk.ListBox(selection_mode=gtk.SelectionMode.NONE)
        for index, entry in enumerate(history.entries):
            line = gtk.Box(spacing=12, margin_top=6, margin_bottom=6,
                           margin_start=6, margin_end=6)
            text = label(entry.text)
            text.set_hexpand(True)
            line.append(text)
            button = gtk.Button(label="Restore", valign=gtk.Align.CENTER)
            button.update_property([gtk.AccessibleProperty.LABEL],
                                   [f"Restore the version from {entry.text}"])
            button.connect("clicked", self.clicked, index)
            line.append(button)
            self.buttons.append(button)
            # The button takes the keyboard focus, not the row around it.
            rows.append(gtk.ListBoxRow(child=line, activatable=False, focusable=False))
        scrolled = gtk.ScrolledWindow(vexpand=True, hscrollbar_policy=gtk.PolicyType.NEVER)
        scrolled.set_child(rows)
        box.append(scrolled)

        self.status = label("")
        box.append(self.status)
        close = gtk.Button(label="Close", halign=gtk.Align.END)
        close.connect("clicked", lambda _button: self.window.close())
        box.append(close)

        self.window.set_child(box)
        escape = gtk.ShortcutController()
        escape.add_shortcut(gtk.Shortcut(
            trigger=gtk.ShortcutTrigger.parse_string("Escape"),
            action=gtk.NamedAction.new("window.close")))
        self.window.add_controller(escape)
        self.window.connect("close-request", self.closed)

    def clicked(self, _button, index):
        try:
            self.history.restore(index, self)
        except Exception:
            print("tuna-clouddrive: cannot restore from the dialog", file=sys.stderr)
            self.say(OTHER_MESSAGE)

    def closed(self, _window):
        self.open = False
        return False  # go on closing

    def confirm(self, question, answer):
        dialog = self.gtk.AlertDialog(
            message=question, detail="The file in the cloud drive is replaced.",
            buttons=["Cancel", "Restore"], cancel_button=0, default_button=0, modal=True)

        def chosen(dialog, result):
            try:
                yes = dialog.choose_finish(result) == 1
            except Exception:  # dismissed
                yes = False
            try:
                answer(yes)
            except Exception:
                print("tuna-clouddrive: cannot restore from the dialog", file=sys.stderr)
                self.say(RESTORE_OTHER_MESSAGE)

        dialog.choose(self.window, None, chosen)

    def set_busy(self, busy):
        for button in self.buttons:
            button.set_sensitive(not busy)
        if busy:
            self.say("Restoring\u2026")

    def say(self, text):
        self.status.set_label(text)

    def is_open(self):
        return self.open


def show_history(history):
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gtk
    HistoryWindow(history, Gtk).window.present()


# --- sharing ----------------------------------------------------------------


class Sharing:
    """The shares of one file, as the dialog shows them."""

    def __init__(self, path, shares):
        self.path = path
        self.rows = [share_row(*share) for share in shares]
        found = "" if self.rows else "No shares of this file itself were found. "
        self.summary = found + SHARES_CAVEAT


class SharingWindow:
    """The read-only GTK 4 dialog of a Sharing."""

    def __init__(self, sharing, gtk, pango):
        self.window = gtk.Window(title="Sharing", default_width=420, default_height=360)
        box = gtk.Box(orientation=gtk.Orientation.VERTICAL, spacing=12,
                      margin_top=12, margin_bottom=12, margin_start=12, margin_end=12)

        # A Label shows plain text: a name is never read as markup. A long one
        # without spaces wraps too.
        def label(text):
            return gtk.Label(label=text, wrap=True, wrap_mode=pango.WrapMode.WORD_CHAR,
                             xalign=0)

        name = label(pathlib.PurePosixPath(sharing.path).name)
        name.add_css_class("heading")
        box.append(name)
        box.append(label(sharing.summary))

        rows = gtk.ListBox(selection_mode=gtk.SelectionMode.NONE)
        for text, recipient in sharing.rows:
            line = gtk.Box(orientation=gtk.Orientation.VERTICAL, spacing=3,
                           margin_top=6, margin_bottom=6, margin_start=6, margin_end=6)
            line.append(label(text))
            if recipient:
                line.append(label(recipient))
            # With no button in it, the row itself takes the keyboard focus.
            row = gtk.ListBoxRow(child=line, activatable=False, focusable=True)
            row.update_property([gtk.AccessibleProperty.LABEL],
                                [f"{text}, {recipient}" if recipient else text])
            rows.append(row)
        scrolled = gtk.ScrolledWindow(vexpand=True, hscrollbar_policy=gtk.PolicyType.NEVER)
        scrolled.set_child(rows)
        box.append(scrolled)

        close = gtk.Button(label="Close", halign=gtk.Align.END)
        close.connect("clicked", lambda _button: self.window.close())
        box.append(close)

        self.window.set_child(box)
        escape = gtk.ShortcutController()
        escape.add_shortcut(gtk.Shortcut(
            trigger=gtk.ShortcutTrigger.parse_string("Escape"),
            action=gtk.NamedAction.new("window.close")))
        self.window.add_controller(escape)


def show_sharing(sharing):
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gtk, Pango
    SharingWindow(sharing, Gtk, Pango).window.present()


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
        Item("TunaCloudDrive::VersionHistory", "Version History\u2026",
             lambda: cloud.show_versions(path)),
        Item("TunaCloudDrive::Sharing", "Sharing\u2026",
             lambda: cloud.show_shares(path)),
    ]


if Nautilus is not None:
    def _menu_item(item):
        out = Nautilus.MenuItem(name=item.name, label=item.label)
        out.connect("activate", lambda _menu_item: item.action())
        return out

    class TunaCloudDriveMenuProvider(GObject.GObject, Nautilus.MenuProvider):
        """Open in Browser / Copy Link / Version History / Sharing in the file
        menu."""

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
