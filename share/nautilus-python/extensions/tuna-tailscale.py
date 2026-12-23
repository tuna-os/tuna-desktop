# SPDX-License-Identifier: GPL-3.0-or-later
# SPDX-FileCopyrightText: Tuna OS contributors

"""Files: "Send to Tailscale Device" and "Share on Tailnet".

A nautilus-python extension shipped with Tuna's Tailscale extension
(org.tuna.extensions.Tailscale, docs/extension-ports.md "Tailscale"). It
talks to tailscaled's LocalAPI over its Unix socket, stdlib only:

- Send to Tailscale Device (Taildrop): regular local files go to an online
  target from GET /localapi/v0/file-targets, one
  PUT /localapi/v0/file-put/<StableID>/<escaped name> each, streamed in a
  background thread; a desktop notification reports the result.
- Share on Tailnet / Stop Sharing on Tailnet (Taildrive): one local folder,
  PUT and DELETE /localapi/v0/drive/shares.

It adds nothing unless the Tailscale extension is in
org.tuna.shell.extensions enabled-extensions, tailscaled answers on its
socket, and the node holds the capability (drive:share for sharing,
https://tailscale.com/cap/file-sharing or any file target for sending).

TUNA_TAILSCALE_SOCKET overrides the socket path (the tests' fake daemon).
"""

import html
import http.client
import json
import os
import socket
import stat
import sys
import threading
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

EXTENSION_ID = "org.tuna.extensions.Tailscale"
SETTINGS_SCHEMA = "org.tuna.shell.extensions"
DEFAULT_SOCKET = "/run/tailscale/tailscaled.sock"
LOCALAPI_HOST = "local-tailscaled.sock"
CAP_DRIVE_SHARE = "drive:share"
CAP_FILE_SHARING = "https://tailscale.com/cap/file-sharing"
# Menus are built on the UI thread: a daemon that does not answer within
# this costs one short stall, then CACHE_SECONDS of nothing.
QUERY_TIMEOUT = 0.3
CACHE_SECONDS = 5.0
# A Taildrop transfer waits on the peer; only a stalled one times out.
SEND_TIMEOUT = 60.0
# The logo Tuna's Tailscale extension ships (docs/extensions.md "Icons").
LOGO = "/usr/share/tuna/extensions/icons/hicolor/scalable/status/tailscale-symbolic.svg"


def socket_path():
    return os.environ.get("TUNA_TAILSCALE_SOCKET") or DEFAULT_SOCKET


class LocalAPIError(Exception):
    def __init__(self, status, message):
        super().__init__(f"{status}: {message}")
        self.status = status
        self.message = message


class _UnixConnection(http.client.HTTPConnection):
    def __init__(self, path, timeout):
        super().__init__(LOCALAPI_HOST, timeout=timeout)
        self._path = path

    def connect(self):
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(self.timeout)
        try:
            sock.connect(self._path)
        except OSError:
            sock.close()
            raise
        self.sock = sock


def request(method, path, body=None, *, timeout=QUERY_TIMEOUT, length=None):
    """One LocalAPI request; returns the response body. body is bytes or a
    binary file object (streamed, with length as its Content-Length).
    Raises OSError when the daemon is unreachable, LocalAPIError on a
    non-2xx answer."""
    conn = _UnixConnection(socket_path(), timeout)
    try:
        headers = {}
        if body is not None:
            headers["Content-Length"] = str(len(body) if length is None else length)
        conn.request(method, path, body=body, headers=headers)
        resp = conn.getresponse()
        data = resp.read()
        if not 200 <= resp.status < 300:
            raise LocalAPIError(resp.status, data.decode("utf-8", "replace").strip())
        return data
    except http.client.HTTPException as err:
        raise OSError(str(err)) from err
    finally:
        conn.close()


def get_json(path, timeout=QUERY_TIMEOUT):
    data = request("GET", path, timeout=timeout)
    return json.loads(data) if data.strip() else None


# --- reading tailscaled's answers -------------------------------------------


def capabilities(status):
    """The node's capabilities from GET /localapi/v0/status: .Self.CapMap
    keys, plus the older .Self.Capabilities list."""
    me = (status or {}).get("Self") or {}
    caps = set((me.get("CapMap") or {}).keys())
    caps.update(me.get("Capabilities") or [])
    return caps


def file_targets(answer):
    """(StableID, display name) for each online target in
    GET /localapi/v0/file-targets' list of {Node: {...}}, sorted by name.
    A node without Online is kept: older daemons leave it out."""
    targets = []
    for entry in answer or []:
        node = (entry or {}).get("Node") or {}
        stable_id = node.get("StableID")
        if not stable_id or node.get("Online") is False:
            continue
        name = node.get("ComputedName") or (node.get("Name") or "").split(".")[0]
        name = name or (node.get("Hostinfo") or {}).get("Hostname") or stable_id
        targets.append((stable_id, name))
    return sorted(targets, key=lambda t: (t[1].lower(), t[0]))


