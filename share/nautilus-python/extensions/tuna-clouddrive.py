# SPDX-License-Identifier: GPL-3.0-or-later
# SPDX-FileCopyrightText: Tuna OS contributors

"""Files: "Open in Browser", "Copy Link", "Version History" and "Sharing" for
cloud files, "Always Keep on This Device" and "Free Up Space" for the files and
folders of a mounted drive, "Send to Cloud Drive" for local ones, and an emblem
for the sync state of each file in a cloud folder.

A nautilus-python extension over the cloud drive service's D-Bus interface,
org.tuna.CloudDrive1 (docs/adr/0020-cloud-drive-service.md). The first two use
the address of the page the file already has; neither creates a sharing link.
Version History lists the file's earlier versions in a dialog and restores one
after a confirmation. Sharing lists the shares of the file in a dialog; it is
read-only and cannot change who can see the file.

A file on the GVfs location of a drive's account (dav or davs) has only Open in
Browser and Copy Link. The service decides which file of the drive it is.

Send to Cloud Drive copies local files into a chosen folder of a cloud drive,
where a later sync of the service uploads them, unless it holds local files. It never replaces a file, leaves
the sources where they are and shares nothing.

Always Keep on This Device and Free Up Space, also for several files and folders
at once, show only where the drive is mounted as placeholders: without the
mount, freeing a file's space removes it from the folder, and Files could not
bring it back.

The menu is built on Files's UI thread, so it only reads the lists of cloud
folders and locations kept from when the service appeared on the bus, and for
a file in a cloud folder its metadata and the mount table. Every call is
asynchronous, except the one that Send to Cloud Drive makes from its own thread
while it copies, and none starts the service. An address, a version id or an
error's own text is never logged or shown, a share's name is shown as plain
text but never logged, and no file name or path is logged.

Emblems ask GetState for each local file below a cloud folder, without
blocking, and are asked again when the service says that a state changed.

The packages install it beside the service. Nothing starts the service yet, so
the items appear only while someone runs it. It has not been tested against a
real GVfs mount or inside a running Nautilus.
"""

import os
import pathlib
import re
import shutil
import stat
import sys
import tempfile
import threading
import time
import urllib.parse
from collections import OrderedDict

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
STATE_TIMEOUT = 10_000
# The drive's scan leaves out names with this prefix, so a copy that is not
# finished is never uploaded.
TEMPORARY_PREFIX = ".goutputstream-"
# G_MAXINT: no timeout. RestoreVersion may download the whole file.
RESTORE_TIMEOUT = 2**31 - 1
# Pin may download a large file.
PIN_TIMEOUT = 60 * 60_000
MOUNTINFO = "/proc/self/mountinfo"
# The type of the service's mounts (crates/clouddrive/src/mount.rs).
MOUNT_TYPE = b"fuse.tuna-clouddrive"
NOTIFY_TIMEOUT = 5_000
# The emblem of each state of GetState; a folder has none.
STATE_EMBLEMS = {
    "synced": "object-select-symbolic",
    "syncing": "view-refresh-symbolic",
    "online-only": "weather-overcast-symbolic",
    "web-only": "web-browser-symbolic",
    "error": "dialog-warning-symbolic",
}
# The files that are kept to have their emblems refreshed.
MAX_TRACKED = 10_000
# The GetState calls made at once; each may read and hash a whole file.
MAX_QUERIES = 4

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

# Open and held files are both Failed on the bus.
PIN_MESSAGES = {
    "UnsyncedChanges": "This file has changes that are not synced yet. Sync it first.",
    "WebOnly": "This item only exists on the web, so it cannot be kept on this device.",
    "Offline": MESSAGES["Offline"],
    "NotFound": MESSAGES["NotFound"],
    "InvalidPath": "This file is not in a cloud drive.",
    "Failed": "Something went wrong. The file may be open in an app, or the drive "
              "may be holding it until you accept it.",
}
FREE_MESSAGES = {
    **PIN_MESSAGES,
    "UnsyncedChanges": "This file has changes that are not synced yet, so its space "
                       "was not freed. Sync it first.",
    "WebOnly": "This item only exists on the web, so there is no space to free.",
    "Failed": "The space may not have been freed. The file may be open in an app, or "
              "the drive may be holding it until you accept it.",
}
NO_ANSWER_MESSAGE = ("The cloud drive has not answered. It may still be working. "
                     "Check the file later.")