def shares(answer):
    """GET /localapi/v0/drive/shares (a list of {name, path, who}, or null)
    as {path: name}."""
    return {s["path"]: s["name"] for s in answer or [] if s.get("path") and s.get("name")}


def share_name(path, taken):
    """A Taildrive share name for path: its folder name lowercased, every
    character tailscaled refuses (drive.NormalizeShareName allows a-z, 0-9,
    _, space and parentheses) as _, and a _2, _3… suffix while taken (a
    set of names other folders use)."""
    base = os.path.basename(os.path.normpath(path)).lower()
    out = []
    for ch in base:
        ok = "a" <= ch <= "z" or "0" <= ch <= "9"
        if ok or (out and out[-1] != "_"):
            out.append(ch if ok else "_")
    name = "".join(out).strip("_") or "folder"
    candidate, n = name, 2
    while candidate in taken:
        candidate, n = f"{name}_{n}", n + 1
    return candidate


# --- what the menus need, cached --------------------------------------------


def enabled_extensions():
    """org.tuna.shell.extensions enabled-extensions; empty without the
    schema (Tuna Desktop not installed) or PyGObject."""
    if Gio is None:
        return []
    source = Gio.SettingsSchemaSource.get_default()
    if source is None or source.lookup(SETTINGS_SCHEMA, True) is None:
        return []
    global _settings
    if _settings is None:
        _settings = Gio.Settings.new(SETTINGS_SCHEMA)
    return list(_settings.get_strv("enabled-extensions"))


_settings = None


def extension_enabled():
    try:
        return EXTENSION_ID in enabled_extensions()
    except Exception:  # never break the context menu
        return False


class State:
    """What tailscaled offers, refreshed at most every CACHE_SECONDS."""

    def __init__(self, clock=time.monotonic):
        self.clock = clock
        self.lock = threading.Lock()
        self.stamp = None
        self.reset()

    def reset(self):
        self.running = False
        self.caps = set()
        self.targets = []
        self.shares = {}
        self.can_send = False

    def invalidate(self):
        with self.lock:
            self.stamp = None

    def get(self):
        with self.lock:
            now = self.clock()
            if self.stamp is None or now - self.stamp >= CACHE_SECONDS:
                self.refresh()
                self.stamp = now
            return self

    def refresh(self):
        self.reset()
        try:
            if not stat.S_ISSOCK(os.stat(socket_path()).st_mode):
                return
            status = get_json("/localapi/v0/status")
        except (OSError, LocalAPIError, ValueError):
            return
        if (status or {}).get("BackendState") != "Running":
            return
        self.running = True
        self.caps = capabilities(status)
        if CAP_DRIVE_SHARE in self.caps:
            try:
                self.shares = shares(get_json("/localapi/v0/drive/shares"))
            except (OSError, LocalAPIError, ValueError):
                self.caps.discard(CAP_DRIVE_SHARE)
        try:
            self.targets = file_targets(get_json("/localapi/v0/file-targets"))
        except (OSError, LocalAPIError, ValueError):
            self.targets = []
        self.can_send = CAP_FILE_SHARING in self.caps or bool(self.targets)


STATE = State()


# --- actions ----------------------------------------------------------------


def wire_body(bus, body):
    """The plain text body as a Notify body: escaped for a server that reads
    markup (a file name may hold a tag), else as it is."""
    try:
        capabilities, = bus.call_sync(
            "org.freedesktop.Notifications", "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications", "GetCapabilities",
            None, None, Gio.DBusCallFlags.NONE, 2000, None).unpack()
    except Exception:  # no answer: Notify reports a missing server
        return body
    return html.escape(body, quote=False) if "body-markup" in capabilities else body


def notify(summary, body):
    """A plain-text notification through org.freedesktop.Notifications."""
    if Gio is None:
        print(f"tuna-tailscale: {summary}: {body}", file=sys.stderr)
        return
    try:
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        bus.call_sync(
            "org.freedesktop.Notifications", "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications", "Notify",
            GLib.Variant("(susssasa{sv}i)", (
                "Files", 0, LOGO if os.path.exists(LOGO) else "network-vpn-symbolic",
                summary, wire_body(bus, body), [],
                {"desktop-entry": GLib.Variant("s", "org.gnome.Nautilus")}, -1)),
            None, Gio.DBusCallFlags.NONE, 2000, None)
    except Exception as err:  # no notification server: keep it in the log
        print(f"tuna-tailscale: {summary}: {body} ({err})", file=sys.stderr)


def put_file(stable_id, path):
    """Send one file with PUT /localapi/v0/file-put/<StableID>/<name>."""
    name = urllib.parse.quote(os.path.basename(path), safe="")
    target = urllib.parse.quote(stable_id, safe="")
    with open(path, "rb") as f:
        size = os.fstat(f.fileno()).st_size
        request("PUT", f"/localapi/v0/file-put/{target}/{name}", f,
                timeout=SEND_TIMEOUT, length=size)


def send_files(stable_id, device, paths):
    """Send paths one after another, then one notification."""
    failed = []
    for path in paths:
        try:
            put_file(stable_id, path)
        except (OSError, LocalAPIError) as err:
            failed.append((path, err))
    if not failed:
        what = os.path.basename(paths[0]) if len(paths) == 1 else f"{len(paths)} files"
        notify(f"Sent to {device}", f"{what} sent over Tailscale.")
    else:
        names = ", ".join(os.path.basename(p) for p, _ in failed)
        reason = getattr(failed[0][1], "message", None) or str(failed[0][1])
        notify(f"Could not send to {device}", f"{names}: {reason}")


def in_background(fn, *args):
    """Run fn off Nautilus's UI thread; LocalAPI calls block."""
    thread = threading.Thread(target=fn, args=args, name="tuna-tailscale", daemon=True)
    thread.start()
    return thread


def share(path, taken):
    name = share_name(path, taken)
    body = json.dumps({"name": name, "path": os.path.abspath(path)}).encode()
    try:
        request("PUT", "/localapi/v0/drive/shares", body, timeout=2.0)
    except (OSError, LocalAPIError) as err:
        notify("Could not share on tailnet", getattr(err, "message", None) or str(err))
    else:
        notify("Shared on tailnet", f"{os.path.basename(path)} is shared as “{name}”.")
    finally:
        STATE.invalidate()
    return name


def unshare(name):
    # tailscaled reads the raw body as the name (not JSON).
    try:
        request("DELETE", "/localapi/v0/drive/shares", name.encode(), timeout=2.0)
    except (OSError, LocalAPIError) as err:
        notify("Could not stop sharing", getattr(err, "message", None) or str(err))
    finally:
        STATE.invalidate()


# --- the menu model ---------------------------------------------------------


class Item:
    """A menu entry independent of Nautilus: action is a callable, children
    a submenu, neither an insensitive row."""

    def __init__(self, name, label, action=None, children=None):
        self.name, self.label, self.action, self.children = name, label, action, children

    def __repr__(self):
        return f"Item({self.name!r}, {self.label!r})"


def items_for(paths, state=None):
    """The entries for local paths (None for a non-local file)."""
    if not paths or any(p is None for p in paths) or not extension_enabled():
        return []
    if all(os.path.isfile(p) for p in paths):
        state = state or STATE.get()
        if not state.can_send:
            return []
        if not state.targets:
            children = [Item("TunaTailscale::NoDevices", "No Devices Online")]
        else:
            children = [Item("TunaTailscale::Send::" + sid, name,
                             action=lambda sid=sid, name=name: in_background(send_files, sid, name, list(paths)))
                        for sid, name in state.targets]
        return [Item("TunaTailscale::SendMenu", "Send to Tailscale Device", children=children)]
    if len(paths) == 1 and os.path.isdir(paths[0]):
        state = state or STATE.get()
        if CAP_DRIVE_SHARE not in state.caps:
            return []
        path = os.path.abspath(paths[0])
        if path in state.shares:
            name = state.shares[path]
            return [Item("TunaTailscale::Unshare", "Stop Sharing on Tailnet",
                         action=lambda: in_background(unshare, name))]
        taken = {n for p, n in state.shares.items() if p != path}
        return [Item("TunaTailscale::Share", "Share on Tailnet",
                     action=lambda: in_background(share, path, taken))]
    return []


def local_path(file_info):
    location = file_info.get_location()
    return location.get_path() if location is not None else None


if Nautilus is not None:
    def _menu_item(item):
        out = Nautilus.MenuItem(name=item.name, label=item.label)
        if item.children is not None:
            submenu = Nautilus.Menu()
            out.set_submenu(submenu)
            for child in item.children:
                submenu.append_item(_menu_item(child))
        elif item.action is not None:
            out.connect("activate", lambda _menu_item, action=item.action: action())
        else:
            out.set_property("sensitive", False)
        return out

    class TunaTailscaleMenuProvider(GObject.GObject, Nautilus.MenuProvider):
        """Send to Tailscale Device / Share on Tailnet in the file menu."""

        def get_file_items(self, files):
            try:
                return [_menu_item(i) for i in items_for([local_path(f) for f in files])]
            except Exception as err:  # never break the context menu
                print(f"tuna-tailscale: {err}", file=sys.stderr)
                return []