# For several files and folders at once, and for one folder: one text whatever
# failed, also a lost answer. The call may have done part of the work, so the
# text does not say that nothing happened.
SEVERAL_MESSAGES = {
    "Pin": ("Could not keep everything on this device",
            "Some of the selected items may not have been kept on this device. "
            "Check them later and try again."),
    "FreeUpSpace": ("Could not free up all the space",
                    "The space of some of the selected items may not have been freed. "
                    "Check them later and try again."),
}
FOLDER_MESSAGES = {
    "Pin": ("Could not keep the whole folder on this device",
            "Some files in this folder may not have been kept on this device. "
            "Check it later and try again."),
    "FreeUpSpace": ("Could not free up all space of the folder",
                    "The space of some files in this folder may not have been freed. "
                    "Check it later and try again."),
}

NOT_A_DRIVE_MESSAGE = "Choose a folder in a cloud drive."

# What the service never uploads (crates/clouddrive/src/tree.rs): temporary
# files, by name, and stand-ins of web-only items, by name and content.
STAND_IN_SUFFIX = ".tuna-web"
STAND_IN = b"Tuna Cloud Drives: this item opens in a web browser.\n"


# --- checks -----------------------------------------------------------------


def cloud_path(file_info):
    """The path of a local file that could be a cloud item, else None."""
    return None if file_info.is_directory() else local_path(file_info)


def local_path(file_info):
    """The UTF-8 path of a local file or folder, else None."""
    # The scheme first: GVFS gives remote files a local path through FUSE.
    if file_info.get_uri_scheme() != "file":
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


def is_local_file(path):
    """Whether path is a regular file and not a symlink. One lstat: Nautilus
    does not tell an extension what is a symlink."""
    try:
        return stat.S_ISREG(os.lstat(path).st_mode)
    except OSError:
        return False


def is_local_folder(path):
    """Whether path is a directory and not a symlink."""
    try:
        return stat.S_ISDIR(os.lstat(path).st_mode)
    except OSError:
        return False


def unescape(field):
    """A path of mountinfo, which has some bytes as \\ooo."""
    return re.sub(rb"\\([0-7]{3})", lambda m: bytes([int(m[1], 8) & 0xFF]), field)


def is_mounted_drive(root):
    """Whether the mount on top at root is one of the service's. False if the
    mount table cannot be read or understood."""
    try:
        with open(MOUNTINFO, "rb") as table:
            lines = table.read().splitlines()
        point, kind = os.fsencode(root), None
        for line in lines:
            fields = line.split(b" ")
            # Optional fields, as many as there are, end with a dash.
            its_kind = fields[fields.index(b"-", 6) + 1]
            if unescape(fields[4]) == point:
                kind = its_kind
    except (OSError, ValueError, IndexError):
        return False
    return kind == MOUNT_TYPE


def location_uri(file_info):
    """The URI of a file that could be on a drive's GVfs location, else None."""
    if file_info.get_uri_scheme() not in ("dav", "davs") or file_info.is_directory():
        return None
    return file_info.get_uri()


def uri_parts(uri):
    """The server and the user of a dav or davs URI, and its path's decoded
    parts, else None. GVfs and the service may escape the same URI differently."""
    try:
        parts = urllib.parse.urlsplit(uri)
        default = {"dav": 80, "davs": 443}.get(parts.scheme)
        if default is None or not parts.hostname:
            return None
        port = default if parts.port is None else parts.port
    except ValueError:
        return None
    user = None if parts.username is None else urllib.parse.unquote_to_bytes(parts.username)
    path = tuple(urllib.parse.unquote_to_bytes(p) for p in parts.path.split("/") if p)
    return (parts.scheme, user, parts.hostname, port), path


def is_in_location(location, uri):
    """Whether uri is strictly below location. It only decides whether the menu
    shows; the service decides the mapping."""
    root, file = uri_parts(location), uri_parts(uri)
    if root is None or file is None or root[0] != file[0]:
        return False
    path = file[1]
    return (b"." not in path and b".." not in path
            and len(path) > len(root[1]) and path[:len(root[1])] == root[1])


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


def notify(connection, summary, body, icon="dialog-error-symbolic"):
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
                "Files", 0, icon, summary, body, [],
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


def choose_folder(start, chosen):
    """Ask for a folder, beginning at start, and give its path to
    chosen(path). Nothing happens if the person cancels."""
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gtk

    def answered(dialog, result):
        try:
            path = dialog.select_folder_finish(result).get_path()
        except Exception:  # dismissed
            return
        if path is not None:
            chosen(path)

    dialog = Gtk.FileDialog(title="Send to Cloud Drive", modal=True,
                            initial_folder=Gio.File.new_for_path(start))
    dialog.select_folder(None, None, answered)


def in_background(fn, *args):
    """Run fn off Nautilus's UI thread; copying blocks."""
    thread = threading.Thread(target=fn, args=args, name="tuna-clouddrive", daemon=True)
    thread.start()
    return thread


def never_uploaded(source):
    """Whether a drive would not upload a copy of the file source."""
    name = os.path.basename(source)
    if name.startswith((".goutputstream-", ".xdp-")) or (
            name.startswith(".tuna-clouddrive-") and name.endswith(".tmp")):
        return True
    if not name.endswith(STAND_IN_SUFFIX):
        return False
    descriptor = os.open(source, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with open(descriptor, "rb") as read:
        return read.read(len(STAND_IN) + 1) == STAND_IN


def copy_new_file(source, target):
    """Copy the regular file source to target, which must not exist, through a
    temporary file beside it. Raises FileExistsError if target is there, also
    if it appears during the copy."""
    if os.path.lexists(target):
        raise FileExistsError
    # Neither follow a link nor wait for a pipe that replaced the file.
    descriptor = os.open(source, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with open(descriptor, "rb") as read:
        mode = os.fstat(descriptor).st_mode
        if not stat.S_ISREG(mode):
            raise OSError("not a regular file")
        handle, temporary = tempfile.mkstemp(prefix=TEMPORARY_PREFIX,
                                             dir=os.path.dirname(target))
        try:
            with open(handle, "wb") as write:
                os.fchmod(handle, stat.S_IMODE(mode) & 0o777)
                shutil.copyfileobj(read, write)
                write.flush()
                os.fsync(handle)
            # Unlike rename, link never replaces a file.
            os.link(temporary, target)
        finally:
            os.unlink(temporary)


def files_text(count):
    return "1 file was" if count == 1 else f"{count} files were"


def sent_message(copied, taken, failed):
    """The summary and the body for the outcome of a send, without names."""
    lines = []
    if copied:
        # The drive may be holding new files until the person accepts them.
        later = "It uploads" if copied == 1 else "They upload"
        lines.append(f"{files_text(copied)} copied to the drive folder. {later} at a "
                     "later sync unless the drive is holding local files.")
    if taken:
        lines.append(f"{files_text(taken)} not copied because the name is already taken.")
    if failed:
        lines.append(f"{'1 file' if failed == 1 else f'{failed} files'} could not be copied.")
    summary = "Not all files were copied" if taken or failed else "Copied to the drive folder"
    return summary, " ".join(lines)


class CloudDrive:
    """The service's cloud folders, kept while it is on the bus."""

    def __init__(self):
        self.watch_id = None
        self.connection = None
        self.owner = None
        self.roots = ()
        self.folders = ()  # (name, root) of each, for the menu
        self.listed = False  # whether the roots are those of this service
        self.locations = ()  # the GVfs URI of each drive's account
        self.pinned = None  # the files kept on this device, None while unknown
        self.pinned_read = None  # the token of the read that counts
        self.pinned_since = {}  # what was signalled after it was asked
        self.subscriptions = ()
        self.emblems = None  # told of changed folders and states

    def watch(self):
        """Follow the service's bus name, without starting it."""
        if self.watch_id is None:
            self.watch_id = Gio.bus_watch_name(
                Gio.BusType.SESSION, NAME, Gio.BusNameWatcherFlags.NONE,
                self.appeared, self.vanished)

    def appeared(self, connection, _name, owner):
        self.forget()
        self.connection, self.owner = connection, owner

        def located(connection, result):
            if self.owner != owner:
                return
            try:
                locations, = connection.call_finish(result).unpack()
            except Exception:
                print("tuna-clouddrive: cannot list the cloud locations", file=sys.stderr)
                return
            self.locations = tuple(locations)

        def signalled(member, callback):
            return connection.signal_subscribe(owner, INTERFACE, member, PATH, None,
                                               Gio.DBusSignalFlags.NONE, callback)

        def item_changed(_connection, _sender, _path, _interface, _signal, params):
            if self.owner == owner and self.emblems is not None:
                self.emblems.changed(params.unpack()[0])

        def status_changed(*_signal):
            # No signal tells that the folders changed; the status may.
            if self.owner == owner:
                self.read_folders()
                self.read_pinned()

        def pinned_changed(_connection, _sender, _path, _interface, _signal, params):
            if self.owner != owner:
                return
            path, pinned = params.unpack()
            self.pinned_since[path] = pinned
            if self.pinned is not None:
                self.apply_pinned(path, pinned)

        self.subscriptions = (signalled("ItemStateChanged", item_changed),
                              signalled("StatusChanged", status_changed),
                              signalled("PinnedChanged", pinned_changed))
        self.read_folders()
        self.read_pinned()
        self.call("ListLocations", None, "(as)", LIST_TIMEOUT, located)

    def read_folders(self):
        owner = self.owner

        def listed(connection, result):
            if self.owner != owner:  # the answer of a service that is gone
                return
            try:
                folders, = connection.call_finish(result).unpack()
            except Exception:
                print("tuna-clouddrive: cannot list the cloud folders", file=sys.stderr)
                return
            before, listed_before = self.roots, self.listed
            self.folders = tuple((name, root) for name, root in folders)
            self.roots = tuple(root for _name, root in folders)
            self.listed = True
            self.folders_changed(before)
            # This runs at each StatusChanged, and prune() reads every file.
            stale = not listed_before or before != self.roots
            if stale and self.emblems is not None:
                self.emblems.prune()

        self.call("ListFolders", None, "(a(ss))", LIST_TIMEOUT, listed)

    def read_pinned(self):
        token = self.pinned_read = object()
        self.pinned_since = {}

        def listed(connection, result):
            if self.pinned_read is not token:  # a newer read, or no service
                return
            try:
                paths, = connection.call_finish(result).unpack()
            except Exception:  # also a service that has no ListPinned
                self.pinned = None
                return
            self.pinned = set(paths)
            for path, pinned in self.pinned_since.items():
                self.apply_pinned(path, pinned)

        self.call("ListPinned", None, "(as)", LIST_TIMEOUT, listed)

    def apply_pinned(self, path, pinned):
        (self.pinned.add if pinned else self.pinned.discard)(path)

    def folders_changed(self, before):
        if self.emblems is not None and before != self.roots:
            self.emblems.refresh({*before, *self.roots})

    def forget(self):
        """Drop all that the last service said."""
        for subscription in self.subscriptions:
            self.connection.signal_unsubscribe(subscription)
        before = self.roots
        self.subscriptions, self.owner = (), None
        self.roots, self.folders, self.locations = (), (), ()
        self.listed = False
        self.pinned, self.pinned_read, self.pinned_since = None, None, {}
        self.folders_changed(before)

    def vanished(self, _connection, _name):
        self.forget()

    def call(self, method, params, reply, timeout, done):
        self.connection.call(NAME, PATH, INTERFACE, method, params, GLib.VariantType(reply),
                             Gio.DBusCallFlags.NO_AUTO_START, timeout, None, done)

    def use_address(self, path, use, summary, method="GetWebUrl"):
        """Ask method for the web address of path, a local path or a location's
        URI, and give it to use(url, failed).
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
            self.call(method, GLib.Variant("(s)", (path,)), "(s)", WEB_URL_TIMEOUT, answered)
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

    def keep_or_free(self, path, method, summary, messages):
        """Call method, Pin or FreeUpSpace, on path. Never raises; a failure is
        one notification."""
        def failed(error=None):
            body = failure_message(error, messages, None)
            if body is None:  # no answer of the service's own: a timeout, say
                notify(self.connection, "No answer from the cloud drive", NO_ANSWER_MESSAGE)
            else:
                notify(self.connection, summary, body)

        def answered(connection, result):
            try:
                connection.call_finish(result)
            except Exception as error:
                failed(error)

        try:
            self.call(method, GLib.Variant("(s)", (path,)), "()", PIN_TIMEOUT, answered)
        except Exception as error:
            failed(error)

    def keep_or_free_each(self, paths, method, messages=SEVERAL_MESSAGES):
        """Call method, Pin or FreeUpSpace, on each of paths, the next once the
        last is answered: the service works on one file of a drive at a time,
        and a waiting call would run out of time. Never raises; any failures
        are one notification at the end, with the summary and body that messages
        has for method."""
        left, failures = iter(paths), []

        def answered(connection, result):
            try:
                connection.call_finish(result)
            except Exception:
                failures.append(True)
            send_next()

        def send_next():
            for path in left:
                try:
                    self.call(method, GLib.Variant("(s)", (path,)), "()", PIN_TIMEOUT,
                              answered)
                    return
                except Exception:
                    failures.append(True)
            if failures:
                notify(self.connection, *messages[method])

        send_next()

    def has_item(self, path):
        """Whether the drive knows a file or folder at path, which need not be on disk.
        Blocks; raises if the service does not say."""
        try:
            self.connection.call_sync(
                NAME, PATH, INTERFACE, "GetState", GLib.Variant("(s)", (path,)),
                GLib.VariantType("(s)"), Gio.DBusCallFlags.NO_AUTO_START, STATE_TIMEOUT, None)
        except Exception as error:
            if Gio.DBusError.get_remote_error(error) != ERROR_PREFIX + "NotFound":
                raise
            return False
        return True

    def choose_and_send(self, sources, start):
        """Ask for a folder of a drive and copy sources into it. Never raises."""
        def chosen(folder):
            try:
                in_background(self.send, sources, folder)
            except Exception:
                failed()

        def failed():
            notify(self.connection, "Could not send to the cloud drive", OTHER_MESSAGE)

        try:
            choose_folder(start, chosen)
        except Exception:
            failed()

    def send(self, sources, folder):
        """Copy sources into folder and tell the outcome in one notification.
        Blocks. A source is never changed and no file is replaced."""
        folder = os.path.realpath(folder)
        if not any(folder == root or is_below(root, folder) for root in self.roots):
            notify(self.connection, "Not sent", NOT_A_DRIVE_MESSAGE)
            return
        copied = taken = failed = 0
        for source in sources:
            target = os.path.join(folder, os.path.basename(source))
            try:
                if never_uploaded(source):
                    failed += 1
                    continue
                # The service says nothing of what is on disk but no file, and
                # what is only online is not there to find.
                if os.path.lexists(target) or self.has_item(target):
                    raise FileExistsError
                copy_new_file(source, target)
                copied += 1
            except FileExistsError:
                taken += 1
            except Exception:
                failed += 1
        summary, body = sent_message(copied, taken, failed)
        icon = "dialog-error-symbolic" if taken or failed else "folder-remote-symbolic"
        notify(self.connection, summary, body, icon)


CLOUD = CloudDrive()


# --- emblems ----------------------------------------------------------------


class Emblems:
    """The emblems of the local files that Files has shown.

    Files is not made to wait: an emblem is added when its answer is in. So
    nothing cancels a query for us, and only the newest one of a path counts.
    """

    def __init__(self, cloud):
        self.cloud = cloud
        self.tracked = OrderedDict()  # path: Nautilus.FileInfo, the latest last
        self.waiting = OrderedDict()  # path: Nautilus.FileInfo, not yet asked
        self.asked = {}  # path: (token, Nautilus.FileInfo) of the call that counts
        self.calls = 0  # GetState calls not yet answered, outdated ones too
        cloud.emblems = self

    def update(self, file_info):
        """Add the emblem of file_info, now or later. Failures are silent: a
        file that the drive does not know is one."""
        path = cloud_path(file_info)
        if path is None:
            return
        self.drop(path)
        inside = any(is_below(root, path) for root in self.cloud.roots)
        # Before the folders are listed, any file may turn out to be in one.
        if inside or not self.cloud.listed:
            self.tracked[path] = file_info
            self.tracked.move_to_end(path)
            while len(self.tracked) > MAX_TRACKED:
                self.tracked.popitem(last=False)
        if inside and is_local_file(path):
            self.waiting[path] = file_info
            self.ask()

    def drop(self, path):
        """Forget the query for path. Returns its Nautilus.FileInfo, or None."""
        waiting = self.waiting.pop(path, None)
        asked = self.asked.pop(path, None)
        return asked[1] if asked is not None else waiting

    def ask(self):
        """Start waiting queries, at most MAX_QUERIES at a time. The newest
        first: it is the most likely to be on screen."""
        while self.waiting and self.calls < MAX_QUERIES:
            self.get_state(*self.waiting.popitem())

    def get_state(self, path, file_info):
        token, owner = object(), self.cloud.owner

        def answered(connection, result):
            self.calls -= 1
            if self.asked.get(path, (None,))[0] is token:
                del self.asked[path]
                try:
                    state, = connection.call_finish(result).unpack()
                    # A renamed file keeps its Nautilus.FileInfo.
                    if (self.cloud.owner == owner and state in STATE_EMBLEMS
                            and cloud_path(file_info) == path):
                        file_info.add_emblem(STATE_EMBLEMS[state])
                except Exception:  # no emblem
                    pass
            self.ask()

        try:
            self.cloud.call("GetState", GLib.Variant("(s)", (path,)), "(s)", STATE_TIMEOUT,
                            answered)
        except Exception:  # no emblem
            return
        self.calls += 1
        self.asked[path] = token, file_info

    def changed(self, path):
        """Have Files ask again about path."""
        file_info = self.drop(path)
        file_info = self.tracked.get(path, file_info)
        if file_info is not None:
            file_info.invalidate_extension_info()

    def refresh(self, roots):
        """Have Files ask again about the files below roots."""
        for path in {*self.tracked, *self.waiting, *self.asked}:
            if any(is_below(root, path) for root in roots):
                self.changed(path)

    def prune(self):
        """The folders are listed: stop keeping the files outside them."""
        for path in list(self.tracked):
            if not any(is_below(root, path) for root in self.cloud.roots):
                del self.tracked[path]


EMBLEMS = Emblems(CLOUD)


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
    """A menu entry independent of Nautilus: action is a callable, children a
    submenu."""

    def __init__(self, name, label, action=None, children=None):
        self.name, self.label, self.action, self.children = name, label, action, children

    def __repr__(self):
        return f"Item({self.name!r}, {self.label!r})"


def send_items(paths, cloud):
    """Send to Cloud Drive, for local regular files outside every drive."""
    folders = cloud.folders
    if not folders or any(path == root or is_below(root, path)
                          for path in paths for root in cloud.roots):
        return []
    if not all(is_local_file(path) for path in paths):
        return []
    sources = tuple(paths)

    def to(root):
        return lambda: cloud.choose_and_send(sources, root)

    name, label = "TunaCloudDrive::Send", "Send to Cloud Drive\u2026"
    if len(folders) == 1:
        return [Item(name, label, to(folders[0][1]))]
    return [Item(name, label, children=[
        Item(f"{name}::{index}", drive, to(root))
        for index, (drive, root) in enumerate(folders)])]


def address_items(path, cloud, method="GetWebUrl"):
    """Open in Browser and Copy Link, which only read the file's address."""
    return [
        Item("TunaCloudDrive::OpenInBrowser", "Open in Browser",
             lambda: cloud.use_address(path, launch, "Could not open in the browser", method)),
        Item("TunaCloudDrive::CopyLink", "Copy Link",
             lambda: cloud.use_address(path, copy, "Could not copy the link", method)),
    ]


def pin_items(paths, cloud):
    """Always Keep on This Device and Free Up Space, if every one of paths is a
    local regular file or folder below the root of a mounted drive. The first
    is left out if every one is a file known to be kept on this device: keeping
    a folder again also keeps the files below it that were freed since."""
    # The mount table is read once for each root, however many files there are.
    mounted = [root for root in cloud.roots
               if any(is_below(root, path) for path in paths) and is_mounted_drive(root)]
    if not all(any(is_below(root, path) for root in mounted)
               and (is_local_file(path) or is_local_folder(path)) for path in paths):
        return []
    paths = tuple(paths)
    folders = any(is_local_folder(path) for path in paths)

    def run(method, summary, messages):
        if len(paths) == 1 and folders:
            return lambda: cloud.keep_or_free_each(paths, method, FOLDER_MESSAGES)
        if len(paths) == 1:
            return lambda: cloud.keep_or_free(paths[0], method, summary, messages)
        return lambda: cloud.keep_or_free_each(paths, method)

    keep = Item("TunaCloudDrive::KeepOnDevice", "Always Keep on This Device",
                run("Pin", "Could not keep on this device", PIN_MESSAGES))
    free = Item("TunaCloudDrive::FreeUpSpace", "Free Up Space",
                run("FreeUpSpace", "Could not free up space", FREE_MESSAGES))
    if not folders and cloud.pinned is not None and cloud.pinned.issuperset(paths):
        return [free]
    return [keep, free]


def items_for(paths, cloud=CLOUD):
    """The entries for a selection, given as cloud_path() of each file."""
    if not paths or any(path is None for path in paths):
        return []
    path = paths[0]
    if len(paths) != 1:
        return pin_items(paths, cloud) or send_items(paths, cloud)
    if not any(is_below(root, path) for root in cloud.roots):
        return send_items(paths, cloud)
    return [
        *address_items(path, cloud),
        Item("TunaCloudDrive::VersionHistory", "Version History\u2026",
             lambda: cloud.show_versions(path)),
        Item("TunaCloudDrive::Sharing", "Sharing\u2026",
             lambda: cloud.show_shares(path)),
        *pin_items(paths, cloud),
    ]


def menu_for(files, cloud=CLOUD):
    """The entries for a selection of Nautilus.FileInfo."""
    if len(files) == 1:
        uri = location_uri(files[0])
        if uri is not None:
            if not any(is_in_location(root, uri) for root in cloud.locations):
                return []
            return address_items(uri, cloud, "GetLocationWebUrl")
    if any(f.is_directory() for f in files):
        # A folder has only the items that keep and free it.
        paths = [local_path(f) for f in files]
        return [] if None in paths else pin_items(paths, cloud)
    return items_for([cloud_path(f) for f in files], cloud)


if Nautilus is not None:
    def _menu_item(item):
        out = Nautilus.MenuItem(name=item.name, label=item.label)
        if item.children is None:
            out.connect("activate", lambda _menu_item: item.action())
        else:
            submenu = Nautilus.Menu()
            out.set_submenu(submenu)
            for child in item.children:
                submenu.append_item(_menu_item(child))
        return out

    class TunaCloudDriveMenuProvider(GObject.GObject, Nautilus.MenuProvider):
        """Open in Browser / Copy Link / Version History / Sharing / Always Keep
        on This Device / Free Up Space / Send to Cloud Drive in the file menu."""

        def __init__(self):
            super().__init__()
            try:
                CLOUD.watch()
            except Exception:  # no items, but Files still works
                print("tuna-clouddrive: cannot watch the session bus", file=sys.stderr)

        def get_file_items(self, files):
            try:
                return [_menu_item(i) for i in menu_for(files)]
            except Exception:  # never break the context menu
                print("tuna-clouddrive: cannot build the menu", file=sys.stderr)
                return []

    class TunaCloudDriveInfoProvider(GObject.GObject, Nautilus.InfoProvider):
        """The emblem of each file's sync state."""

        def __init__(self):
            super().__init__()
            try:
                CLOUD.watch()
            except Exception:  # no emblems, but Files still works
                print("tuna-clouddrive: cannot watch the session bus", file=sys.stderr)

        def update_file_info(self, file):
            # Always COMPLETE: nautilus-python cannot set the handle that
            # Nautilus needs for an update that completes later.
            try:
                EMBLEMS.update(file)
            except Exception:  # never break the file list
                print("tuna-clouddrive: cannot add an emblem", file=sys.stderr)
            return Nautilus.OperationResult.COMPLETE
