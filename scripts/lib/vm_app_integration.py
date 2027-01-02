"""Host side of the marlin-vm app-integration boot (V-PICKER, V-INTROSPECT,
V-XWAYLAND, V-X11-RESIZE/DIALOG/CLIPBOARD/CAPTURE, V-MULTI-OUTPUT, V-GLOBAL-SHORTCUTS, V-SWITCH-MONITOR,
V-SCALE-MIXED, V-BACKGROUND-OUTPUTS, V-BACKGROUND-STOCK, V-PICKER-OUTPUTS, V-PICKER-FLATPAK, V-PICKER-TEARDOWN, V-CAPTURE-LOCK,
V-CAPTURE-CAST-PIXELS, V-CAPTURE-CAST-MONITOR, V-CAPTURE-SCREENSHOT, V-CAPTURE-SCREENSHOT-MULTI, V-CAPTURE-SCREENSHOT-POINTER, V-CAPTURE-SCREENCAST, V-CAPTURE-PICK-COLOR, V-WORKSPACES-SETTINGS, V-MULTITASKING-SETTINGS-APPS-EDGES, V-SETTINGS-APPS, V-REMOTE-LOCK, V-REMOTE-KEYSYM, V-REMOTE-TOUCH, V-REMOTE-CLIPBOARD, V-REMOVABLE-MEDIA,
V-MOUNT-HANDLER, V-ENCRYPTED-MEDIA, V-IME,
V-SHORTCUT-INHIBIT, V-VIEWPORTER, V-PROTOCOL-CLIENTS).

Drives real QEMU input and display changes against the guest fixtures in
packaging/marlin/vm-lane (tuna-vm-picker, tuna-vm-introspect-watch,
tuna-vm-sandbox-client, tuna-vm-xcb-client, tuna-vm-shortcuts-client, tuna-vm-documents-client and the root probe
tuna-vm-app-integration, reached
through tuna-vm-lifecycle's app-* actions; the placed GTK window of
tuna-vm-desktop-gates and its background fixture through its gates-* actions, GNOME Settings' Multitasking
page through tuna-vm-wm-gates' wm-* actions). The guest never synthesizes
input; every click and key below is a QMP input event on the VM's own
USB tablet and keyboard, and every output change is QEMU's own virtio-gpu
scanout hotplug through its D-Bus display (org.qemu.Display1).
"""
import base64
import hashlib
import json
import math
import os
import re
import secrets
import subprocess
import time
import urllib.parse
import xml.etree.ElementTree as ET
import zlib

import drm_hw_cursor
from vm_desktop_gates import (BACKGROUND_KEYS, BLEND_SECONDS, COLOR_TOLERANCE, CYCLE_SECONDS, LAG_SECONDS,
                              MAGENTA, PICTURE_SIZE, REPAINT_SECONDS, SAME_TOLERANCE, STATIC_SECONDS, GateError,
                              near_color, picture_color, widget_point)
from vm_multitasking import (ALL_APPS, ALL_DISPLAYS, APPS_EDGES_GATE, COUNT, CURRENT_APPS, DYNAMIC, EDGE_TILING,
                             FIXED, PAGE, PRIMARY_ONLY, SETTINGS_GATE, applied_values, edge_drop_problems,
                             switcher_items, switcher_problems,
                             in_silent_control, page_focus, value_problems)
from tuna_portal_area import check_area, check_color
from vm_shell_gates import SETTINGS_APP_ID, has, labels_under
from vm_wm_gates import MODAL_PARENT_COLOR, fixed_workspace_problems

# Nautilus file chooser typed-location keys: QEMU qcodes for path characters.
QCODES = {"/": "slash", "-": "minus", ".": "dot", "_": ("shift", "minus")}
TOPLEVEL = (1280, 800)
SECOND = (1024, 768)
# How far V-X11-RESIZE drags the lower right corner.
RESIZE = (80, 60)
PICKER_CASES = (("OpenFile", "cancel"), ("OpenFile", "accept"), ("SaveFile", "cancel"), ("SaveFile", "accept"))
# V-PICKER-OUTPUTS: the second head's mode and scale (1536x864 logical, room
# for the 1100x700 caller under Mutter's 80% auto-maximize threshold).
PICKER_SECOND, PICKER_SCALE = (1920, 1080), 1.25
# V-WORKSPACES-SETTINGS, on the same layout: the fixed counts it steps between.
WORKSPACES_MOST, WORKSPACES_LEAST = 5, 2
# V-SETTINGS-APPS: GNOME Settings > Apps with the visible Flatpak app from tuna-vm.
SETTINGS_APPS_GATE = "V-SETTINGS-APPS"
SETTINGS_APPS_ID = "org.tuna.VmApps"
SETTINGS_APPS_NAME = "Tuna VM Apps client"
SETTINGS_APPS_NATIVE = ("Files", "Settings")
SETTINGS_APPS_ERRORS = ("No Apps Found", "Unable to List Apps")
SETTINGS_APPS_NOT_SANDBOXED = "App is not sandboxed"
SETTINGS_APPS_PERMISSIONS = "Permissions"
SETTINGS_APPS_TOGGLES = (
    ("background", "Run in Background", "Allow activity when the app is closed"),
    ("notifications", "Notifications", "Show system notifications"),
)
# Shown only when the store has an entry for the app (cc-applications-panel.c).
SETTINGS_APPS_CAMERA = ("camera", "Camera", "Take pictures with the camera")
# The same rule; Settings also hides it under disable-microphone (GNOME Settings 51.0).
SETTINGS_APPS_MICROPHONE = ("microphone", "Microphone", "Record audio with the microphone")
SETTINGS_APPS_STORE_KEYS = ("background", "notifications", "camera", "microphone")
# The shell's notification frame (gates-a11y), as vm_removable_media.py reads it.
SETTINGS_APPS_BANNERS = "Notifications"
# How long a notification must stay away, in at least READS readable trees (a
# slow guest may take up to three times as long to give them), and how long
# one may take to show.
SETTINGS_APPS_HOLD, SETTINGS_APPS_READS, SETTINGS_APPS_BANNER_TIMEOUT = 8, 3, 15
SETTINGS_APPS_REGISTER_TIMEOUT = 30
SETTINGS_APPS_TIMEOUT = 30
SETTINGS_APPS_TAB_LIMIT = 120
# V-DEFAULT-HANDLERS: the page and Photos row of GNOME Settings 51.0's
# Apps panel (cc-default-apps-page.blp), the two proof-only desktop apps that
# tuna-vm-app-integration installs and the types the row sets.
DEFAULT_HANDLERS_GATE = "V-DEFAULT-HANDLERS"
DEFAULT_HANDLERS_PAGE = "Default Apps"
DEFAULT_HANDLERS_ROW = "Photos"
DEFAULT_HANDLERS_APPS = {"a": ("org.tuna.VmHandlerA.desktop", "Tuna VM handler A"),
                         "b": ("org.tuna.VmHandlerB.desktop", "Tuna VM handler B")}
DEFAULT_HANDLERS_TYPES = ("image/jpeg", "image/png")
DEFAULT_HANDLERS_STEPS = 12
# V-BACKGROUND-OUTPUTS: the second head's plugged mode and both scales; the
# grid of points compared on each head; how far, in physical pixels, a point
# keeps from a colour's edge; how many points a head must compare, and how many
# of them must tell its placement from each other one.
BACKDROP_SECOND, BACKDROP_SCALES = (1920, 1080), (1.5, 2.0)
BACKDROP_GRID, BACKDROP_MARGIN, BACKDROP_POINTS, BACKDROP_TELLING = (48, 27), 16, 100, 8
BACKDROP_STYLES = ("zoom", "stretched", "centered", "spanned")
# The slideshow's holds, as seconds into its cycle. A hold is shorter than
# REPAINT_SECONDS: its own deadline leaves a capture begun within LAG_SECONDS
# of the hold's start time to finish before the blend.
SLIDESHOW_HOLDS = (("day", "day.png", 0), ("night", "night.svg", STATIC_SECONDS + BLEND_SECONDS))
SLIDESHOW_REPAINT_SECONDS = STATIC_SECONDS - LAG_SECONDS
# V-BACKGROUND-STOCK: each grid point is compared as the mean of a square of
# physical pixels, which evens out the picture's grain and the scaling filter;
# the range a channel may have in the picture's part under it (smooth, no edge);
# and how far each channel's mean may be from the picture's.
STOCK_PATCH, STOCK_SPREAD, STOCK_TOLERANCE = 5, 32, 16
# V-PICKER-FLATPAK: the sandboxed caller, tuna-vm-documents-client.
DOCUMENTS_APP = "org.tuna.VmDocuments"
# V-PICKER-TEARDOWN: its cases in order, for each caller role, and the installed
# program and package that serve the GNOME file chooser.
TEARDOWN_ROLES = ("x11", "wayland")
TEARDOWN_CASES = ("provider-exit", "provider-restart", "caller-exit", "new-caller")
PICKER_PROVIDER, PICKER_PACKAGE = "/usr/bin/nautilus", "nautilus"
# The document portal's mount as a Flatpak app sees it, and as the portal names
# it to one; GetMountPoint tells a host process /run/user/UID/doc.
SANDBOX_DOCUMENTS = "/run/flatpak/doc"
# Every gate this boot records, in order.
# The shell's switch-monitor popup: its layer-shell namespace
# (crates/shell-gtk/src/monitor_switch.rs NAMESPACE) and GNOME's choices in
# Meta.MonitorSwitchConfigType order (switchMonitor.js); the last two only
# with a built-in panel.
SWITCH_POPUP = "tuna-monitor-switch"
SWITCH_CHOICES = ("Mirror", "Join Displays", "External Only", "Built-in Only")

# V-GLOBAL-SHORTCUTS: the one shortcut tuna-vm-shortcuts-client binds, GNOME
# Settings' provider and the shell's shortcut-inhibit question (its layer
# namespace, tuna_shell_control::SHORTCUT_CONSENT_NAMESPACE, and title).
SHORTCUT_ID, SHORTCUT_TEXT = "tuna-vm", "Tuna VM shortcut"
SHORTCUT_PROVIDER = "org.gnome.Settings.GlobalShortcutsProvider"
CONSENT_LAYER, CONSENT_TITLE = "tuna-shortcut-consent", "Allow inhibiting shortcuts"
# Per caller, the key the app asks for and the one the user rebinds it to, both
# with Ctrl+Alt; distinct, so one app's saved binding never collides with the other's.
SHORTCUT_KEYS = {"native": ("y", "u"), "flatpak": ("i", "o")}
SHORTCUT_CASES = {"unidentified": ("refused",),
                  **{role: ("cancel", "add", "rebind", "app-restart", "service-restart") for role in SHORTCUT_KEYS}}
SHORTCUT_BINARIES = {"frontend": "xdg-desktop-portal", "backend": "xdg-desktop-portal-gnome",
                     "provider": "gnome-control-center-global-shortcuts-provider"}

# V-IME: the shell's candidate popup (its layer namespace,
# tuna_shell_control::IBUS_CANDIDATES_NAMESPACE, and window title), GNOME's
# distance under the caret (crates/shell-gtk/src/ibus_panel.rs ARROW_RISE) and
# the shadow's room inside its surface (SHADOW), how far the window is
# dragged, and the installed programs the text goes through.
CANDIDATES_LAYER, CANDIDATES_TITLE = "tuna-ibus-candidates", "Input Method Candidates"
CANDIDATES = ("你", "尼", "泥")
POPUP_RISE, POPUP_SHADOW = 6, 6
IME_MOVE = (65, 45)
IME_BINARIES = {"daemon": ("/usr/bin/ibus-daemon", "ibus"), "bridge": ("/usr/bin/tuna-ibus-bridge", "tuna-desktop")}

# V-SHORTCUT-INHIBIT: the two proof apps of tuna-vm-app-integration's
# CONSENT_APPS, by the button pressed on their question: the desktop ID the
# answer is stored under, the name the question must use and the answer. How
# long the gate watches for something that must not happen.
CONSENT_ROLES = {"allow": ("org.tuna.VmConsentAllow.desktop", "Tuna VM consent allow", "GRANTED"),
                 "deny": ("org.tuna.VmConsentDeny.desktop", "Tuna VM consent deny", "DENIED")}
WATCH_SECONDS = 2
# V-VIEWPORTER: protocol-probe viewporter's window, the green of its source
# (crates/compositor/examples/protocol-probe.rs), how far from the window's
# side edges a pixel is read and how far it may be from that green.
VIEWPORT_APP, VIEWPORT_SIZE, VIEWPORT_GREEN = "tuna-probe-viewport", [480, 300], (51, 209, 122)
VIEWPORT_INSET, VIEWPORT_TOLERANCE = 12, 6

# V-PROTOCOL-CLIENTS: protocol-probe's checks, in the order they run;
# `activation` is last because it leaves GNOME's "is ready" notification.
PROTOCOL_PROBES = ("xdg-foreign-v1", "frame-pacing", "idle-inhibit", "xdg-dialog", "activation")

# V-INTROSPECT-PICK: the portal backend, which its share dialog's window has as
# app ID (xdg-desktop-portal-gnome 51.0 src/xdg-desktop-portal-gnome.c sets it
# as the program name), ScreenCast's source type for a window, and the title of
# each candidate window (tuna-vm-sandbox-client.c, tuna-vm-app-integration).
SHARE_APP = "xdg-desktop-portal-gnome"
SOURCE_MONITOR, SOURCE_WINDOW = 1, 2
PICK_TITLES = {"host": "Tuna VM sandbox host", "dialog": "Tuna VM sandbox dialog",
               "ordinary": "Tuna VM scale wayland"}
# V-INTROSPECT-X11: the X11-only Flatpak app, and the unrelated WM_CLASS its
# window has (tuna-vm-app-integration X11_APP, X11_CLASS).
X11_SANDBOX_APP, X11_SANDBOX_CLASS = "org.tuna.VmSandboxX11", "org.tuna.VmX11Class"

# V-CAPTURE-LOCK: its cases in order, each building on the one before; how long
# a lock may take to end a granted stream, and how long the stream must then
# stay silent, in seconds; and the D-Bus errors that mean the portal is gone
# rather than that it refused.
CAPTURE_CASES = ("granted", "lock-revokes", "stays-revoked", "asks-again")
REVOKE_SECONDS, SILENT_SECONDS = 15, 2
PORTAL_GONE = tuple("org.freedesktop.DBus.Error." + name for name in (
    "Disconnected", "NameHasNoOwner", "NoReply", "NoServer", "ServiceUnknown", "Timeout", "TimedOut"))

# V-CAPTURE-CAST-PIXELS: its one case; the colour of V-CAPTURE-LOCK's window
# (tuna-vm-app-integration scale_client_worker).
CAST_CASES = ("frame",)
CAST_COLOUR = (255, 0, 255)

# V-CAPTURE-CAST-MONITOR: its cases in order; the points compared in each half
# of the shot window, as fractions of the window.
MONITOR_CAST_CASES = ("frame", "lock-revokes")
MONITOR_CAST_POINTS = tuple(((x / 8, y / 4), half) for half, columns in enumerate(((1, 2, 3), (5, 6, 7)))
                            for x in columns for y in (1, 2, 3))

# V-CAPTURE-SCREENSHOT: its cases in order; the shell's screenshot UI by its
# layer namespace (tuna_shell_control::SCREENSHOT_NAMESPACE).
SCREENSHOT_CASES = ("escape", "screen", "area", "window", "lock-closes", "locked")
SCREENSHOT_UI = "tuna-screenshot-ui"
# The two windows of its area and window cases (tuna-vm-app-integration
# SHOT_WINDOWS): the captured one's halves; the other is all one colour and
# of another size. The UI describes its selection for screen readers
# (screenshot_ui.rs describe_selection), and grabs a selection's corner
# within half a handle and 4 px (screenshot_ui.rs `hit`).
SHOT_TITLES = {"target": "Tuna VM shot target", "front": "Tuna VM shot front"}
SHOT_HALVES = ((255, 0, 255), (0, 255, 0))
SELECTION_LABEL = re.compile(r"Selected area at x (\d+), y (\d+), width (\d+), height (\d+)")
CORNER_GRAB = 16

# V-CAPTURE-PICK-COLOR: its cases in order. The color picker has the screenshot
# UI's layer namespace. How far, per channel, the two picked points must differ.
PICK_COLOR_CASES = ("pick", "escape", "lock-closes", "locked")
PICK_APART = 48

# V-REMOTE-LOCK: the same four cases for two RemoteDesktop grants, one used by
# Notify* and one by EIS; the switch in GNOME's consent dialog; the evdev keys
# the callers inject through Notify* and through EIS, and the one the lane types
# itself; and the installed program behind each identity.
REMOTE_CASES = CAPTURE_CASES
REMOTE_SWITCH = "Allow Remote Interaction"
INJECTED_KEYS, REAL_KEY = (30, 48), ("c", 46)
NOTIFY_CALLS = tuple(f"{method} {edge}" for method in ("NotifyKeyboardKeycode", "NotifyPointerButton")
                     for edge in ("press", "release"))
REMOTE_BINARIES = {
    "frontend": ("/usr/lib/xdg-desktop-portal", "/usr/libexec/xdg-desktop-portal"),
    "backend": ("/usr/lib/xdg-desktop-portal-gnome", "/usr/libexec/xdg-desktop-portal-gnome"),
    "provider": ("/usr/bin/tuna-compositor",)}


# V-REMOTE-KEYSYM: its cases in order; the Notify calls its caller makes
# (tuna-vm-app-integration REMOTE_KEYSYMS), and what the window must be given,
# as [keyval, modifiers] with GDK's Shift bit: "a", then "!" with Shift held.
KEYSYM_CASES = ("granted", "types", "closed-refuses")
KEYSYM_CALLS = tuple(f"NotifyKeyboardKeysym {keysym:#x} {edge}" for keysym in (0x61, 0x21)
                     for edge in ("press", "release"))
SHIFT_L, KEYSYM_TYPED, REAL_TYPED = 0xffe1, [[0x61, 0], [0x21, 1]], [0x63, 0]

# V-REMOTE-TOUCH: its cases in order; the calls its caller makes for one contact
# and how far it moves it (tuna-vm-app-integration touch, TOUCH_MOVE); and the
# time a client gets to bind wl_touch after its seat gains the capability.
TOUCH_CASES = ("granted", "touches", "closed-refuses")
TOUCH_CALLS = ("NotifyTouchDown", "NotifyTouchMotion", "NotifyTouchUp")
TOUCH_MOVE, TOUCH_SETTLE = 40, 1

# V-REMOTE-CLIPBOARD: its cases in order; the Clipboard calls a closed session's
# caller tries, the one text type both sides use, and the text the caller offers
# (tuna-vm-app-integration CLIPBOARD_TEXT), formatted with the caller's key.
CLIPBOARD_CASES = ("granted", "remote-to-local", "local-to-remote", "closed-refuses")
CLIPBOARD_CALLS = ("SetSelection", "SelectionRead", "SelectionWrite", "SelectionWriteDone")
CLIPBOARD_MIME, CLIPBOARD_TEXT = "text/plain;charset=utf-8", "tuna-vm remote clipboard {}"


# V-CLOUDDRIVE-MOUNT: sample files served by the guest GOA/WebDAV stand-in
# and the online-only file opened explicitly after Nautilus browsing/search.
CLOUDDRIVE_ROOT_FILES = ("readme.txt", "unread.txt", "picture.png", "diagram.svg", "docs")
CLOUDDRIVE_SAMPLES = ("readme.txt", "unread.txt", "picture.png", "diagram.svg", "docs/subfile.txt")
CLOUDDRIVE_TARGET = "unread.txt"
CLOUDDRIVE_TARGET_CONTENT = b"second online-only file\n"
CLOUDDRIVE_TARGET_SHA256 = hashlib.sha256(CLOUDDRIVE_TARGET_CONTENT).hexdigest()
CLOUDDRIVE_OBSERVE_SECONDS = 5


def _unit_directives(text):
    items = []
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith(("#", ";")) or "=" not in line:
            continue
        key, value = line.split("=", 1)
        items.append((key.strip(), value.strip()))
    return items


def clouddrive_defaults_problems(state):
    """Default stock state before copying the example drop-in."""
    problems = []
    if state.get("is_active") != "inactive" or state.get("active_rc") == 0:
        problems.append(f"tuna-clouddrive.service is not inactive by default: {state.get('is_active')}")
    if state.get("is_enabled") == "enabled":
        problems.append("tuna-clouddrive.service is enabled by default")
    if not state.get("unit_exists"):
        problems.append("shipped tuna-clouddrive.service unit is missing")
    else:
        directives = _unit_directives(state.get("unit_text") or "")
        mapping = dict(directives)
        for option in ("NoNewPrivileges", "LockPersonality", "RestrictRealtime"):
            if mapping.get(option) != "yes":
                problems.append(f"shipped unit does not set {option}=yes")
        if any("--placeholders" in value for key, value in directives if key == "ExecStart"):
            problems.append("shipped unit must not pass --placeholders")
    if not state.get("example_exists"):
        problems.append("example drop-in /usr/share/tuna-desktop/examples/tuna-clouddrive/placeholders.conf is missing")
    else:
        example_directives = _unit_directives(state.get("example_text") or "")
        if not any("--placeholders" in value for key, value in example_directives if key == "ExecStart"):
            problems.append("example placeholders.conf does not pass --placeholders")
    if state.get("dropin_exists"):
        problems.append("user placeholders.conf drop-in already exists before the gate")
    if state.get("drive_exists"):
        problems.append("~/Nextcloud already exists before the gate")
    if not state.get("fusermount3"):
        problems.append("fusermount3 (fuse3) is not installed on the VM image")
    if not state.get("dev_fuse"):
        problems.append("/dev/fuse is missing on the VM image")
    if not state.get("nautilus"):
        problems.append("nautilus is not installed on the VM image")
    return problems


def _clouddrive_shown(requests):
    """Request records for a failure message. Who waited for each is long: it
    stays in clouddrive-mount.json."""
    return [{k: v for k, v in r.items() if k not in ("openers", "uninspected")} for r in requests]


def clouddrive_mount_problems(started):
    """Mounted ~/Nextcloud via FUSE without downloading online-only files on mount."""
    problems = []
    if started.get("active") != "active":
        problems.append(f"tuna-clouddrive.service did not become active: {started.get('active')}")
    if started.get("mount_type") != "fuse.tuna-clouddrive":
        problems.append(f"~/Nextcloud mount type is {started.get('mount_type')}, not fuse.tuna-clouddrive")
    root_entries = set(started.get("root_entries") or ())
    missing = [name for name in (*CLOUDDRIVE_ROOT_FILES, ".nomedia") if name not in root_entries]
    if missing:
        problems.append(f"~/Nextcloud missing entries on mount: {missing}")
    if "subfile.txt" not in (started.get("docs_entries") or ()):
        problems.append("~/Nextcloud/docs missing subfile.txt on mount")
    gets = [r for r in started.get("mount_requests") or () if r.get("method") == "GET"]
    if gets:
        problems.append(f"mount/initial sync sent GET requests for online-only files: {_clouddrive_shown(gets)}")
    if started.get("content_files"):
        problems.append(f"content folder not empty on mount: {started.get('content_files')}")
    service_show = started.get("service_show") or {}
    for option in ("NoNewPrivileges", "LockPersonality", "RestrictRealtime"):
        if service_show.get(option) != "no":
            problems.append(f"drop-in did not set {option}=no: {service_show.get(option)}")
    if "--placeholders" not in (service_show.get("ExecStart") or ""):
        problems.append(f"drop-in did not add --placeholders to ExecStart: {service_show.get('ExecStart')}")
    standin_pid = (started.get("standin") or {}).get("pid")
    if not started.get("goa_owner") or not standin_pid or started.get("goa_owner_pid") != standin_pid:
        problems.append(
            f"org.gnome.OnlineAccounts not owned by stand-in pid {standin_pid}: "
            f"owner={started.get('goa_owner')} pid={started.get('goa_owner_pid')}"
        )
    return problems


def clouddrive_browse_problems(observed, *, browse=None, docs=None, back=None,
                               drive_dir="/home/tuna-test/Nextcloud"):
    """Real Nautilus opened ~/Nextcloud, navigated docs/ and back, searched, and downloaded nothing."""
    problems = []
    drive_uri = f"file://{drive_dir.rstrip('/')}"
    docs_uri = f"{drive_uri}/docs"
    if browse is not None:
        if not browse.get("windows") or not any(loc.rstrip("/") == drive_uri for loc in browse.get("locations") or ()):
            problems.append(f"Nautilus did not open {drive_uri}: {browse.get('locations')}")
    if docs is not None:
        if not docs.get("windows") or not any(loc.rstrip("/") == docs_uri for loc in docs.get("locations") or ()):
            problems.append(f"Nautilus Ctrl+L navigation to docs failed: {docs.get('locations')}")
    if back is not None:
        locs = [loc.rstrip("/") for loc in back.get("locations") or ()]
        if not back.get("windows") or drive_uri not in locs or docs_uri in locs:
            problems.append(f"Nautilus Ctrl+L navigation back to Nextcloud failed: {back.get('locations')}")
    if not observed.get("nautilus_saw_drive"):
        problems.append("Nautilus did not open and report ~/Nextcloud")
    search_loc = any(loc.startswith("x-nautilus-search://") for loc in observed.get("locations") or ())
    search_entry = any("readme" in t.lower() for t in observed.get("search_texts") or ())
    if not (search_loc or search_entry):
        problems.append(
            f"Nautilus Ctrl+F search did not become active: locations={observed.get('locations')} "
            f"search_texts={observed.get('search_texts')}"
        )
    browse_gets = [r for r in observed.get("browse_requests") or () if r.get("method") == "GET"]
    if browse_gets:
        problems.append("listing/browsing/search sent GET requests without opening a file: "
                        f"{_clouddrive_shown(browse_gets)}")
    if observed.get("content_files"):
        problems.append(f"content folder not empty after listing/browsing/search: {observed.get('content_files')}")
    if (observed.get("localsearch") or {}).get("nomedia_present") is False:
        problems.append(".nomedia missing from ~/Nextcloud during browsing")
    return problems


def clouddrive_read_problems(result, before_count):
    """Explicitly opening one online-only file downloads and reads its exact content."""
    problems = []
    if result.get("error"):
        problems.append(f"reading {CLOUDDRIVE_TARGET} failed: {result['error']}")
    if result.get("size") != len(CLOUDDRIVE_TARGET_CONTENT):
        problems.append(f"{CLOUDDRIVE_TARGET} size was {result.get('size')}, not {len(CLOUDDRIVE_TARGET_CONTENT)}")
    if result.get("sha256") != CLOUDDRIVE_TARGET_SHA256:
        problems.append(f"{CLOUDDRIVE_TARGET} sha256 was {result.get('sha256')}, not {CLOUDDRIVE_TARGET_SHA256}")
    requests = result.get("requests") or ()
    new_requests = requests[before_count:]
    # A file that was downloaded before the read (a browsing failure, reported
    # there) is read without another GET.
    if not any(r.get("method") == "GET" and r.get("path") == CLOUDDRIVE_TARGET and r.get("status") == 200
               for r in requests):
        problems.append(f"explicit open of {CLOUDDRIVE_TARGET} produced no GET on the WebDAV server: "
                        f"{_clouddrive_shown(new_requests)}")
    if CLOUDDRIVE_TARGET not in (result.get("content_files") or ()):
        problems.append(f"{CLOUDDRIVE_TARGET} missing from content folder after read")
    return problems


def clouddrive_cleanup_problems(cleaned):
    """Gate cleanup left the service, drop-in, mount, Nautilus and stand-in clean."""
    problems = list(cleaned.get("errors") or ())
    if cleaned.get("mounted"):
        problems.append("~/Nextcloud is still mounted after cleanup")
    if cleaned.get("service_active") == "active":
        problems.append("tuna-clouddrive.service is still active after cleanup")
    if cleaned.get("dropin_exists"):
        problems.append("placeholders.conf drop-in still exists after cleanup")
    if cleaned.get("drive_exists"):
        problems.append("~/Nextcloud still exists after cleanup")
    if cleaned.get("nautilus_windows"):
        problems.append(f"Nautilus windows stayed open after cleanup: {cleaned.get('nautilus_windows')}")
    if cleaned.get("standin_alive"):
        problems.append("GOA/WebDAV stand-in stayed alive after cleanup")
    if cleaned.get("unit_restored") is False:
        problems.append("tuna-clouddrive.service did not revert to shipped hardening after daemon-reload")
    if cleaned.get("prior_goa_stopped") and not cleaned.get("goa_owner"):
        problems.append("org.gnome.OnlineAccounts was left without an owner after stopping goa-daemon")
    return problems


class AppError(RuntimeError):
    pass


def type_path(qmp, text):
    for ch in text:
        if "A" <= ch <= "Z":
            qmp.keys("shift", ch.lower())
            continue
        code = "spc" if ch == " " else QCODES.get(ch, ch)
        if isinstance(code, tuple):
            qmp.keys(*code)
        else:
            qmp.keys(code)


def wait_for(predicate, timeout, message, interval=0.5):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = predicate()
        if last:
            return last
        time.sleep(interval)
    raise AppError(message)


def center(rect):
    return rect[0] + rect[2] / 2, rect[1] + rect[3] / 2


def inside(point, rect):
    return rect[0] <= point[0] < rect[0] + rect[2] and rect[1] <= point[1] < rect[1] + rect[3]


def exposed_point(parent, dialog, top=40, screen=(0, 0, *TOPLEVEL)):
    """A point on the parent, within the output `screen`, not covered by the
    dialog or the top panel."""
    px, py, pw, ph = parent
    for x, y in ((px + 20, py + ph - 20), (px + pw - 20, py + ph - 20), (px + 20, max(py + 20, top)),
                 (px + pw - 20, max(py + 20, top)), (px + pw / 2, py + ph - 10)):
        if (inside((x, y), parent) and not inside((x, y), dialog) and y >= top
                and inside((x, y), screen)):
            return int(x), int(y)
    return None


def is_caller_rgb(rgb):
    """The picker caller's solid magenta, also as dimmed under its modal
    dialog (the compositor multiplies every channel alike)."""
    red, green, blue = rgb
    return min(red, blue) > 90 and abs(red - blue) <= 12 and green * 10 <= min(red, blue)


def caller_pixels(image, rect, steps=24):
    """How many points of a grid over the caller's rectangle show its colour."""
    width, height, pixels = image
    points = [(int(rect[0] + rect[2] * (i + 0.5) / steps), int(rect[1] + rect[3] * (j + 0.5) / steps))
              for i in range(steps) for j in range(steps)]
    return sum(is_caller_rgb(ppm_pixel(width, height, pixels, x, y)) for x, y in points
               if 0 <= x < width and 0 <= y < height)


def contains(outer, inner):
    return (outer[0] <= inner[0] and inner[0] + inner[2] <= outer[0] + outer[2]
            and outer[1] <= inner[1] and inner[1] + inner[3] <= outer[1] + outer[3])


def top_bar_problems(scene, outputs, fullscreen=False):
    """GNOME 51's top bar on a multi-monitor desktop: one panel, across the top
    of the primary output; other outputs get none (layout.js puts panelBox on
    the primary monitor only). With `fullscreen`, a fullscreen window covers
    the primary output and the bar is hidden there (layout.js hides panelBox
    while its monitor is inFullscreen), so no output has one."""
    rows = scene.get("outputs") or []
    panels = [layer["rect"] for layer in scene.get("layers") or [] if layer.get("namespace") == "tuna-panel"]
    primary = [o for o in rows if o.get("primary")]
    if len(rows) != outputs or len(primary) != 1:
        return [f"{len(rows)} outputs ({len(primary)} primary), not {outputs} with one primary"]
    rect = primary[0]["rect"]
    problems = []
    if fullscreen:
        if panels:
            problems.append(f"top bar layers {panels} over the fullscreen window on the primary output {rect}")
        return problems
    if len(panels) != 1 or panels[0][:3] != rect[:3] or not 0 < panels[0][3] < rect[3]:
        problems.append(f"top bar layers {panels} are not one bar across the primary output {rect}")
    for output in rows:
        if not output.get("primary") and any(contains(output["rect"], panel) for panel in panels):
            problems.append(f"a top bar on the secondary output {output['name']}")
    return problems


def placed_window(scene, fixture):
    """The one window carrying the placed fixture's nonce app ID."""
    windows = [w for w in scene.get("windows") or [] if w.get("app_id") == fixture.get("app_id")]
    return windows[0] if len(windows) == 1 else None


def popup_open(scene):
    """The switch-monitor popup's layer surface is mapped."""
    return any(layer.get("namespace") == SWITCH_POPUP for layer in scene.get("layers") or ())


def switch_presses(target, current, has_builtin):
    """How many presses of the binding, Super held, leave `target` selected.

    switchMonitor.js `_initialSelection`: the popup opens on the choice after
    the one in effect, with any other configuration (UNKNOWN, 4) counting as
    after the four; each further press steps forward and wraps."""
    items = SWITCH_CHOICES if has_builtin else SWITCH_CHOICES[:2]
    initial = ((SWITCH_CHOICES.index(current) if current else len(SWITCH_CHOICES)) + 1) % len(items)
    return 1 + (items.index(target) - initial) % len(items)


def mirror_mode(display):
    """mutter's create_for_switch_config_all_mirror: the largest mode size the
    first monitor offers that every monitor offers. GetCurrentState hides
    only modes under 800x600 other than the preferred one, never the
    largest common size of two heads that both offer 1024x768."""
    monitors = display["monitors"]
    best = None
    for width, height in monitors[0]["modes"] if monitors else ():
        if (all([width, height] in m["modes"] for m in monitors[1:])
                and (best is None or width * height > best[0] * best[1])):
            best = [width, height]
    return best


def mirror_problem(display):
    """Why GetCurrentState is not GNOME's Mirror, or None: one primary logical
    monitor at 0,0 showing every monitor at the largest common mode."""
    connectors = sorted(m["connector"] for m in display["monitors"])
    if len(connectors) < 2:
        return f"{len(connectors)} monitor(s), nothing to mirror"
    logical = display["logical"]
    if len(logical) != 1:
        return f"{len(logical)} logical monitors, not one showing every monitor"
    only = logical[0]
    if sorted(only["monitors"]) != connectors:
        return f"the logical monitor shows {sorted(only['monitors'])}, not every monitor {connectors}"
    if (only["x"], only["y"]) != (0, 0) or not only["primary"]:
        return f"the mirrored logical monitor is at {only['x']},{only['y']}, primary {only['primary']}"
    expected = mirror_mode(display)
    wrong = {m["connector"]: m["current"] for m in display["monitors"] if m["current"] != expected}
    if expected is None or wrong:
        return f"monitors not all at the largest common mode {expected}: {wrong}"
    return None


def join_problem(display):
    """Why GetCurrentState is not GNOME's Join Displays, or None: one logical
    monitor per monitor at its preferred mode, the primary first at 0,0 and
    the rest side by side along y 0 (create_monitors_config, linear)."""
    monitors = {m["connector"]: m for m in display["monitors"]}
    if len(monitors) < 2:
        return f"{len(monitors)} monitor(s), nothing to join"
    logical = sorted(display["logical"], key=lambda lm: (lm["x"], lm["y"]))
    shown = sorted(c for lm in logical for c in lm["monitors"])
    if len(logical) != len(monitors) or any(len(lm["monitors"]) != 1 for lm in logical) or shown != sorted(monitors):
        return f"logical monitors {[lm['monitors'] for lm in logical]}, not one per monitor {sorted(monitors)}"
    if not logical[0]["primary"] or sum(bool(lm["primary"]) for lm in logical) != 1:
        return f"primary {[lm['primary'] for lm in logical]}: not the first monitor alone"
    x = 0
    for lm in logical:
        monitor = monitors[lm["monitors"][0]]
        if (lm["x"], lm["y"]) != (x, 0):
            return f"{monitor['connector']} at {lm['x']},{lm['y']}, not beside the previous at {x},0"
        if monitor["current"] is None or monitor["current"] != monitor["preferred"]:
            return f"{monitor['connector']} at {monitor['current']}, not its preferred {monitor['preferred']}"
        width, height = monitor["current"]
        x += round((height if lm["transform"] % 2 else width) / lm["scale"])
    return None


def accelerators(text):
    """Every GTK accelerator with a modifier in `text`, each as its set of
    lower-case modifiers and key: GNOME writes one chord in several spellings."""
    names = {"primary": "control", "ctrl": "control"}
    return [frozenset(names.get(part, part) for part in re.findall(r"\w+", found.lower()))
            for found in re.findall(r"(?:<\w+>)+\w+", text)]


def chord(key):
    return frozenset({"control", "alt", key})


def chord_problem(events, session):
    """Why `events` are not one held and released press for `session`, or None:
    Activated (repeated while held), then one Deactivated."""
    names = [event["event"] for event in events]
    if len(names) < 2 or names != ["Activated"] * (len(names) - 1) + ["Deactivated"]:
        return f"the chord delivered {names}, not Activated then one Deactivated"
    if any((event["session"], event["id"]) != (session, SHORTCUT_ID) for event in events):
        return f"the chord was delivered to another session or shortcut: {events}"
    return None


def shortcut_identity_problems(rows):
    """The portal, its GNOME backend and GNOME Settings' provider are each the
    session user's process running the installed, root-owned executable."""
    problems = []
    for name, binary in SHORTCUT_BINARIES.items():
        row = rows.get(name)
        if not row:
            problems.append(f"no {name} process")
        elif (not row["uid"] or row["exe_uid"] != 0 or row["exe_mode"] & 0o022 or not row["package"]
              or row["exe"] not in (f"/usr/lib/{binary}", f"/usr/libexec/{binary}")):
            problems.append(f"the {name} is not the installed {binary}: {row}")
    return problems


def ime_identity_problems(rows):
    """The session's IBus daemon and Tuna's bridge are each the session user's
    one process, running the root-owned executable its package installed."""
    problems = []
    for name, (exe, package) in IME_BINARIES.items():
        row = rows.get(name)
        if not row:
            problems.append(f"the session does not run exactly one IBus {name}")
        elif (not row["uid"] or row["exe"] != exe or row["exe_uid"] != 0 or row["exe_mode"] & 0o022
              or (row["package"] or "").split(" ")[0] != package):
            problems.append(f"the {name} is not the installed {exe} of {package}: {row}")
    return problems


def document_id(uri, mount, name):
    """The document a portal URI names: file://MOUNT/ID/NAME, with the mount
    reported to the host or the sandbox's own, else None."""
    parts = urllib.parse.urlsplit(uri)
    folder, _, file = urllib.parse.unquote(parts.path).rpartition("/")
    parent, _, doc = folder.rpartition("/")
    if ((parts.scheme, parts.netloc, file) != ("file", "", name) or parent not in (mount, SANDBOX_DOCUMENTS)
            or not re.fullmatch(r"[0-9A-Za-z_-]+", doc)):
        return None
    return doc


def response_problem(outcome, response, mount, name):
    """Why a FileChooser Response to a sandboxed caller does not match what
    the user did, or None."""
    code, uris = response["response"], response["uris"]
    if outcome == "cancel":
        good = code == 1 and not uris
    else:
        good = code == 0 and len(uris) == 1 and document_id(uris[0], mount, name)
    return None if good else f"{outcome} answered {code} with {uris}"


def grant_problems(method, doc, target, documents, before):
    """The document portal's new permission data: the one chosen file, for
    the calling app and nobody else."""
    new = sorted(set(documents) - set(before))
    if new != [doc]:
        return [f"documents {new} were granted, not just {doc}"]
    path, apps = documents[doc]["path"], documents[doc]["apps"]
    problems = [] if path == target else [f"document {doc} is {path}, not {target}"]
    if set(apps) != {DOCUMENTS_APP}:
        problems.append(f"document {doc} is granted to {sorted(apps)}, not only to {DOCUMENTS_APP}")
    needed = {"read"} if method == "OpenFile" else {"read", "write"}
    if not needed <= set(apps.get(DOCUMENTS_APP, [])):
        problems.append(f"document {doc} grants {apps.get(DOCUMENTS_APP)}, without {sorted(needed)}")
    return problems


def provider_problems(row):
    """The file chooser provider is the session user's process running the
    root-owned program its package installed."""
    if not row:
        return ["no process provides the file chooser"]
    if (not row["uid"] or row["exe"] != PICKER_PROVIDER or row["exe_uid"] != 0 or row["exe_mode"] & 0o022
            or (row["package"] or "").split(" ")[0] != PICKER_PACKAGE):
        return [f"the file chooser provider is not the installed {PICKER_PROVIDER}: {row}"]
    return []


def same_process(before, after):
    return (before["pid"], before["start_ticks"]) == (after["pid"], after["start_ticks"])


def restarted_provider_problems(before, after):
    """The provider now is a new process of the same installed program."""
    problems = provider_problems(after)
    if problems:
        return problems
    if same_process(before, after):
        problems.append(f"the same provider process {before['pid']} answers after it was killed")
    return problems + [f"the new provider's {key} is {after[key]}, not {before[key]}"
                       for key in ("exe", "sha256", "package") if after[key] != before[key]]


def closed_picker_problems(state, parent, child, answered, code=None):
    """Why a picker that ended is not wholly gone: its dialog closed, focus on
    the caller, and exactly one Response since the caller had `answered` of
    them, with no URI and `code` (None: anything but success)."""
    scene, problems = state["scene"], []
    if any(w["id"] == child for w in scene["windows"]):
        problems.append(f"the dialog is still open (window {child})")
    new = state["client"]["responses"][answered:]
    if len(new) != 1:
        problems.append(f"{len(new)} Responses reached the caller, not one")
    for row in new:
        if row["uris"] or (row["response"] == 0 if code is None else row["response"] != code):
            wanted = "a refusal" if code is None else code
            problems.append(f"the portal answered {row['response']} with {row['uris']}, not {wanted} without a URI")
    if scene["focused"] != parent:
        problems.append(f"focus is on {scene['focused']}, not the caller's window {parent}")
    return problems


def dead_focus(scene):
    """The focused window ID when no such window exists, else None."""
    focused = scene["focused"]
    return None if focused is None or any(w["id"] == focused for w in scene["windows"]) else focused


def delivery_problems(before, after, who):
    """One real key and one real click reached this client."""
    got = [after[name] - before[name] for name in ("keys", "clicks")]
    return [] if got == [1, 1] else [f"a key and a click did not reach {who}: it got {got[0]} and {got[1]}"]


def teardown_problems(cases):
    """V-PICKER-TEARDOWN's verdict: every role's every case ran and passed."""
    rows = {(row["role"], row["case"]): row for row in cases}
    problems = []
    for key in ((role, case) for role in TEARDOWN_ROLES for case in TEARDOWN_CASES):
        row = rows.get(key) or {"result": "unmeasured", "reason": "not recorded"}
        if row["result"] != "passed":
            problems.append(f"{' '.join(key)}: {row['result']} ({row.get('reason')})")
    return problems


def probes(events, stage, what):
    return [e for e in events if (e["event"], e.get("stage"), e.get("what")) == ("probe", stage, what)]


def unread_problem(events, stage, what):
    """Why the sandboxed app was not shown to be refused this file, or None."""
    found = probes(events, stage, what)
    if len(found) != 1:
        return f"the app tried {what} {len(found)} times {stage} the request, not once"
    if found[0]["content"] or not found[0]["error"]:
        return f"the app can read {what} {stage} the request"
    return None


def candidates_problem(value):
    """Why the candidate popup is not open under the text cursor, or None:
    ibusCandidatePopup.js opens its box pointer at the caret's left edge."""
    popups = [layer["rect"] for layer in value["scene"].get("layers") or ()
              if layer.get("namespace") == CANDIDATES_LAYER]
    if len(popups) != 1:
        return f"{len(popups)} candidate popups open, not one"
    x, y, _, height = value["engine"]["cursor"]
    expected = (x - POPUP_SHADOW, y + height + POPUP_RISE - POPUP_SHADOW)
    if any(abs(have - want) > 4 for have, want in zip(popups[0][:2], expected)):
        return f"the candidate popup {popups[0]} is not under the text cursor {value['engine']['cursor']}"
    return None


def focus_is(nodes, name):
    """The focused node is called `name`, or is the row whose label says it."""
    for index, node in enumerate(nodes):
        if not node.get("focused"):
            continue
        if node["name"] == name:
            return True
        for below in nodes[index + 1:]:
            if below["depth"] <= node["depth"]:
                break
            if below["name"] == name:
                return True
    return False


def share_rows(nodes):
    """The share dialog's rows in order, as (title, focused). A row is named
    by its title label, below it in the tree."""
    rows = []
    for index, node in enumerate(nodes):
        if node["role"] != "list item":
            continue
        name = node["name"]
        for below in nodes[index + 1:]:
            if name or below["depth"] <= node["depth"]:
                break
            name = below["name"]
        rows.append((name, bool(node.get("focused"))))
    return rows


def share_problems(answer, rects, picked):
    """Why the portal's answer is not one stream of the picked window. The
    windows differ in size, and a window's stream has its window's size."""
    if answer["response"] != 0:
        return [f"Share answered {answer['response']}, not 0"]
    streams = answer["streams"] or []
    if len(streams) != 1:
        return [f"Share gave {len(streams)} streams, not one"]
    properties = streams[0][1]
    problems = []
    if properties.get("source_type") != SOURCE_WINDOW:
        problems.append(f"the stream has source_type {properties.get('source_type')}, not a window's {SOURCE_WINDOW}")
    if properties.get("size") != rects[picked][2:]:
        problems.append(f"the stream is {properties.get('size')}, not the {picked} window's {rects[picked][2:]}")
    return problems


def consent_shown(scene):
    """Whether the shell's shortcut-inhibit question is on screen."""
    return any(layer.get("namespace") == CONSENT_LAYER for layer in scene["layers"] or ())


def viewport_pixels(image, rect, origin, scale):
    """The physical pixels at the window's left, middle and right, half way
    down; `rect` and the output's `origin` are logical."""
    x, y, width, height = rect
    return {place: list(ppm_pixel(*image, int((x + across + 0.5 - origin[0]) * scale),
                                  int((y + height / 2 - origin[1]) * scale)))
            for place, across in (("left", VIEWPORT_INSET), ("middle", width // 2),
                                  ("right", width - VIEWPORT_INSET))}


def live_problems(sample):
    """Why a granted stream is not live: frames came, nothing ended it."""
    state, problems = sample["state"], []
    if state["closed_at"] is not None:
        problems.append("the caller's session was Closed")
    if not sample["node"]["present"]:
        problems.append(f"the granted node {sample['node']['node']} does not exist")
    if not state["frames"]:
        problems.append(f"no frame arrived (pipeline ended: {state['ended'] or 'no'})")
    return problems


def revoked_problems(sample):
    """What a session lock left of a granted stream."""
    problems = []
    if sample["state"]["closed_at"] is None:
        problems.append("the caller's session got no Closed")
    if sample["node"]["present"]:
        problems.append(f"the granted node {sample['node']['node']} still exists")
    return problems


def silence_problems(before, samples, when):
    """A revoked stream stayed so in every sample: no frame more than the
    caller had `before`, no node, and a caller that would have reported them."""
    first, last = samples[0]["state"], samples[-1]["state"]
    problems = []
    if last["now"] - first["now"] < SILENT_SECONDS / 2:
        problems.append(f"the caller stopped reporting {when}")
    more = last["frames"] - before["state"]["frames"]
    if more:
        problems.append(f"{more} frames arrived {when}")
    if any(sample["node"]["present"] for sample in samples):
        problems.append(f"the revoked node {last['node']} exists {when}")
    return problems


def reopen_problems(answer):
    """The portal itself refused a remote for the revoked session."""
    if answer["opened"]:
        return ["the revoked session still opens a PipeWire remote"]
    if not answer["error"] or answer["error"] in PORTAL_GONE:
        return [f"no D-Bus refusal of the revoked session: {answer['error']} ({answer['message']})"]
    return []


def remote_identity_problems(rows):
    """The portal, its GNOME backend and the compositor that provides remote
    input are each the session user's process of the installed executable."""
    problems = []
    for name, executables in REMOTE_BINARIES.items():
        row = rows.get(name)
        if not row:
            problems.append(f"no {name} process")
        elif (not row["uid"] or row["exe_uid"] != 0 or row["exe_mode"] & 0o022 or not row["package"]
              or row["exe"] not in executables):
            problems.append(f"the {name} is not the installed {executables[0]}: {row}")
    return problems


def unrefused(answers, calls):
    """The calls the portal did not itself refuse."""
    return [call for call in calls
            if not (error := answers.get(call)) or not error.startswith("org.freedesktop.")
            or error in PORTAL_GONE]


def route_problems(attempt, when):
    """Both revoked RemoteDesktop sessions' injection routes are dead: the
    portal itself refused each of one session's Notify* calls, and the other
    session's EIS client was disconnected and the compositor closed its socket.
    A locked session hands the test window no input, so this, unlike the window,
    shows a route left live."""
    problems = []
    live = unrefused(attempt["notify"], NOTIFY_CALLS)
    if live:
        problems.append(f"the portal did not refuse {', '.join(live)} {when}: {attempt['notify']}")
    if attempt["eis"] != "dead":
        problems.append(f"the EIS client still sends {when}")
    if attempt["fd"] != "hangup":
        problems.append(f"the EIS socket is still open {when}")
    return problems


def screenshot_ui_shown(scene):
    return any(layer.get("namespace") == SCREENSHOT_UI for layer in scene.get("layers") or [])


def output_pixels(display):
    """The primary logical monitor's size in pixels."""
    connector = next(row for row in display["logical"] if row["primary"])["monitors"][0]
    return next(row["current"] for row in display["monitors"] if row["connector"] == connector)


def refused_screenshot_problems(answer, new_files):
    """A request that must give the app nothing."""
    problems = []
    if answer["response"] == 0:
        problems.append("the request answered 0")
    if answer.get("uri"):
        problems.append(f"the request returned the URI {answer['uri']}")
    if new_files:
        problems.append(f"new pictures were saved: {sorted(new_files)}")
    return problems


def granted_screenshot_problems(answer, picture, size):
    """A captured screen: `picture` is the returned file as decoded."""
    if answer["response"] != 0 or not answer.get("uri"):
        return [f"Capture answered {answer['response']} with URI {answer.get('uri')}"]
    problems = []
    if picture["size"] != size:
        problems.append(f"the picture is {picture['size']}, the output {size}")
    if picture["colors"] < 2:
        problems.append("the picture is a single flat colour")
    return problems


def drag_corners(want, selection):
    """Where to press and release to draw `want` while `selection` shows: a
    press inside it would move it, and one near its corner would resize it."""
    x, y, width, height = want
    sx, sy, sw, sh = selection
    corners = ((x, y), (x + width, y), (x, y + height), (x + width, y + height))
    for press, release in zip(corners, reversed(corners)):
        px, py = press
        inside_it = sx - 1 <= px <= sx + sw + 1 and sy - 1 <= py <= sy + sh + 1
        grabs = any(math.hypot(px - cx, py - cy) <= CORNER_GRAB + 1
                    for cx in (sx, sx + sw) for cy in (sy, sy + sh))
        if not inside_it and not grabs:
            return press, release
    raise AppError(f"every corner of {want} is on the selection {selection}")


def decoded_picture(picture):
    """The guest's picture as (width, height, rgb)."""
    width, height = picture["size"]
    return width, height, zlib.decompress(base64.b64decode(picture["rgb"]))


def colour_problem(image, point, wanted):
    seen = ppm_pixel(*image, *point)
    if any(abs(a - b) > SAME_TOLERANCE for a, b in zip(seen, wanted)):
        return f"the picture has {seen} at {point}, the window has {wanted}"
    return None


def area_screenshot_problems(answer, picture, screen, area, marker):
    """A captured area: `area` of `screen` in pixels, with the window's colour
    at `marker`, a point of the picture."""
    if answer["response"] != 0 or not answer.get("uri"):
        return [f"Capture answered {answer['response']} with URI {answer.get('uri')}"]
    size = list(area[2:])
    if picture["size"] != size or not picture.get("rgb"):
        return [f"the picture is {picture['size']}, the selected area {size}"]
    image = decoded_picture(picture)
    try:
        check_area(image, screen, area)
    except ValueError as error:
        return [str(error)]
    problem = colour_problem(image, marker, SHOT_HALVES[0])
    return [problem] if problem else []


def window_screenshot_problems(answer, picture, size):
    """A captured window: its own size and both of its halves."""
    if answer["response"] != 0 or not answer.get("uri"):
        return [f"Capture answered {answer['response']} with URI {answer.get('uri')}"]
    if picture["size"] != size or not picture.get("rgb"):
        return [f"the picture is {picture['size']}, the window {size}"]
    image = decoded_picture(picture)
    points = [(size[0] * quarter // 4, size[1] // 2) for quarter in (1, 3)]
    return [problem for point, colour in zip(points, SHOT_HALVES)
            if (problem := colour_problem(image, point, colour))]


def pointer_screenshot_problems(on_answer, on_picture, off_answer, off_picture, area, pointer, scale, right_point):
    """Selection-mode Show Pointer pictures: both have the scaled area's size,
    `off` matches `SHOT_HALVES[0]` across the pointer box, `on` differs from
    `off` inside that box, and both match `SHOT_HALVES[1]` at `right_point`."""
    size = [round(value * scale) for value in area[2:]]
    problems = []
    for label, answer, picture in (("on", on_answer, on_picture), ("off", off_answer, off_picture)):
        if answer["response"] != 0 or not answer.get("uri"):
            problems.append(f"{label}: Capture answered {answer['response']} with URI {answer.get('uri')}")
        elif not picture or picture["size"] != size or not picture.get("rgb"):
            problems.append(f"{label}: the picture is {picture and picture['size']}, the selected area {size}")
    if problems:
        return problems
    on_image = decoded_picture(on_picture)
    off_image = decoded_picture(off_picture)
    width, height, _ = off_image
    px = round((pointer[0] - area[0]) * scale)
    py = round((pointer[1] - area[1]) * scale)
    radius = max(16, round(24 * scale))
    x0, x1 = max(0, px - radius), min(width, px + radius + 1)
    y0, y1 = max(0, py - radius), min(height, py + radius + 1)
    box_mismatch = None
    differs = False
    for y in range(y0, y1):
        for x in range(x0, x1):
            off_rgb = ppm_pixel(*off_image, x, y)
            if box_mismatch is None and any(abs(a - b) > SAME_TOLERANCE for a, b in zip(off_rgb, SHOT_HALVES[0])):
                box_mismatch = f"off: pointer box pixel {(x, y)} is {off_rgb}, expected {SHOT_HALVES[0]}"
            on_rgb = ppm_pixel(*on_image, x, y)
            if not differs and any(abs(a - b) > SAME_TOLERANCE for a, b in zip(on_rgb, off_rgb)):
                differs = True
            if box_mismatch is not None and differs:
                break
        if box_mismatch is not None and differs:
            break
    if box_mismatch is not None:
        problems.append(box_mismatch)
    if not differs:
        problems.append(f"on: no pointer pixel differed from off in box [{x0}:{x1}, {y0}:{y1}] around {(px, py)}")
    for label, image in (("on", on_image), ("off", off_image)):
        if problem := colour_problem(image, right_point, SHOT_HALVES[1]):
            problems.append(f"{label}: {problem}")
    return problems


def screenshot_selectors(nodes, scene):
    """Window-selector toggle buttons in `nodes`, translated from each
    top-level Screenshot window's local coordinates to stage coordinates."""
    outputs = scene.get("outputs") or []
    by_name = {row["name"]: row["rect"] for row in outputs}
    primary = next((row["rect"] for row in outputs if row.get("primary")), [0, 0, *TOPLEVEL])
    if any("depth" in node for node in nodes):
        frames = []
        for node in nodes:
            if node.get("depth") == 1 or not frames:
                frames.append([node])
            else:
                frames[-1].append(node)
    else:
        frames = [nodes] if nodes else []
    found = {}
    titles = set(SHOT_TITLES.values())
    for group in frames:
        screen = next((n["name"][7:] for n in group
                       if n.get("name", "").startswith("Screen ") and n["name"][7:] in by_name), None)
        if screen is not None:
            origin = by_name[screen][:2]
        elif any(n.get("name") in ("Selection", "Screen", "Window") for n in group):
            origin = primary[:2]
        elif group[0].get("depth") == 1 and group[0].get("extents"):
            matched = [row["rect"] for row in outputs if row["rect"][2:] == group[0]["extents"][2:]]
            origin = matched[0][:2] if len(matched) == 1 else primary[:2]
        else:
            origin = [0, 0]
        for node in group:
            name = node.get("name")
            if name not in titles or node.get("role", "toggle button") != "toggle button":
                continue
            extents = node.get("extents")
            if not (isinstance(extents, list) and len(extents) == 4):
                continue
            found[name] = {
                "name": name,
                "checked": bool(node.get("checked")),
                "extents": list(extents),
                "rect": [origin[0] + extents[0], origin[1] + extents[1], extents[2], extents[3]],
            }
    return found


def cast_frame_problems(picture, size, steps=24, image=None, record=None):
    """A decoded frame of a window cast: the window's size, and its colour at
    every point of a grid over it. Each problem starts with the step that
    failed. `record` gets the grid's count of points and the first that
    differs."""
    if picture["size"] != size:
        return [f"size: the frame is {picture['size']}, the window {size}"]
    image = image or decoded_picture(picture)
    points = [(size[0] * (2 * i + 1) // (2 * steps), size[1] * (2 * j + 1) // (2 * steps))
              for i in range(steps) for j in range(steps)]
    wrong = [(point, problem) for point in points if (problem := colour_problem(image, point, CAST_COLOUR))]
    if record is not None:
        record["grid"] = {"points": len(points), "differ": len(wrong)}
        if wrong:
            point = wrong[0][0]
            record["first_difference"] = {"point": list(point), "seen": list(ppm_pixel(*image, *point)),
                                          "wanted": list(CAST_COLOUR)}
    return [f"colour: {len(wrong)} of {len(points)} points differ: {wrong[0][1]}"] if wrong else []


def cast_frame_image(picture):
    """The caller's frame as (width, height, rgb), or the problem that stops
    it: no size or rgb (fetch), or rgb that is not a picture of that size
    (decode)."""
    picture = picture if isinstance(picture, dict) else {}
    size, rgb = picture.get("size"), picture.get("rgb")
    if not (isinstance(size, list) and len(size) == 2 and all(isinstance(v, int) and v > 0 for v in size)):
        return None, f"fetch: the frame has no size ({size})"
    if not rgb:
        return None, f"fetch: the frame of {size} has no rgb"
    try:
        image = decoded_picture(picture)
    except (ValueError, TypeError, zlib.error) as error:  # binascii.Error is a ValueError
        return None, f"decode: the rgb of the {size} frame cannot be decoded ({error})"
    if len(image[2]) != size[0] * size[1] * 3:
        return None, f"decode: the {size} frame has {len(image[2])} bytes, not {size[0] * size[1] * 3}"
    return image, None


def monitor_share_problems(answer):
    """Why the portal's answer is not one stream of a monitor."""
    if answer["response"] != 0:
        return [f"Share answered {answer['response']}, not 0"]
    streams = answer["streams"] or []
    if len(streams) != 1:
        return [f"Share gave {len(streams)} streams, not one"]
    source = streams[0][1].get("source_type")
    return [] if source == SOURCE_MONITOR else [f"the stream has source_type {source}, not a monitor's {SOURCE_MONITOR}"]


def screencast_ui_problems(movie, size):
    """A recorded Selection screencast: at least one decoded frame at the
    scaled selection size, with both of the target window's halves."""
    if movie.get("frames", 0) < 1:
        return [f"the recording has {movie.get('frames', 0)} frames"]
    if movie.get("size") != size:
        return [f"the recording is {movie.get('size')}, the selected area {size}"]
    image, problem = cast_frame_image(movie)
    if problem:
        return [problem]
    points = [(size[0] * quarter // 4, size[1] // 2) for quarter in (1, 3)]
    return [problem for point, colour in zip(points, SHOT_HALVES)
            if (problem := colour_problem(image, point, colour))]


def no_color_problems(answer, expected=None):
    """A color request that must give the app nothing."""
    problems = []
    if answer["response"] == 0 or (expected is not None and answer["response"] != expected):
        problems.append(f"the request answered {answer['response']}")
    if answer.get("color") is not None:
        problems.append(f"the request returned the color {answer['color']}")
    return problems


def capture_problems(cases, names=CAPTURE_CASES):
    """V-CAPTURE-LOCK's, V-REMOTE-LOCK's, V-CAPTURE-SCREENSHOT's and
    V-CAPTURE-PICK-COLOR's verdict: every case ran and passed."""
    rows = {row["case"]: row for row in cases}
    problems = []
    for case in names:
        row = rows.get(case) or {"result": "unmeasured", "reason": "not recorded"}
        if row["result"] != "passed":
            problems.append(f"{case}: {row['result']} ({row.get('reason')})")
    return problems


class Lane:
    ime_key = settings_key = ""

    def __init__(self, qmp, connect, out, record, display_bus):
        self.qmp, self.connect, self.out, self.record = qmp, connect, out, record
        self.display_bus = display_bus
        self.agent = connect()
        self.evidence = os.path.join(out, "app-integration")
        os.makedirs(self.evidence, exist_ok=True)
        self.log = []

    def close(self):
        if self.agent is not None:
            self.agent.close()
        with open(os.path.join(self.evidence, "steps.json"), "w") as stream:
            json.dump(self.log, stream, indent=2)

    def app(self, action, *args, timeout=60):
        try:
            value = self.agent.run(action, *args, timeout=timeout)
        except (OSError, RuntimeError, ValueError) as error:
            # A timed-out guest-exec poisons the channel; reconnect once.
            try:
                self.agent.close()
            except (OSError, RuntimeError):
                pass
            self.agent = self.connect()
            raise AppError(f"{action}: {error}") from error
        self.log.append({"action": action, "args": list(args), "result": value, "t": time.time()})
        for key in ("app_error", "gates_error"):
            if isinstance(value, dict) and key in value:
                raise AppError(f"{action}: {value[key]}")
        return value

    def save(self, name, value):
        with open(os.path.join(self.evidence, name), "w") as stream:
            json.dump(value, stream, indent=2)

    def frame(self, name, head=0):
        path = os.path.join(self.evidence, name)
        if head:
            self.qmp.cmd("screendump", filename=path, format="png", device="tuna-gpu", head=head)
        else:
            self.qmp.frame(path)

    # ---- QEMU D-Bus display: virtio-gpu scanout hotplug -----------------
    def set_head(self, head, width, height, x=0, y=0):
        """org.qemu.Display1.Console.SetUIInfo: what a real display client
        sends when a monitor window appears/resizes; zero size disconnects."""
        mm = (int(width * 0.264), int(height * 0.264)) if width else (0, 0)
        result = subprocess.run(
            ["gdbus", "call", "--address", self.display_bus, "--dest", "org.qemu",
             "--object-path", f"/org/qemu/Display1/Console_{head}",
             "--method", "org.qemu.Display1.Console.SetUIInfo",
             str(mm[0]), str(mm[1]), str(x), str(y), str(width), str(height)],
            capture_output=True, text=True, timeout=10)
        self.log.append({"action": "qemu-set-ui-info", "head": head, "size": [width, height],
                         "returncode": result.returncode, "stderr": result.stderr[-400:], "t": time.time()})
        if result.returncode:
            raise AppError(f"SetUIInfo head {head}: {result.stderr.strip()[-300:]}")

    # ---- V-PICKER ------------------------------------------------------
    def picker_state(self, role, key):
        return self.app("app-picker-state", role, key)

    def run_picker(self, role):
        """Four Nautilus outcomes for one caller role; returns failures list."""
        failures = []
        bystander_key, caller_key = secrets.token_hex(8), secrets.token_hex(8)
        bystander = self.app("app-picker-start", "bystander", bystander_key, timeout=90)
        caller = self.app("app-picker-start", role, caller_key, timeout=90)
        evidence = {"role": role, "bystander_start": bystander, "caller_start": caller, "cases": []}
        try:
            evidence["requested"] = [1100, 700]
            # GTK publishes its allocation on its next 50 ms tick after map.
            settled = wait_for(lambda: (lambda s: s if s["client"]["allocation"] != [0, 0] else None)(
                self.picker_state(role, caller_key)), 10, f"{role} caller never allocated")
            client, window = settled["client"], settled["window"]
            evidence["settled"] = settled
            # The X11 caller draws no title bar of its own (a GTK 4 window
            # without a custom one), so as under Mutter the frames client
            # frames it (P-WM-10): the managed rectangle is the requested
            # client size grown by the frame's visible borders.
            managed = list(window["rect"][2:])
            if role == "x11":
                left, right, top, bottom = window.get("x11_frame_extents") or (0, 0, 0, 0)
                if not window.get("x11_framed") or top <= 0:
                    failures.append(f"x11 caller not framed: framed {window.get('x11_framed')}, extents {window.get('x11_frame_extents')}")
                managed = [managed[0] - left - right, managed[1] - top - bottom]
                # A 1100x700 frame covers more than 80% of the 1280x768 work
                # area, so as under Mutter (maybe_automaximize, place.c) it
                # opens maximized: the frame fills the work area and the
                # client fills the frame. Either that or a floating caller
                # at the requested size passes; anything else fails.
                work = [0, 32, TOPLEVEL[0], TOPLEVEL[1] - 32]
                maximized = list(window["rect"]) == work
                size_ok = managed == client["allocation"] and (managed == [1100, 700] or maximized)
            else:
                size_ok = managed == [1100, 700] and client["allocation"] == [1100, 700]
            if not size_ok:
                failures.append(f"{role} caller size: managed {window['rect'][2:]} (client {managed}), GTK {client['allocation']}")
            for method, outcome in PICKER_CASES:
                case = self.picker_case(role, caller_key, bystander_key, method, outcome)
                evidence["cases"].append(case)
                if case["failures"]:
                    failures.extend(f"{role} {method} {outcome}: {f}" for f in case["failures"])
        finally:
            for r, key in ((role, caller_key), ("bystander", bystander_key)):
                try:
                    self.app("app-picker-stop", r, key)
                except AppError as error:
                    failures.append(f"{r} stop: {error}")
            self.save(f"picker-{role}.json", evidence)
        return failures

    def picker_case(self, role, key, bystander_key, method, outcome, second=None):
        """One portal request, answered. `second` is the second output's
        logical rectangle when the caller is on it (V-PICKER-OUTPUTS)."""
        tag = f"picker-{'outputs-' if second else ''}{role}-{method}-{outcome}"
        head = 1 if second else 0
        token = secrets.token_hex(6)
        case = {"method": method, "outcome": outcome, "token": token, "failures": []}
        fail = case["failures"].append
        before = self.picker_state(role, key)
        quiet = self.picker_state("bystander", bystander_key)["client"]
        parent = before["window"]
        if parent is None or before["scene"]["focused"] != parent["id"]:
            fail("caller not focused before the case")
            return case
        armed = self.app("app-picker-arm", role, key, method, token)
        case["armed"] = armed
        px, py = (int(v) for v in center(parent["rect"]))

        def click(x, y):
            if second:
                self.tablet_click(x, y, stage_extents(before["scene"]))
            else:
                self.qmp.click(x, y)
        click(px, py)

        def dialog():
            state = self.picker_state(role, key)
            if state["client"]["clicks"] != before["client"]["clicks"] + 1:
                return None
            children = [w for w in state["scene"]["windows"]
                        if w.get("parent_window_id") == parent["id"] and w["id"] != parent["id"]]
            if len(children) == 1 and state["scene"]["focused"] == children[0]["id"]:
                return state, children[0]
            return None
        try:
            opened, child = wait_for(dialog, 30, "Nautilus dialog did not map as the focused child of the caller")
        except AppError as error:
            fail(str(error))
            case["failure_state"] = self.picker_state(role, key)
            self.frame(f"{tag}-nodialog.png", head)
            self.qmp.keys("esc")
            return case
        time.sleep(1.5)  # let Nautilus finish its first layout before input
        settled = self.picker_state(role, key)
        child = next((w for w in settled["scene"]["windows"] if w["id"] == child["id"]), child)
        case["dialog"] = child
        self.frame(f"{tag}-dialog.png", head)
        pc, dc = center(parent["rect"]), center(child["rect"])
        case["center_offset"] = [dc[0] - pc[0], dc[1] - pc[1]]
        if abs(dc[0] - pc[0]) > 2:
            fail(f"dialog not horizontally centred on its parent: offset {case['center_offset']}")
        if second:
            if not contains(second, child["rect"]):
                fail(f"dialog {child['rect']} is not on the second output {second} with its caller")
            order = settled["scene"]["stacking"] or []
            if not {child["id"], parent["id"]} <= set(order) or order.index(child["id"]) < order.index(parent["id"]):
                fail(f"dialog {child['id']} is not stacked above its caller {parent['id']}: {order}")
        point = exposed_point(parent["rect"], child["rect"], screen=second or (0, 0, *TOPLEVEL))
        case["exposed_parent_point"] = point
        if point is not None:
            click(*point)
            time.sleep(1)
            blocked = self.picker_state(role, key)
            if blocked["client"]["clicks"] != opened["client"]["clicks"]:
                fail("click on the exposed parent reached the caller under its modal dialog")
            if blocked["scene"]["focused"] != child["id"]:
                fail("click on the exposed parent took focus from the modal dialog")
        if outcome == "cancel":
            self.qmp.keys("esc")
        elif method == "OpenFile":
            # Nautilus type-ahead selects the file in the current (home)
            # folder; Enter then activates Select.
            type_path(self.qmp, os.path.basename(armed["destination"]))
            time.sleep(1.5)
            self.qmp.keys("ret")
        else:
            self.qmp.keys("ret")

        def responded():
            state = self.picker_state(role, key)
            if len(state["client"]["responses"]) > len(before["client"]["responses"]):
                return state
            return None
        try:
            after = wait_for(responded, 30, "portal Response never reached the caller")
        except AppError as error:
            fail(str(error))
            self.frame(f"{tag}-noresponse.png", head)
            self.qmp.keys("esc")
            return case
        response = after["client"]["responses"][-1]
        case["response"] = response
        name = os.path.basename(armed["destination"])
        if outcome == "cancel":
            if response["response"] != 1 or response["uris"]:
                fail(f"cancel answered {response['response']} with {response['uris']}")
        else:
            if response["response"] != 0 or len(response["uris"]) != 1 or not response["uris"][0].endswith("/" + name):
                fail(f"accept answered {response['response']} with {response['uris']}")
            if method == "SaveFile":
                written = self.app("app-picker-file", role, key, token)
                case["saved"] = written
                if not written["exists"] or written["content"] != f"tuna-vm-picker {key} {token}\n":
                    fail("the granted SaveFile destination was not written by the caller")

        def restored():
            state = self.picker_state(role, key)
            if (state["scene"]["focused"] == parent["id"]
                    and all(w["id"] != child["id"] for w in state["scene"]["windows"])):
                return state
            return None
        try:
            back = wait_for(restored, 15, "focus did not return to the caller after the dialog closed")
        except AppError as error:
            fail(str(error))
            return case
        self.qmp.keys("a")
        click(px, py)
        time.sleep(1)
        final = self.picker_state(role, key)
        quiet_after = self.picker_state("bystander", bystander_key)["client"]
        case["keys"] = [back["client"]["keys"], final["client"]["keys"]]
        case["clicks"] = [back["client"]["clicks"], final["client"]["clicks"]]
        if final["client"]["keys"] != back["client"]["keys"] + 1 or final["client"]["clicks"] != back["client"]["clicks"] + 1:
            fail("keyboard/pointer input did not reach the caller after the dialog closed")
        if (quiet_after["clicks"], quiet_after["keys"]) != (quiet["clicks"], quiet["keys"]):
            fail("the unrelated bystander received input during the case")
        if final["client"]["errors"]:
            fail(f"caller errors: {final['client']['errors']}")
        return case

    # ---- V-PICKER-OUTPUTS ----------------------------------------------
    def plug_second(self, evidence):
        """A hotplugged second output at 125% beside the 100% primary one, for
        the session only: (scene, the second output's logical rectangle)."""
        self.set_head(1, *PICKER_SECOND, x=TOPLEVEL[0], y=0)
        display = evidence["display"] = wait_for(
            lambda: (d := self.app("app-display")) and len(d["monitors"]) == 2 and d,
            45, "the second virtio-gpu output did not plug", interval=1)
        # Virtual-1 is the console's scanout 0, never the hotplugged one.
        first, other = sorted(display["monitors"], key=lambda m: m["preferred"] != list(TOPLEVEL))
        modes = [pick_exact_mode(first, *TOPLEVEL), pick_exact_mode(other, *PICKER_SECOND)]
        if None in modes:
            raise AppError(f"no {TOPLEVEL} and {PICKER_SECOND} modes: {display['monitors']}")
        applied = self.app("app-apply-monitors", str(display["serial"]), "1", json.dumps([
            [0, 0, 1.0, 0, True, [[first["connector"], modes[0]["id"]]]],
            [TOPLEVEL[0], 0, PICKER_SCALE, 0, False, [[other["connector"], modes[1]["id"]]]]]))
        if not applied.get("ok"):
            raise AppError(f"100% beside {PICKER_SCALE:.0%} was refused: {applied}")
        second = [TOPLEVEL[0], 0, *(round(v / PICKER_SCALE) for v in PICKER_SECOND)]
        expected = {first["connector"]: [0, 0, *TOPLEVEL], other["connector"]: second}
        scene = wait_for(lambda: (v := self.app("app-scene")) and output_rects(v) == expected and v,
                         10, f"the outputs did not settle to {expected}")
        return scene, second

    def run_picker_outputs(self):
        """V-PICKER's cases with the caller on a hotplugged second output at
        125% beside the 100% primary one."""
        failures, evidence = [], {}
        try:
            scene, second = self.plug_second(evidence)
            evidence["outputs"] = output_rects(scene)
            for role in ("x11", "wayland"):
                evidence[role] = {"cases": []}
                try:
                    self.picker_outputs_role(role, second, stage_extents(scene), evidence[role], failures)
                except AppError as error:
                    failures.append(f"{role}: {error}")
        except (RuntimeError, KeyError, TypeError, ValueError, OSError) as error:
            failures.append(f"{type(error).__name__}: {error}")
        finally:
            try:
                self.set_head(1, 0, 0)
                wait_for(lambda: len(self.app("app-display")["monitors"]) == 1, 20,
                         "cleanup: the second head did not unplug", interval=1)
            except AppError as error:
                failures.append(str(error))
            self.save("picker-outputs.json", evidence)
        return failures

    def picker_outputs_role(self, role, second, stage, evidence, failures):
        """Every case for one caller. A new window opens on the pointer's
        output, so the bystander stays on the primary one."""
        started = []
        try:
            for name, point in (("bystander", center((0, 0, *TOPLEVEL))), (role, center(second))):
                self.tablet_move(*point, stage)
                key = secrets.token_hex(8)
                started.append((name, key))
                self.app("app-picker-start", name, key, timeout=90)
            (_, bystander_key), (_, key) = started

            def settled():
                evidence["caller"] = value = self.picker_state(role, key)
                evidence["problems"] = problems = []
                window, client = value["window"] or {}, value["client"]
                rect = window.get("rect")
                if rect is None or not contains(second, rect):
                    detail = f"allocation {client.get('allocation')}, scale {client.get('scale')}"
                    if role == "x11":
                        detail += (f", x11_framed {window.get('x11_framed')}, "
                                   f"x11_frame_extents {window.get('x11_frame_extents')}")
                    problems.append(f"caller is at {rect}, not on the second output {second} ({detail})")
                if role == "wayland":
                    problems.extend(scale_problems(value["client"], PICKER_SCALE))
                return not problems
            try:
                wait_for(settled, 10, "not settled")
            except AppError:
                failures.extend(f"{role}: {p}" for p in evidence["problems"])
                return
            for method, outcome in PICKER_CASES:
                case = self.picker_case(role, key, bystander_key, method, outcome, second)
                evidence["cases"].append(case)
                failures.extend(f"{role} {method} {outcome}: {f}" for f in case["failures"])
        finally:
            for name, key in reversed(started):
                try:
                    self.app("app-picker-stop", name, key)
                except AppError as error:
                    failures.append(f"{name} stop: {error}")

    # ---- V-PICKER-LOCKED -----------------------------------------------
    def run_picker_locked(self, role, method):
        """A modal Nautilus dialog across a session lock: while locked, real
        input reaches neither the caller nor changes the dialog's parentage,
        the screen shows nothing of the caller and a real Alt+Print saves no
        picture; after the owner's `loginctl unlock-session` the dialog is still the
        focused modal child, cancels with a real Escape and input returns."""
        failures = []
        bystander_key, caller_key = secrets.token_hex(8), secrets.token_hex(8)
        self.app("app-picker-start", "bystander", bystander_key, timeout=90)
        caller = self.app("app-picker-start", role, caller_key, timeout=90)
        evidence = {"role": role, "method": method, "caller_start": caller}
        locked = False
        try:
            fail = failures.append
            token = secrets.token_hex(6)
            before = self.picker_state(role, caller_key)
            parent = before["window"]
            self.app("app-picker-arm", role, caller_key, method, token)
            px, py = (int(v) for v in center(parent["rect"]))
            self.qmp.click(px, py)

            def dialog():
                state = self.picker_state(role, caller_key)
                children = [w for w in state["scene"]["windows"] if w.get("parent_window_id") == parent["id"]]
                if len(children) == 1 and state["scene"]["focused"] == children[0]["id"]:
                    return state, children[0]
                return None
            opened, child = wait_for(dialog, 30, f"{role}: Nautilus dialog did not map as the focused child")
            time.sleep(1.5)
            evidence["opened"] = opened

            def shown(stage):
                image = read_ppm(self.head_frame(0, f"picker-locked-{role}-{method}-{stage}.ppm"))
                evidence[f"caller_pixels_{stage}"] = count = caller_pixels(image, parent["rect"])
                return count
            # The control: the caller's colour shows around its dialog.
            if not shown("open"):
                fail(f"{role}: the caller's colour is not on screen before the lock")
            pictures = evidence["pictures"] = self.app("app-screenshots-list")["names"]
            self.app("lock-session")
            locked = True
            wait_for(lambda: self.picker_state(role, caller_key)["scene"]["locked"], 15,
                     f"{role}: session never locked")
            time.sleep(1)
            during = self.picker_state(role, caller_key)
            evidence["locked_state"] = during
            leaked = shown("locked")
            if leaked:
                fail(f"{role}: the locked screen shows the caller at {leaked} sampled points")
            # Real input on the exposed parent and the keyboard, while locked.
            point = exposed_point(parent["rect"], child["rect"])
            self.qmp.click(*(point or (px, py)))
            self.qmp.keys("a")
            time.sleep(1)
            after_input = self.picker_state(role, caller_key)
            evidence["locked_input_state"] = after_input
            if (after_input["client"]["clicks"], after_input["client"]["keys"]) != (
                    opened["client"]["clicks"], opened["client"]["keys"]):
                fail(f"{role}: real input reached the caller while the session was locked")
            if len(after_input["client"]["responses"]) != len(before["client"]["responses"]):
                fail(f"{role}: the picker answered while the session was locked")
            self.print_window()
            time.sleep(2)
            taken = evidence["locked_pictures"] = self.app("app-screenshots-list")["names"]
            if taken != pictures:
                fail(f"{role}: Alt+Print saved {sorted(set(taken) - set(pictures))} while the session was locked")
            self.app("unlock-session")
            locked = False
            wait_for(lambda: not self.picker_state(role, caller_key)["scene"]["locked"], 15,
                     f"{role}: session never unlocked")

            def still_modal():
                state = self.picker_state(role, caller_key)
                kids = [w for w in state["scene"]["windows"] if w.get("parent_window_id") == parent["id"]]
                if len(kids) == 1 and kids[0]["id"] == child["id"] and state["scene"]["focused"] == child["id"]:
                    return state
                return None
            wait_for(still_modal, 15, f"{role}: the dialog is not the focused modal child after unlock")
            self.frame(f"picker-locked-{role}-{method}-unlocked.png")
            self.qmp.keys("esc")

            def answered():
                state = self.picker_state(role, caller_key)
                if (len(state["client"]["responses"]) > len(before["client"]["responses"])
                        and state["scene"]["focused"] == parent["id"]):
                    return state
                return None
            done = wait_for(answered, 30, f"{role}: no Response and focus return after unlock")
            response = done["client"]["responses"][-1]
            if response["response"] != 1 or response["uris"]:
                fail(f"{role}: cancel after unlock answered {response['response']} with {response['uris']}")
            self.qmp.keys("a")
            self.qmp.click(px, py)
            time.sleep(1)
            final = self.picker_state(role, caller_key)
            if (final["client"]["keys"] != done["client"]["keys"] + 1
                    or final["client"]["clicks"] != done["client"]["clicks"] + 1):
                fail(f"{role}: input did not reach the caller after unlock and cancel")
            if final["client"]["errors"]:
                fail(f"{role}: caller errors: {final['client']['errors']}")
        except (RuntimeError, KeyError, TypeError, ValueError, OSError) as error:
            failures.append(f"{type(error).__name__}: {error}")
        finally:
            if locked:
                try:
                    self.app("unlock-session")
                except AppError as error:
                    failures.append(f"{role} unlock cleanup: {error}")
            for r, key in ((role, caller_key), ("bystander", bystander_key)):
                try:
                    self.app("app-picker-stop", r, key)
                except AppError as error:
                    failures.append(f"{r} stop: {error}")
            self.save(f"picker-locked-{role}-{method}.json", evidence)
        return failures

    # ---- V-PICKER-FLATPAK ------------------------------------------------
    def run_picker_flatpak(self):
        """The four Nautilus outcomes for a Flatpak caller with no filesystem
        permission: what the document portal grants it, and what it does not."""
        failures, evidence = [], {"cases": []}
        try:
            evidence["install"] = self.app("app-documents-install", timeout=400)
            for method, outcome in PICKER_CASES:
                case = {"method": method, "outcome": outcome, "failures": []}
                evidence["cases"].append(case)
                key = secrets.token_hex(8)
                try:
                    self.picker_flatpak_case(case, key)
                except (RuntimeError, KeyError, TypeError, ValueError, OSError) as error:
                    case["failures"].append(str(error) if isinstance(error, AppError)
                                            else f"{type(error).__name__}: {error}")
                    self.frame(f"picker-flatpak-{method}-{outcome}-failure.png")
                    self.qmp.keys("esc")  # leave no dialog for the next case
                finally:
                    try:
                        self.app("app-documents-stop", key)
                    except AppError as error:
                        case["failures"].append(f"stop: {error}")
                failures.extend(f"{method} {outcome}: {f}" for f in case["failures"])
        except (RuntimeError, OSError) as error:
            failures.append(str(error))
        finally:
            self.save("picker-flatpak.json", evidence)
        return failures

    def picker_flatpak_case(self, case, key):
        method, outcome, fail = case["method"], case["outcome"], case["failures"].append

        def check(problem):
            if problem:
                fail(problem)

        def state():
            case["state"] = value = self.app("app-documents-state", key)
            refused = [e for e in value["events"] if e["event"] == "refused"]
            if refused:
                raise AppError(f"the caller was refused: {refused}")
            return value

        def reported(value, name):
            return next((e for e in value["events"] if e["event"] == name), None)

        def ready():
            value = state()
            window = value["window"]
            return value if (reported(value, "ready") and window
                             and value["scene"]["focused"] == window["id"]) else None
        started = case["started"] = self.app("app-documents-start", key, method)
        caller = wait_for(ready, 60, "the Flatpak caller did not map, export its window and take focus")
        parent = caller["window"]
        if not caller["sandboxed"]:
            fail("the caller does not run in a Flatpak sandbox")
        for what in ("target", "sibling"):
            check(unread_problem(caller["events"], "before", what))
        before = case["before"] = self.app("app-documents-result", key)
        self.app("app-documents-request", key)

        def dialog():
            scene = state()["scene"]
            children = [w for w in scene["windows"] if w.get("parent_window_id") == parent["id"]]
            return children[0] if len(children) == 1 and scene["focused"] == children[0]["id"] else None
        wait_for(dialog, 30, "Nautilus dialog did not map as the focused child of the Flatpak caller")
        time.sleep(1.5)  # let Nautilus finish its first layout before input
        child = case["dialog"] = dialog()
        if child is None:
            raise AppError("Nautilus dialog did not stay the focused child of the Flatpak caller")
        self.frame(f"picker-flatpak-{method}-{outcome}-dialog.png")
        offset = center(child["rect"])[0] - center(parent["rect"])[0]
        if abs(offset) > 2:
            fail(f"dialog not horizontally centred on its parent: offset {offset}")
        name = os.path.basename(started["target"])
        if outcome == "accept" and method == "OpenFile":
            type_path(self.qmp, name)  # type-ahead, as in V-PICKER
            time.sleep(1.5)
        self.qmp.keys("ret" if outcome == "accept" else "esc")

        def answered():
            value = state()
            return value["events"] if reported(value, "done") else None
        events = wait_for(answered, 30, "portal Response never reached the Flatpak caller")
        response = next(e for e in events if e["event"] == "response")
        after = case["after"] = self.app("app-documents-result", key)
        problem = response_problem(outcome, response, after["mount"], name)
        check(problem)
        if outcome == "cancel":
            new = sorted(set(after["documents"]) - set(before["documents"]))
            if new:
                fail(f"cancel granted documents {new}")
            if method == "SaveFile" and after["file"]["exists"]:
                fail("cancel created the destination")
        elif not problem:
            doc = document_id(response["uris"][0], after["mount"], name)
            for grant in grant_problems(method, doc, after["file"]["path"], after["documents"], before["documents"]):
                fail(grant)
            if method == "OpenFile":
                granted = probes(events, "after", "granted")
                if [row["content"] for row in granted] != [started["content"]]:
                    fail(f"the app did not read the file's exact content through its grant: {granted}")
                for what in ("sibling", "sibling-mount"):
                    check(unread_problem(events, "after", what))
            elif after["file"]["content"] != started["content"]:
                fail(f"the app's text is not at the chosen host path: {after['file']}, "
                     f"written {[e for e in events if e['event'] == 'written']}")

        def restored():
            scene = state()["scene"]
            return scene["focused"] == parent["id"] and all(w["id"] != child["id"] for w in scene["windows"])
        wait_for(restored, 15, "focus did not return to the Flatpak caller after the dialog closed")

    # ---- V-PICKER-TEARDOWN -----------------------------------------------
    def run_picker_teardown(self):
        """Nautilus, then its caller, killed while a file chooser is open."""
        cases = [{"role": role, "case": case, "result": "unmeasured", "reason": "never reached"}
                 for role in TEARDOWN_ROLES for case in TEARDOWN_CASES]
        evidence = {"cases": cases, **{role: {} for role in TEARDOWN_ROLES}}
        failures = []
        try:
            for role in TEARDOWN_ROLES:
                rows = [row for row in cases if row["role"] == role]
                failures.extend(f"{role} {problem}" for problem in self.teardown_role(role, rows, evidence[role]))
        finally:
            self.save("picker-teardown.json", evidence)
        return teardown_problems(cases) + failures

    def teardown_role(self, role, rows, evidence):
        """One caller role's cases, each building on the one before it, so a
        failure leaves the rest unmeasured. Returns cleanup failures."""
        started, existing, stage = {}, None, "start"
        steps = {"provider-exit": self.teardown_provider_exit, "provider-restart": self.teardown_provider_restart,
                 "caller-exit": self.teardown_caller_exit, "new-caller": self.teardown_new_caller}
        try:
            existing = {w["id"] for w in self.app("app-scene")["windows"]}
            for name in ("bystander", role):
                self.teardown_start(name, started)
            for row in rows:
                stage = row["case"]
                evidence[stage] = {}
                steps[stage](role, started, evidence, evidence[stage])
                row.update(result="passed", reason=None)
        except (RuntimeError, KeyError, TypeError, ValueError, OSError) as error:
            reason = str(error) if isinstance(error, AppError) else f"{type(error).__name__}: {error}"
            for row in rows:
                if row["case"] == stage:
                    row.update(result="failed", reason=reason)
                elif row["result"] == "unmeasured":
                    row["reason"] = f"not reached: {stage} failed" + (f" ({reason})" if stage == "start" else "")
            try:
                self.frame(f"picker-teardown-{role}-{stage}-failure.png")
            except (RuntimeError, OSError) as failed:
                evidence["frame_error"] = str(failed)
        return self.teardown_cleanup(started, existing)

    def teardown_cleanup(self, started, existing):
        """Leave no dialog, caller or bystander for the next gate. A caller a
        case killed is no longer in `started`; one that is must still run."""
        failures = []
        for name, key in reversed(list(started.items())):
            try:
                self.app("app-picker-stop", name, key)
            except AppError as error:
                failures.append(f"{name} stop: {error}")
        if existing is None:
            return failures

        def cleared():
            return {w["id"] for w in self.app("app-scene")["windows"]} <= existing
        try:
            wait_for(cleared, 10, "cleanup: a window was left behind")
        except AppError as error:
            failures.append(str(error))
            try:
                provider = self.app("app-picker-provider")["provider"]
                if provider:
                    self.app("app-picker-provider-kill", str(provider["pid"]), str(provider["start_ticks"]))
                    wait_for(cleared, 10, "cleanup: a window outlived the provider too")
            except AppError as again:
                failures.append(str(again))
        return failures

    def teardown_start(self, name, started):
        started[name] = key = secrets.token_hex(8)
        self.app("app-picker-start", name, key, timeout=90)
        # GTK publishes its allocation on its next 50 ms tick after map.
        wait_for(lambda: self.picker_state(name, key)["client"]["allocation"] != [0, 0], 10,
                 f"{name} never allocated")

    def teardown_open(self, role, started, detail):
        """Open OpenFile with a real click; its dialog is the caller's one
        focused child."""
        before = self.picker_state(role, started[role])
        parent = before["window"]
        if parent is None or before["scene"]["focused"] != parent["id"]:
            raise AppError("the caller is not focused before the request")
        quiet = self.picker_state("bystander", started["bystander"])["client"]
        self.app("app-picker-arm", role, started[role], "OpenFile", secrets.token_hex(6))
        self.qmp.click(*(int(v) for v in center(parent["rect"])))

        def dialog():
            scene = self.picker_state(role, started[role])["scene"]
            children = [w for w in scene["windows"] if w.get("parent_window_id") == parent["id"]]
            return children[0] if len(children) == 1 and scene["focused"] == children[0]["id"] else None
        wait_for(dialog, 30, "the Nautilus dialog did not map as the focused child of the caller")
        time.sleep(1.5)  # let Nautilus finish its first layout before input
        child = detail["dialog"] = dialog()
        if child is None:
            raise AppError("the Nautilus dialog did not stay the focused child of the caller")
        return {"parent": parent, "child": child["id"], "quiet": quiet,
                "answered": len(before["client"]["responses"])}

    @staticmethod
    def teardown_settle(read, scene_of, problems_of, detail):
        """Read until nothing is wrong, for 15 s at most; at no time may focus
        name a window that is gone."""
        start, dead = time.monotonic(), []
        while True:
            value = read()
            focused = dead_focus(scene_of(value))
            if focused is not None and focused not in dead:
                dead.append(focused)
            problems = problems_of(value)
            detail["settled_seconds"] = round(time.monotonic() - start, 2)
            if not problems or detail["settled_seconds"] >= 15:
                break
            time.sleep(0.2)
        problems = problems + [f"focus was on window {ident}, which no longer exists" for ident in dead]
        if problems:
            detail["unsettled"] = value
            raise AppError("; ".join(problems))
        return value

    def teardown_closed(self, role, started, opened, detail, code=None):
        """The picker ended: the caller has its one answer, focus, and input."""
        parent, child, answered = opened["parent"], opened["child"], opened["answered"]

        def problems_of(state):
            detail["responses"] = [{key: row[key] for key in ("response", "uris")}
                                   for row in state["client"]["responses"][answered:]]
            return closed_picker_problems(state, parent["id"], child, answered, code)
        back = self.teardown_settle(lambda: self.picker_state(role, started[role]), lambda state: state["scene"],
                                    problems_of, detail)
        self.qmp.keys("a")
        self.qmp.click(*(int(v) for v in center(parent["rect"])))
        time.sleep(1)
        final = self.picker_state(role, started[role])
        quiet = self.picker_state("bystander", started["bystander"])["client"]
        problems = delivery_problems(back["client"], final["client"], "the caller")
        # Again: a second Response may have come late.
        problems += problems_of(final)
        if any(quiet[name] != opened["quiet"][name] for name in ("keys", "clicks")):
            problems.append("the unrelated bystander received input")
        if final["client"]["errors"]:
            problems.append(f"caller errors: {final['client']['errors']}")
        if problems:
            raise AppError("; ".join(problems))

    def teardown_provider_exit(self, role, started, evidence, detail):
        opened = self.teardown_open(role, started, detail)
        report = self.app("app-picker-provider")
        before = evidence["provider_before"] = report["provider"]
        evidence["compositor_before"] = report["compositor"]
        problems = provider_problems(before)
        if problems:
            raise AppError("; ".join(problems))
        self.app("app-picker-provider-kill", str(before["pid"]), str(before["start_ticks"]))
        self.teardown_closed(role, started, opened, detail)

    def teardown_provider_restart(self, role, started, evidence, detail):
        opened = self.teardown_open(role, started, detail)
        after = evidence["provider_after"] = self.app("app-picker-provider")["provider"]
        problems = restarted_provider_problems(evidence["provider_before"], after)
        if problems:
            raise AppError("; ".join(problems))
        self.qmp.keys("esc")
        self.teardown_closed(role, started, opened, detail, code=1)

    def teardown_caller_exit(self, role, started, evidence, detail):
        opened = self.teardown_open(role, started, detail)
        gone = {opened["parent"]["id"], opened["child"]}
        self.app("app-picker-kill", role, started[role])
        del started[role]

        def problems_of(scene):
            left = sorted(gone & {w["id"] for w in scene["windows"]})
            return [f"windows {left} of the killed caller are still mapped"] if left else []
        self.teardown_settle(lambda: self.app("app-scene"), lambda scene: scene, problems_of, detail)

        def bystander():
            return self.picker_state("bystander", started["bystander"])
        base = bystander()
        window = base["window"]
        if window is None:
            raise AppError("the bystander's window is gone")
        point = [int(v) for v in center(window["rect"])]
        self.qmp.click(*point)

        def focused():
            state = bystander()
            return (state if state["client"]["clicks"] == base["client"]["clicks"] + 1
                    and state["scene"]["focused"] == window["id"] else None)
        before = wait_for(focused, 10, "a click did not focus the bystander after the caller exited")
        self.qmp.keys("a")
        self.qmp.click(*point)
        time.sleep(1)
        after = bystander()
        problems = delivery_problems(before["client"], after["client"], "the bystander")
        if dead_focus(after["scene"]) is not None:
            problems.append(f"focus is on window {after['scene']['focused']}, which no longer exists")
        report = self.app("app-picker-provider")
        evidence["provider_after_caller_exit"] = report["provider"]
        old, new = evidence["compositor_before"], report["compositor"]
        evidence["compositor_after"] = new
        if not old or not new or not same_process(old, new):
            problems.append(f"the session's compositor is not the same process: {old}, then {new}")
        if problems:
            raise AppError("; ".join(problems))

    def teardown_new_caller(self, role, started, evidence, detail):
        self.teardown_start(role, started)
        opened = self.teardown_open(role, started, detail)
        evidence["provider_new_caller"] = self.app("app-picker-provider")["provider"]
        self.qmp.keys("esc")
        self.teardown_closed(role, started, opened, detail, code=1)

    # ---- V-SERVICE-BOUNDARY ---------------------------------------------
    def run_service_boundary(self):
        """The untrusted caller's cases unlocked, then its denial controls
        again inside a real session lock; returns (problems, report)."""
        report, locked, failures = {}, {}, []
        lock_requested = False

        def is_locked():
            return self.app("app-scene").get("locked")
        try:
            report = self.app("app-service-boundary", timeout=120)
            self.save("service-boundary.json", report)
            lock_requested = True
            self.app("lock-session")
            locked["locked_before"] = wait_for(lambda: is_locked() is True, 15, "session never locked")
            locked["report"] = self.app("app-service-boundary-locked", timeout=120)
            locked["locked_after"] = is_locked() is True
        except AppError as error:
            failures.append(str(error))
        finally:
            if lock_requested:
                try:
                    self.app("unlock-session")
                    wait_for(lambda: is_locked() is False, 15, "session never unlocked")
                except AppError as error:
                    failures.append(f"unlock cleanup: {error}")
            self.save("service-boundary-locked.json", locked)
        return failures + boundary_problems(report, locked), report

    # ---- V-INTROSPECT ScreenSize ----------------------------------------
    @staticmethod
    def layout_size(layout):
        """Mutter 51 meta_monitor_manager whole-display size: the union of
        logical monitor rectangles (logical layout mode)."""
        boxes = []
        for lm in layout["logical"]:
            if not lm["mode"]:
                continue
            w, h = lm["mode"]
            if lm["transform"] % 2:
                w, h = h, w
            boxes.append((lm["x"], lm["y"], lm["x"] + round(w / lm["scale"]), lm["y"] + round(h / lm["scale"])))
        if not boxes:
            return [0, 0]
        return [max(b[2] for b in boxes) - min(b[0] for b in boxes), max(b[3] for b in boxes) - min(b[1] for b in boxes)]

    def run_screen_size(self, multi):
        """V-INTROSPECT-SCREEN failures; V-MULTI-OUTPUT's go to `multi`."""
        failures = []
        key = secrets.token_hex(8)
        placed = {"key": secrets.token_hex(8)}
        multi_steps = {}
        watch = self.app("app-introspect-start", key)
        initial = watch["initial"]
        steps = {"initial": initial}
        if initial["size"] != self.layout_size(initial["layout"]) or initial["size"] != list(TOPLEVEL):
            failures.append(f"initial ScreenSize {initial['size']} vs layout {self.layout_size(initial['layout'])}")
        seen = 0

        def change(predicate, message):
            nonlocal seen

            def arrived():
                value = self.app("app-introspect-state", key)
                fresh = value["changes"][seen:]
                hit = [c for c in fresh if c.get("layout") and predicate(c)]
                return (value, hit[-1]) if hit else None
            value, record = wait_for(arrived, 45, message, interval=1)
            seen = len(value["changes"])
            return record
        try:
            steps["drm_before"] = self.app("app-drm-state")
            self.app("app-drm-watch")
            self.set_head(1, *SECOND, x=TOPLEVEL[0], y=0)
            plugged = change(lambda c: len(c["layout"]["logical"]) == 2,
                             "no ScreenSize change for the hotplugged second output")
            steps["drm_plugged"] = self.app("app-drm-state")
            steps["hotplug"] = plugged
            self.frame("introspect-hotplug.png")
            placed = self.multi_output_plugged(multi, multi_steps, placed["key"])
            if plugged["size"] != self.layout_size(plugged["layout"]):
                failures.append(f"hotplug ScreenSize {plugged['size']} vs union {self.layout_size(plugged['layout'])}")
            primary = [lm for lm in plugged["layout"]["logical"] if lm["primary"]]
            if plugged["size"] == (primary[0]["mode"] if primary else None):
                failures.append("hotplug ScreenSize is the primary monitor, not the whole display")
            second = next(lm for lm in plugged["layout"]["logical"] if lm["mode"] == list(SECOND))
            connector = second["monitors"][0]
            rotated_value = self.app("app-rotate", connector, 1)
            steps["rotate_applied"] = rotated_value
            rotated = change(lambda c: any(lm["transform"] == 1 for lm in c["layout"]["logical"]),
                             "no ScreenSize change for rotating the second output")
            steps["rotate"] = rotated
            self.frame("introspect-rotated.png")
            if rotated["size"] != self.layout_size(rotated["layout"]) or rotated["size"] == plugged["size"]:
                failures.append(f"rotated ScreenSize {rotated['size']} vs union {self.layout_size(rotated['layout'])}")
            self.set_head(1, 0, 0)
            unplugged = change(lambda c: len(c["layout"]["logical"]) == 1,
                               "no ScreenSize change for unplugging the second output")
            steps["unplug"] = unplugged
            self.multi_output_unplugged(multi, multi_steps, placed)
            if unplugged["size"] != list(TOPLEVEL):
                failures.append(f"unplugged ScreenSize {unplugged['size']}")
            final = self.app("app-introspect-state", key)
            steps["notifications"] = [c["size"] for c in final["changes"]]
            sizes = [initial["size"], *steps["notifications"]]
            repeats = [i for i in range(1, len(sizes)) if sizes[i] == sizes[i - 1]]
            if repeats:
                failures.append(f"PropertiesChanged repeated an unchanged ScreenSize: {sizes}")
            if final["errors"]:
                failures.append(f"watcher errors: {final['errors']}")
        except (AppError, StopIteration, KeyError) as error:
            failures.append(f"{type(error).__name__}: {error}")
            try:
                steps["failure_state"] = self.app("app-introspect-state", key)
            except AppError:
                pass
            # Guest kernel's view: did the virtio-gpu event light the
            # connector and raise a DRM HOTPLUG uevent the compositor missed?
            try:
                steps["drm_failure"] = drm = self.app("app-drm-state")
                lit = sorted(name for name, c in drm["connectors"].items() if c["status"] == "connected")
                failures.append(f"guest DRM: connected {lit}, {drm['hotplug_uevents']} HOTPLUG uevents")
            except (AppError, KeyError, TypeError):
                pass
        finally:
            try:
                self.app("app-introspect-stop", key)
            except AppError as error:
                failures.append(f"watcher stop: {error}")
            try:
                multi_steps["stop"] = self.app("gates-stop", placed["key"])
            except AppError as error:
                multi.append(f"placed window stop: {error}")
            self.save("introspect-screen-size.json", steps)
            self.save("multi-output.json", multi_steps)
        if not multi_steps.get("unplugged"):
            multi.append("the hotplug run never reached the unplugged desktop")
        return failures

    # ---- V-MULTI-OUTPUT -------------------------------------------------
    def outputs_settled(self, key, outputs, extra=lambda value: [], timeout=20,
                        fullscreen=lambda value: False):
        """Poll the compositor's snapshot until the top bar and `extra` hold;
        the last observation and its problems on timeout. `fullscreen` says
        whether a fullscreen window covers the primary output there."""
        deadline = time.monotonic() + timeout
        while True:
            value = self.app("gates-state", key)
            problems = top_bar_problems(value["scene"], outputs, fullscreen(value)) + extra(value)
            if not problems or time.monotonic() > deadline:
                return value, problems
            time.sleep(0.5)

    def multi_output_plugged(self, failures, steps, key):
        """The hotplugged desktop: GNOME's one top bar stays on the primary
        output, and a GTK window fullscreened on the new output fills it."""
        placed = {"key": key}
        try:
            value, problems = self.outputs_settled(key, 2)
            steps["plugged"] = value["scene"]
            failures.extend(f"hotplugged: {p}" for p in problems)
            second = next(o for o in value["scene"]["outputs"] or [] if not o.get("primary"))
            steps["placed_start"] = self.app("gates-start", "placed", key, second["name"], timeout=60)

            def filled(current):
                fixture = current["fixtures"].get("placed") or {}
                window = placed_window(current["scene"], fixture)
                if window is None or window["rect"] != second["rect"] or not fixture.get("fullscreen"):
                    return [f"placed window {window and window['rect']} does not fill {second['name']} {second['rect']}"]
                return []
            value, problems = self.outputs_settled(key, 2, filled)
            steps["placed"] = value
            failures.extend(problems)
            if not problems:
                placed["window"] = placed_window(value["scene"], value["fixtures"]["placed"])["id"]
        except (AppError, StopIteration, KeyError, TypeError) as error:
            failures.append(f"hotplugged: {type(error).__name__}: {error}")
        return placed

    def multi_output_unplugged(self, failures, steps, placed):
        """After the unplug the window that was on the unplugged output
        survives on the remaining one. It stays fullscreen there, as in
        Mutter, so the top bar is hidden while it fills the output; a window
        that left fullscreen leaves the bar shown."""
        def rehomed(current):
            if "window" not in placed:
                return []
            window = placed_window(current["scene"], current["fixtures"].get("placed") or {})
            primary = [o["rect"] for o in current["scene"]["outputs"] or [] if o.get("primary")]
            if window is None or window["id"] != placed["window"] or not current["fixtures"]["placed"]["alive"]:
                return ["the window on the unplugged output did not survive"]
            if not primary or not contains(primary[0], window["rect"]):
                return [f"the window from the unplugged output is at {window['rect']}, off the remaining output"]
            return []
        def covers_primary(current):
            fixture = current["fixtures"].get("placed") or {}
            window = placed_window(current["scene"], fixture)
            primary = [o["rect"] for o in current["scene"]["outputs"] or [] if o.get("primary")]
            return bool(fixture.get("fullscreen") and window and primary and window["rect"] == primary[0])
        try:
            value, problems = self.outputs_settled(placed["key"], 1, rehomed, fullscreen=covers_primary)
            steps["unplugged"] = value
            failures.extend(f"unplugged: {p}" for p in problems)
        except (AppError, KeyError, TypeError) as error:
            failures.append(f"unplugged: {type(error).__name__}: {error}")

    # ---- V-XWAYLAND -----------------------------------------------------
    def run_xwayland(self):
        """The first X11 client starts Xwayland on demand, the session then
        publishes DISPLAY, and the X11 window maps, takes focus and input."""
        failures = []
        key = secrets.token_hex(8)
        steps = {"before": self.app("app-x11-state")}
        before = steps["before"]
        try:
            if before["xwayland"] or before["x11_ready"]:
                failures.append(f"Xwayland ran before any X11 client: {before}")
            if not before["x11_display"]:
                failures.append("the compositor reserved no X11 display")
            # Waits for the X11 window to map and take focus.
            started = steps["started"] = self.app("app-picker-start", "x11", key, timeout=90)
            after = steps["after"] = self.app("app-x11-state")
            if not after["xwayland"] or after["x11_ready"] is not True:
                failures.append(f"no ready Xwayland after the X11 client mapped: {after}")
            if after["env_display"] != before["x11_display"]:
                failures.append(f"session DISPLAY {after['env_display']} is not the reserved {before['x11_display']}")
            window, client = started["window"], started["client"]
            if window.get("x11_window_id") != client["xid"]:
                failures.append(f"the focused window is not the client's X11 window {client['xid']}")
            self.qmp.keys("a")
            self.qmp.click(*(int(v) for v in center(window["rect"])))
            steps["input"] = wait_for(lambda: (lambda s: s if s["client"]["keys"] == client["keys"] + 1
                                               and s["client"]["clicks"] == client["clicks"] + 1 else None)(
                self.picker_state("x11", key)), 10, "a key and a click never reached the X11 client")
        except (AppError, KeyError, TypeError) as error:
            failures.append(f"{type(error).__name__}: {error}")
        finally:
            try:
                self.app("app-picker-stop", "x11", key)
            except AppError as error:
                failures.append(f"x11 client stop: {error}")
            self.save("xwayland.json", steps)
        return failures

    # ---- V-X11-RESIZE, -DIALOG, -CLIPBOARD, -CAPTURE --------------------
    def x11_app(self, role):
        return self.app("app-x11-app-state", role, self.x11_key)

    def x11_focus(self, role):
        """Real Alt+Tab between the two apps; returns the focused app's state."""
        def focused():
            value = self.x11_app(role)
            return value if value["window"] and value["scene"]["focused"] == value["window"]["id"] else None
        value = focused()
        if value is None:
            self.qmp.keys("alt", "tab")
            value = wait_for(focused, 10, f"Alt+Tab did not focus the {role} app")
        return value

    def x11_resize(self, steps):
        """Super and a middle-button drag from the lower right third, as
        Mutter's window.c resizes from the pressed third."""
        before = steps["before"] = self.x11_focus("x11")
        x, y, w, h = before["window"]["rect"]
        start = (x + w - 30, y + h - 30)
        self.super_drag(start, (start[0] + RESIZE[0], start[1] + RESIZE[1]), stage_extents(before["scene"]),
                        button="middle")

        def resized():
            steps["after"] = value = self.x11_app("x11")
            return value if value["window"] and not x11_resize_problems(before, value) else None
        try:
            value = wait_for(resized, 10, "not resized")
        except AppError:
            return x11_resize_problems(before, steps["after"])
        # The X11 client painted the area it grew by.
        x, y, w, h = value["window"]["rect"]
        point = (x + w - 10, y + h - 10)

        def painted():
            steps["pixel"] = ppm_pixel(*read_ppm(self.head_frame(0, "x11-resize-head0.ppm")), *point)
            return is_marker_rgb(steps["pixel"])
        try:
            wait_for(painted, 5, "not painted")
        except AppError:
            return [f"the resized window's new corner {point} is {steps['pixel']}, not the client's magenta"]
        return []

    def x11_dialog(self, steps):
        try:
            return self.x11_dialog_checks(steps)
        finally:
            # A failed check must not leave the dialog over the next gates.
            if self.x11_app("x11")["client"]["dialog"] is not None:
                self.qmp.keys("esc")

    def x11_dialog_checks(self, steps):
        parent = steps["parent"] = self.x11_focus("x11")
        self.qmp.keys("d")

        def opened():
            steps["opened"] = value = self.x11_app("x11")
            return value if not x11_dialog_problems(value) else None
        try:
            value = wait_for(opened, 10, "no dialog")
        except AppError:
            return x11_dialog_problems(steps["opened"])
        self.frame("x11-dialog.png")
        self.qmp.keys("x")
        steps["typed"] = wait_for(
            lambda: (lambda v: v if (v["client"]["dialog"] or {}).get("keys") == 1 else None)(self.x11_app("x11")),
            10, "a real key never reached the X11 dialog")
        problems = []
        if steps["typed"]["client"]["keys"] != value["client"]["keys"]:
            problems.append("the key typed at the dialog reached its parent")
        self.qmp.keys("esc")
        wait_for(lambda: (lambda v: v["client"]["dialog"] is None and v["window"]
                          and v["scene"]["focused"] == parent["window"]["id"]
                          and x11_dialog_window(v, value["client"]["dialog"]["xid"]) is None)(self.x11_app("x11")),
                 10, "closing the X11 dialog did not return focus to its parent")
        return problems

    def x11_clipboard(self, steps):
        """Real keys copy in one app and paste in the other, both ways."""
        problems = []
        for source, target in (("x11", "wayland"), ("wayland", "x11")):
            copied = self.x11_focus(source)["client"]["copied"]
            self.qmp.keys("c")
            text = wait_for(lambda: (lambda c: c if c != copied else None)(self.x11_app(source)["client"]["copied"]),
                            10, f"a real key never reached the {source} app")
            pastes = len(self.x11_focus(target)["client"]["pasted"])
            self.qmp.keys("v")
            pasted = wait_for(lambda: self.x11_app(target)["client"]["pasted"][pastes:], 15,
                              f"the {target} app's paste of the {source} app's copy never finished")
            steps[f"{source}-to-{target}"] = {"copied": text, "pasted": pasted}
            if pasted != [text]:
                problems.append(f"the {target} app pasted {pasted}, not the {source} app's {text!r}")
        return problems

    def print_window(self):
        """Real Alt+Print. Print goes up well before Alt: with SysRq enabled
        the kernel holds Alt+Print back and replays it on Print's release
        while Alt is down."""
        self.key("alt", True)
        try:
            self.key("print", True)
            self.key("print", False)
            time.sleep(0.3)
        finally:
            self.key("alt", False)

    def x11_capture(self, steps):
        """Real Alt+Print (screenshot-window) saves the X11 window alone."""
        size = self.x11_focus("x11")["window"]["rect"][2:]
        before = set(self.app("app-screenshots-list")["names"])
        self.print_window()
        names = wait_for(lambda: sorted(set(self.app("app-screenshots-list")["names"]) - before), 15,
                         "Alt+Print saved no window screenshot")
        time.sleep(1)  # the file is named before its last byte is written
        steps["size"], steps["names"] = size, names
        steps["picture"] = picture = self.app("app-screenshots-take", names[0])
        problems = [f"Alt+Print saved {len(names)} pictures"] if len(names) != 1 else []
        if picture["size"] != size:
            problems.append(f"the picture is {picture['size']}, not the X11 window's {size}")
        if not all(is_marker_rgb(pixel) for pixel in picture["pixels"]):
            problems.append(f"the picture does not show the X11 window alone: {picture['pixels']}")
        return problems

    def run_x11_apps(self):
        """The four gates on one X11 and one Wayland app; {gate: failures}."""
        self.x11_key = secrets.token_hex(8)
        gates = (("V-X11-RESIZE", self.x11_resize), ("V-X11-DIALOG", self.x11_dialog),
                 ("V-X11-CLIPBOARD", self.x11_clipboard), ("V-X11-CAPTURE", self.x11_capture))
        failures = {gate: [] for gate, _ in gates}
        evidence, started = {}, []
        try:
            for role in ("wayland", "x11"):
                started.append(role)
                evidence[f"{role}_start"] = self.app("app-x11-app-start", role, self.x11_key, timeout=60)
            if evidence["x11_start"]["window"].get("x11_window_id") is None:
                raise AppError("the GDK_BACKEND=x11 app is no X11 window")
        except (AppError, KeyError, TypeError) as error:
            failures = {gate: [f"not reached: {error}"] for gate in failures}
        else:
            for gate, check in gates:
                steps = evidence[gate] = {}
                try:
                    failures[gate].extend(check(steps))
                except (AppError, KeyError, TypeError, ValueError, OSError, RuntimeError) as error:
                    failures[gate].append(f"{type(error).__name__}: {error}")
                    self.frame(f"{gate.lower()}-failure.png")
        finally:
            for role in started:
                try:
                    self.app("app-x11-app-stop", role, self.x11_key)
                except AppError as error:
                    # The next gates start from the desktop without them.
                    failures["V-X11-CAPTURE"].append(f"{role} app stop: {error}")
            self.save("x11-apps.json", evidence)
        return failures

    # ---- V-INTROSPECT sandbox identity --------------------------------
    def run_sandbox(self):
        failures = []
        app = "org.tuna.VmSandbox"
        steps = {}
        try:
            steps["install"] = self.app("app-flatpak-install", timeout=400)
            steps["baseline"] = self.app("app-background")
            if app in steps["baseline"]["apps"]:
                failures.append("sandbox app already reported before launch")
            steps["forged_launch"] = self.app("app-flatpak-forged")
            wait_for(lambda: any(not c["flatpak_info"] for c in self.app("app-flatpak-processes")["clients"]),
                     20, "forged unsandboxed client did not start")
            time.sleep(3)
            steps["forged"] = self.app("app-background")
            steps["forged_scene"] = self.app("app-scene")
            if not any(w.get("app_id") == app for w in steps["forged_scene"]["windows"]):
                failures.append("forged client claiming the app ID never mapped")
            if app in steps["forged"]["apps"]:
                failures.append("Background.GetAppState trusted a forged, unsandboxed app ID")
            steps["sandboxed_launch"] = self.app("app-flatpak-sandboxed")
            wait_for(lambda: any(c["flatpak_info"] for c in self.app("app-flatpak-processes")["clients"]),
                     60, "Flatpak-sandboxed client did not start")
            steps["sandboxed"] = wait_for(lambda: (lambda v: v if app in v["apps"] else None)(self.app("app-background")),
                                          30, "Background.GetAppState never reported the sandboxed app")
            if steps["sandboxed"]["apps"][app] not in (1, 2):
                failures.append(f"sandboxed app state {steps['sandboxed']['apps'][app]} is not running/active")
            steps["stop"] = self.app("app-flatpak-stop")
            steps["stopped"] = wait_for(lambda: (lambda v: v if app not in v["apps"] else None)(self.app("app-background")),
                                        30, "sandboxed app still reported after it exited")
        except AppError as error:
            failures.append(str(error))
        finally:
            try:
                self.app("app-flatpak-stop")
            except AppError:
                pass
            self.save("introspect-sandbox.json", steps)
        return failures

    # ---- V-INTROSPECT transient-only apps and refused callers ----------
    def run_transient(self):
        """An app whose only window is a dialog on another app's window is not
        running for the portal; run_sandbox has installed that app. Introspect
        refuses an ordinary caller always and the portal while locked."""
        app, host = "org.tuna.VmSandbox", "org.tuna.VmSandboxHost"
        failures, steps = [], {}
        lock_requested = False

        def apps_are(expected, message, timeout=30):
            """Exactly these of the two apps, as Background.GetAppState has them."""
            return wait_for(lambda: (lambda v: v if {app, host} & set(v["apps"]) == expected else None)(
                self.app("app-background")), timeout, message)

        def child():
            scene = self.app("app-scene")
            parents = {w["id"] for w in scene["windows"] if w.get("app_id") == host}
            return scene if any(w.get("app_id") == app and w.get("parent_window_id") in parents
                                for w in scene["windows"]) else None

        def is_locked():
            return self.app("app-scene").get("locked")

        def refusals(where):
            answer = steps[f"{where}_refusals"] = self.app("app-introspect-refusals", timeout=150)
            failures.extend(refusal_problems(where, answer))
        try:
            steps["install"] = self.app("app-flatpak-host-install", timeout=400)
            self.app("app-flatpak-host")
            steps["handle"] = wait_for(lambda: self.app("app-flatpak-host-handle")["handle"], 60,
                                       "the parent app never exported its window")
            steps["parent_only"] = apps_are({host}, "Background.GetAppState never reported the parent app alone")
            self.app("app-flatpak-dialog", steps["handle"])
            steps["dialog_scene"] = wait_for(child, 60, "the dialog never mapped as a child of the parent app's window")
            time.sleep(3)  # a wrong listing would arrive with the map
            steps["transient_only"] = self.app("app-background")
            if app in steps["transient_only"]["apps"]:
                failures.append("Background.GetAppState reports an app with only a transient window")
            if host not in steps["transient_only"]["apps"]:
                failures.append("Background.GetAppState dropped the parent app under its dialog")
            refusals("unlocked")
            self.app("app-flatpak-sandboxed")
            steps["standalone"] = apps_are({app, host}, "the app was not reported with a standalone window", 60)
            lock_requested = True
            self.app("lock-session")
            wait_for(lambda: is_locked() is True, 15, "session never locked")
            # The backend caches its answer until the running apps change
            # (xdg-desktop-portal-gnome 51 src/background.c), so one must
            # change inside the lock for it to ask Introspect again.
            self.app("app-flatpak-stop-standalone")
            time.sleep(3)
            refusals("locked")
            if is_locked() is not True:
                failures.append("the session was not locked throughout the locked calls")
            self.app("unlock-session")
            wait_for(lambda: is_locked() is False, 15, "session never unlocked")
            lock_requested = False
            steps["transient_again"] = apps_are({host}, "after unlocking, with its standalone window closed, the app "
                                                "is not absent beside its parent app")
            if not child():
                failures.append("the dialog did not outlive the app's standalone window")
            self.app("app-flatpak-stop-host")
            steps["orphaned"] = apps_are({app}, "the app was not reported alone after its dialog lost its parent")
            self.app("app-flatpak-stop-dialog")
            steps["stopped"] = apps_are(set(), "an app is still reported after both exited")
        except AppError as error:
            failures.append(str(error))
        finally:
            if lock_requested:
                try:
                    self.app("unlock-session")
                    wait_for(lambda: is_locked() is False, 15, "session never unlocked")
                except AppError as error:
                    failures.append(f"unlock cleanup: {error}")
            try:
                self.app("app-flatpak-stop")
            except AppError:
                pass
            self.save("introspect-transient.json", steps)
        return failures

    # ---- V-INTROSPECT picking a window in the share dialog --------------
    def share_tree(self):
        """The portal backend's showing controls; none while it is busy."""
        try:
            return self.app("app-screencast-tree")["nodes"]
        except AppError:
            return []

    def share_focus(self, name):
        """Real Tab, Down and Up until the row or button `name` has the focus:
        Tab enters and leaves a GtkListBox, the arrows move in it."""
        for _ in range(24):
            nodes = self.share_tree()
            rows = share_rows(nodes)
            titles = [title for title, _ in rows]
            at = next((index for index, (_, focused) in enumerate(rows) if focused), None)
            if (at is not None and titles[at] == name) or any(
                    node.get("focused") and node["name"] == name for node in nodes):
                return
            if nodes:
                self.qmp.keys("tab" if at is None or name not in titles
                              else "down" if titles.index(name) > at else "up")
            time.sleep(0.3)
        raise AppError(f"the keyboard never reached {name!r} in the share dialog")

    def pick_windows(self, ordinary):
        """The rectangles of the candidate windows now mapped, by role."""
        app, host = "org.tuna.VmSandbox", "org.tuna.VmSandboxHost"
        windows = self.app("app-scene")["windows"]
        parents = {w["id"] for w in windows if w.get("app_id") == host}
        return {"host" if w["id"] in parents else "ordinary" if w["id"] == ordinary else "dialog": w["rect"]
                for w in windows if w["id"] in parents or w["id"] == ordinary
                or (w.get("app_id") == app and w.get("parent_window_id") in parents)}

    def share_window(self, role):
        """Choose this window's row with real keys, then Share."""
        self.share_focus(PICK_TITLES[role])
        self.qmp.keys("ret")
        # The dialog enables Share once a row is chosen.
        self.share_focus("Share")
        self.qmp.keys("ret")

    def share_monitors(self):
        """The dialog's monitor buttons (screencastwidget.c create_monitor_button)."""
        return [node for node in self.share_tree() if node["role"] == "toggle button"]

    def share_monitor(self):
        """Choose the only monitor, so the primary one, with real keys, then
        Share. The dialog preselects a sole monitor; Space would unselect it."""
        def focused():
            buttons = self.share_monitors()
            if len(buttons) == 1 and buttons[0].get("focused"):
                return buttons[0]
            self.qmp.keys("tab")
            return None
        if not wait_for(focused, 20, "the keyboard never reached the monitor button", interval=0.5).get("checked"):
            self.qmp.keys("spc")
            wait_for(lambda: any(node.get("checked") for node in self.share_monitors()), 10,
                     "the monitor was never selected")
        self.share_focus("Share")
        self.qmp.keys("ret")

    def pick_case(self, step, name, expected, clients, act):
        """pick_request, after which its caller closes the session."""
        client, answer = self.pick_request(step, name, expected, clients, act)
        self.pick_end(client, clients)
        return answer

    def pick_request(self, step, name, expected, clients, act, action="app-screencast-start", gate="introspect-pick"):
        """One ScreenCast request for a window: its dialog must offer exactly
        the `expected` candidates; `act` answers it. Returns the caller, whose
        session stays open, and the answer. With `expected` None the request is
        for a monitor, and the dialog must offer exactly one.

        xdg-desktop-portal-gnome 51.0 src/screencastwidget.c: the list is
        Introspect GetWindows (shellintrospect.c), one AdwActionRow titled with
        each window's title (create_window_widget), less only the dialog itself
        (should_show_window). It names no app and does not mark a transient
        dialog, which GetWindows lists although it makes no app run."""
        client = secrets.token_hex(8)
        clients.append(client)
        self.app(action, client)

        def state():
            value = step["client"] = self.app("app-screencast-state", client)
            if value["error"]:
                raise AppError(f"{name}: the portal failed {value['stage']}: {value['error']}")
            return value

        def dialog():
            return self.only_window(SHARE_APP) if state()["response"] is None else None

        def listed():
            if expected is None:
                return len(self.share_monitors()) == 1
            step["rows"] = [title for title, _ in share_rows(self.share_tree())]
            return {title for title in step["rows"] if title in PICK_TITLES.values()} == wanted
        wanted = {PICK_TITLES[role] for role in expected or ()}
        wait_for(dialog, 40, f"{name}: the GNOME share dialog never mapped")
        self.focus_dialog(SHARE_APP, "the GNOME share dialog")
        try:
            wait_for(listed, 20, "wrong rows")
        except AppError as error:
            if expected is None:
                raise AppError(f"{name}: the share dialog does not offer exactly one monitor") from error
            shown = set(step["rows"]) & set(PICK_TITLES.values())
            raise AppError(f"{name}: the share dialog lists {step['rows']}: missing {sorted(wanted - shown)}, "
                           f"closed {sorted(shown - wanted)}") from error
        self.frame(f"{gate}-{name}.png")
        act()
        step["answer"] = wait_for(lambda: (lambda value: value if value["response"] is not None else None)(state()),
                                  30, f"{name}: Start was never answered")
        return client, step["answer"]

    def pick_end(self, client, clients):
        """Close the caller's session; its dialog, if still open, goes too."""
        clients.remove(client)
        self.app("app-screencast-stop", client)
        wait_for(lambda: not self.only_window(SHARE_APP), 10, "the share dialog outlived its caller")

    def run_pick(self):
        """The ScreenCast portal's share dialog offers the mapped windows, a
        transient dialog among them, and shares the one the user picks.
        run_transient has installed both Flatpaks."""
        failures, steps, clients = [], {}, []
        key, ordinary = secrets.token_hex(8), None

        def escape():
            self.qmp.keys("esc")

        def share():
            self.share_window("dialog")

        def cancelled(name, answer):
            if answer["response"] == 0 or answer["streams"]:
                failures.append(f"{name}: Start answered {answer['response']} with streams {answer['streams']} "
                                "after Escape")
        started = False
        try:
            self.app("app-flatpak-host")
            handle = wait_for(lambda: self.app("app-flatpak-host-handle")["handle"], 60,
                              "the parent app never exported its window")
            self.app("app-flatpak-dialog", handle)
            started = True
            ordinary = self.app("app-scale-start", "wayland", key)["window"]["id"]
            rects = steps["windows"] = wait_for(
                lambda: (lambda found: found if set(found) == set(PICK_TITLES) else None)(self.pick_windows(ordinary)),
                60, "the three candidate windows never mapped")
            if len({tuple(rect[2:]) for rect in rects.values()}) != len(rects):
                raise AppError(f"the candidate windows cannot be told apart by size: {rects}")
            everything = set(PICK_TITLES)
            cancelled("cancel", self.pick_case(steps.setdefault("cancel", {}), "cancel", everything, clients, escape))
            answer = self.pick_case(steps.setdefault("pick", {}), "pick", everything, clients, share)
            failures.extend(f"pick: {problem}" for problem in share_problems(answer, rects, "dialog"))
            self.app("app-flatpak-stop-dialog")
            left = everything - {"dialog"}
            wait_for(lambda: set(self.pick_windows(ordinary)) == left, 15, "the dialog window did not close alone")
            cancelled("closed", self.pick_case(steps.setdefault("closed", {}), "closed", left, clients, escape))
        except (AppError, KeyError, TypeError, IndexError) as error:
            failures.append(str(error) if isinstance(error, AppError) else f"{type(error).__name__}: {error}")
            self.frame("introspect-pick-failure.png")
        finally:
            for client in list(clients):
                try:
                    self.pick_end(client, clients)
                except AppError as error:
                    failures.append(f"cleanup: {error}")
            if started:
                try:
                    self.app("app-scale-stop", "wayland", key)
                except AppError as error:
                    failures.append(f"cleanup: {error}")
            try:
                self.app("app-flatpak-stop")
            except AppError:
                pass
            self.save("introspect-pick.json", steps)
        return failures

    # ---- V-INTROSPECT sandbox identity of X11 windows -------------------
    def run_introspect_x11(self):
        """run_sandbox for an X11 client, whose Wayland peer is Xwayland: the
        portal reports the app whose sandbox the client runs in, whatever its
        WM_CLASS says, and no app for a WM_CLASS alone."""
        app, other = X11_SANDBOX_APP, X11_SANDBOX_CLASS
        failures, steps = [], {}

        def mapped(wm_class):
            """The scene once it shows an X11 window of this WM_CLASS."""
            def shown():
                scene = self.app("app-scene")
                return scene if any(w.get("app_id") == wm_class and w.get("x11_window_id")
                                    for w in scene["windows"]) else None
            return wait_for(shown, 60, f"the client of WM_CLASS {wm_class} never mapped an X11 window")

        def confined(step, expected):
            clients = steps[step] = self.app("app-flatpak-x11-processes")["clients"]
            if [client["flatpak_info"] for client in clients] != [expected]:
                raise AppError(f"the X11 client is {'not ' if expected else ''}in a Flatpak sandbox: {clients}")
        try:
            steps["install"] = self.app("app-flatpak-x11-install", timeout=400)
            steps["baseline"] = self.app("app-background")
            if app in steps["baseline"]["apps"]:
                failures.append("the X11 sandbox app is already reported before launch")
            self.app("app-flatpak-x11-forged")
            steps["forged_scene"] = mapped(app)
            confined("forged_client", False)
            time.sleep(3)  # discovery follows the map
            steps["forged"] = self.app("app-background")
            if app in steps["forged"]["apps"]:
                failures.append("Background.GetAppState trusted a forged WM_CLASS")
            self.app("app-flatpak-x11-stop")
            wait_for(lambda: not any(w.get("app_id") == app for w in self.app("app-scene")["windows"]), 15,
                     "the unsandboxed X11 client's window did not close")
            self.app("app-flatpak-x11-sandboxed")
            steps["sandboxed_scene"] = mapped(other)
            confined("sandboxed_client", True)
            steps["sandboxed"] = wait_for(
                lambda: (lambda v: v if app in v["apps"] else None)(self.app("app-background")), 30,
                "Background.GetAppState never reported the sandboxed X11 app")
            if steps["sandboxed"]["apps"][app] not in (1, 2):
                failures.append(f"sandboxed X11 app state {steps['sandboxed']['apps'][app]} is not running/active")
            if other in steps["sandboxed"]["apps"]:
                failures.append("Background.GetAppState reports the sandboxed client's WM_CLASS as an app")
            self.app("app-flatpak-x11-stop")
            steps["stopped"] = wait_for(
                lambda: (lambda v: v if app not in v["apps"] else None)(self.app("app-background")), 30,
                "the sandboxed X11 app is still reported after it exited")
        except AppError as error:
            failures.append(str(error))
        finally:
            try:
                self.app("app-flatpak-x11-stop")
            except AppError as error:
                failures.append(f"cleanup: {error}")
            self.save("introspect-x11.json", steps)
        return failures

    # ---- V-CAPTURE-LOCK -------------------------------------------------
    def run_capture_lock(self):
        """Locking the session ends a window cast the user already granted
        (GNOME's inhibit_remote_access, docs/remote-desktop.md), and it stays
        ended. A case a failure kept from running stays unmeasured."""
        return self.run_lock_cases("capture-lock", CAPTURE_CASES, (
            self.capture_granted, self.capture_revoked, self.capture_stays_revoked, self.capture_asks_again))

    def run_lock_cases(self, gate, names, steps, cleanup_with=None):
        """Run the cases of a lock-revocation gate in order, up to the first
        that fails, then clean up and save `gate`.json."""
        cases = [{"case": case, "result": "unmeasured", "reason": "never reached"} for case in names]
        evidence = {"cases": cases}
        shared = {"key": secrets.token_hex(8), "clients": [], "locked": False, "window": False}
        cleanup = []
        try:
            for row, step in zip(cases, steps):
                detail = evidence[row["case"]] = {}
                try:
                    problems = step(shared, detail)
                except (RuntimeError, KeyError, TypeError, ValueError, IndexError, OSError) as error:
                    problems = [str(error) if isinstance(error, AppError) else f"{type(error).__name__}: {error}"]
                if not problems:
                    row.update(result="passed", reason=None)
                    continue
                row.update(result="failed", reason="; ".join(problems))
                for later in cases[cases.index(row) + 1:]:
                    later["reason"] = f"not reached: {row['case']} failed"
                try:
                    self.frame(f"{gate}-{row['case']}-failure.png")
                except (RuntimeError, OSError) as failed:
                    evidence["frame_error"] = str(failed)
                break
        finally:
            cleanup = evidence["cleanup"] = (cleanup_with or self.capture_cleanup)(shared)
            self.save(f"{gate}.json", evidence)
        return capture_problems(cases, names) + cleanup

    def capture_cleanup(self, shared):
        """Leave the next gate an unlocked session without this gate's
        callers, share dialog or window."""
        failures = []

        def attempt(step):
            try:
                step()
            except (RuntimeError, OSError) as error:
                failures.append(f"cleanup: {error}")
        if shared["locked"]:
            attempt(lambda: self.capture_unlock(shared))
        for client in list(shared["clients"]):
            attempt(lambda client=client: self.pick_end(client, shared["clients"]))
        attempt(self.capture_dismiss)
        if shared["window"]:
            attempt(lambda: self.app("app-scale-stop", "wayland", shared["key"]))
        return failures

    def capture_dismiss(self):
        """Escape a share dialog that outlived its caller."""
        if self.only_window(SHARE_APP):
            self.focus_dialog(SHARE_APP, "the leftover share dialog")
            self.qmp.keys("esc")
            wait_for(lambda: not self.only_window(SHARE_APP), 10, "a share dialog was left behind")

    def capture_unlock(self, shared):
        self.app("unlock-session")
        wait_for(lambda: self.app("app-scene").get("locked") is False, 15, "session never unlocked")
        shared["locked"] = False

    def capture_state(self, shared):
        state = self.app("app-screencast-state", shared["client"])
        if state["error"]:
            raise AppError(f"the caller failed at {state['stage']}: {state['error']}")
        return state

    def capture_sample(self, shared):
        """What the caller reports, and whether its node exists."""
        return {"state": self.capture_state(shared), "node": self.app("app-screencast-node", shared["client"])}

    def capture_samples(self, shared):
        """Samples over SILENT_SECONDS at least."""
        samples, start = [self.capture_sample(shared)], time.monotonic()
        while time.monotonic() - start < SILENT_SECONDS + 0.5:
            time.sleep(0.5)
            samples.append(self.capture_sample(shared))
        return samples

    def capture_click(self, shared):
        """One real click on the window, which then draws itself again."""
        self.qmp.click(*(int(v) for v in center(shared["rect"])))

    def capture_granted(self, shared, detail, gate="capture-lock"):
        shared["window"] = True
        window = self.app("app-scale-start", "wayland", shared["key"])["window"]["id"]
        rects = detail["windows"] = self.pick_windows(window)
        shared["rect"] = rects["ordinary"]
        shared["client"], answer = self.pick_request(
            detail, "granted", {"ordinary"}, shared["clients"], lambda: self.share_window("ordinary"),
            action="app-screencast-consume", gate=gate)
        return share_problems(answer, rects, "ordinary") or self.capture_reading(shared, detail)

    def capture_reading(self, shared, detail):
        """Why the granted stream is not live."""
        def reading(seconds):
            """The caller's stream gave a frame, or ended, within this time."""
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                state = self.capture_state(shared)
                if state["serial"] is not None and (state["frames"] or state["ended"]):
                    return True
                time.sleep(0.5)
            return False
        if not reading(10):
            # A window that draws nothing new may give none: make it draw.
            detail["clicked"] = True
            self.capture_click(shared)
            reading(10)
        shared["last"] = detail["sample"] = self.capture_sample(shared)
        return live_problems(shared["last"])

    def capture_revoked(self, shared, detail):
        before = detail["before"] = self.capture_sample(shared)
        problems = live_problems(before)
        if problems:
            return [f"before the lock: {problem}" for problem in problems]

        def is_locked():
            return self.app("app-scene").get("locked") is True
        shared["locked"] = True
        self.app("lock-session")
        wait_for(is_locked, 15, "session never locked")
        deadline = time.monotonic() + REVOKE_SECONDS
        while True:
            after = detail["after"] = self.capture_sample(shared)
            # Both on the guest's clock, from just before the lock was asked for.
            asked = before["node"]["now"]
            if after["state"]["closed_at"] is not None:
                detail["closed_after"] = round(after["state"]["closed_at"] - asked, 3)
            if not after["node"]["present"]:
                detail.setdefault("node_gone_after", round(after["node"]["now"] - asked, 3))
            problems = revoked_problems(after)
            if not problems or time.monotonic() >= deadline:
                break
            time.sleep(0.2)
        if problems:
            return [f"{problem} {REVOKE_SECONDS} s after the lock" for problem in problems]
        samples = detail["locked_samples"] = self.capture_samples(shared)
        shared["last"] = samples[-1]
        problems = silence_problems(after, samples, "while the session was locked")
        if not is_locked():
            problems.append("the session was not locked throughout")
        return problems

    def capture_stays_revoked(self, shared, detail):
        self.capture_unlock(shared)

        def clicks():
            return self.app("app-scale-state", "wayland", shared["key"])["client"]["clicks"]
        before = clicks()

        def clicked():
            self.capture_click(shared)
            time.sleep(0.5)
            return clicks() > before
        wait_for(clicked, 10, "real input never reached the window after the unlock")
        samples = detail["samples"] = self.capture_samples(shared)
        problems = silence_problems(shared["last"], samples, "after the unlock")
        detail["reopen"] = self.app("app-screencast-reopen", shared["client"])
        return problems + reopen_problems(detail["reopen"])

    def capture_asks_again(self, shared, detail):
        try:
            client, answer = self.pick_request(detail, "asks-again", {"ordinary"}, shared["clients"],
                                               lambda: self.qmp.keys("esc"), gate="capture-lock")
        except AppError as error:
            if "rows" not in detail and (detail.get("client") or {}).get("response") == 0:
                raise AppError("a new request was granted without a share dialog") from error
            raise
        self.pick_end(client, shared["clients"])
        if answer["response"] == 0 or answer["streams"]:
            return [f"Start answered {answer['response']} with streams {answer['streams']} after Escape"]
        return []

    # ---- V-CAPTURE-CAST-PIXELS ------------------------------------------
    def run_capture_cast_pixels(self):
        """A window cast granted with real keys shows that window. A cancelled
        share gives no stream: V-CAPTURE-LOCK's asks-again case."""
        return self.run_lock_cases("capture-cast-pixels", CAST_CASES, (self.capture_cast_pixels,))

    def capture_cast_pixels(self, shared, detail):
        """The grant, the caller's frame, then its size and colour; a problem
        starts with the step that failed. The frame is kept whenever it
        decoded, and the sizes are recorded before they are compared."""
        try:
            problems = self.capture_granted(shared, detail, gate="capture-cast-pixels")
        except (RuntimeError, KeyError, TypeError, ValueError, IndexError, OSError) as error:
            problems = [str(error) if isinstance(error, AppError) else f"{type(error).__name__}: {error}"]
        if problems:
            return [f"grant: {problem}" for problem in problems]
        try:
            scale = self.screenshot_scale()
            size = detail["window_size"] = [round(value * scale) for value in detail["windows"]["ordinary"][2:]]
            picture = self.app("app-screencast-frame", shared["client"])
        except (RuntimeError, KeyError, TypeError, ValueError, IndexError, OSError) as error:
            return [f"fetch: {error}" if isinstance(error, AppError) else f"fetch: {type(error).__name__}: {error}"]
        if isinstance(picture, dict) and "size" in picture:
            detail["picture_size"] = picture["size"]
        image, problem = cast_frame_image(picture)
        if problem:
            return [problem]
        with open(os.path.join(self.evidence, "capture-cast-pixels-frame.ppm"), "wb") as stream:
            stream.write(b"P6 %d %d 255\n" % image[:2] + image[2])
        return cast_frame_problems(picture, size, image=image, record=detail)

    # ---- V-CAPTURE-CAST-MONITOR -----------------------------------------
    def run_capture_cast_monitor(self):
        """A monitor cast granted with real keys shows the screen, and a lock
        ends it for good."""
        return self.run_lock_cases("capture-cast-monitor", MONITOR_CAST_CASES,
                                   (self.capture_monitor_frame, self.capture_monitor_revoked),
                                   cleanup_with=self.capture_monitor_cleanup)

    def capture_monitor_cleanup(self, shared):
        failures = self.capture_cleanup(shared)
        for kind in list(shared.get("shot_windows", ())):
            try:
                self.shot_window_stop(kind, shared)
            except (RuntimeError, OSError) as error:
                failures.append(f"cleanup: {error}")
        return failures

    def capture_monitor_frame(self, shared, detail):
        """One frame of the primary output's mode size, with the two-colour
        window where it is on screen."""
        rect = shared["rect"] = self.shot_window_start("target", shared)["rect"]
        shared["client"], answer = self.pick_request(
            detail, "granted", None, shared["clients"], self.share_monitor,
            action="app-screencast-monitor", gate="capture-cast-monitor")
        problems = monitor_share_problems(answer)
        if problems:
            return problems
        wait_for(lambda: not self.only_window(SHARE_APP), 10, "the share dialog stayed open after Share")
        problems = self.capture_reading(shared, detail)
        if problems:
            return problems
        time.sleep(1)  # a frame without the dialog
        display = self.app("app-display")
        size = detail["output"] = output_pixels(display)
        origin = next(row for row in display["logical"] if row["primary"])
        picture = self.app("app-screencast-frame", shared["client"])
        image, problem = cast_frame_image(picture)
        if problem:
            return [problem]
        with open(os.path.join(self.evidence, "capture-cast-monitor-frame.ppm"), "wb") as stream:
            stream.write(b"P6 %d %d 255\n" % image[:2] + image[2])
        if list(image[:2]) != list(size):
            return [f"the frame is {list(image[:2])}, the primary output's mode {list(size)}"]
        for (across, down), half in MONITOR_CAST_POINTS:
            point = (int((rect[0] + across * rect[2] - origin["x"]) * origin["scale"]),
                     int((rect[1] + down * rect[3] - origin["y"]) * origin["scale"]))
            if problem := colour_problem(image, point, SHOT_HALVES[half]):
                return [problem]
        return []

    def capture_monitor_revoked(self, shared, detail):
        """The lock ends the stream, and unlocking does not bring it back."""
        problems = self.capture_revoked(shared, detail)
        if problems:
            return problems
        # Unlocking repaints the whole screen, so a live stream would show it.
        self.capture_unlock(shared)
        samples = detail["unlocked_samples"] = self.capture_samples(shared)
        problems = silence_problems(shared["last"], samples, "after the unlock")
        detail["reopen"] = self.app("app-screencast-reopen", shared["client"])
        return problems + reopen_problems(detail["reopen"])

    # ---- V-CAPTURE-SCREENSHOT -------------------------------------------
    def run_capture_screenshot(self):
        """An ordinary app's interactive Screenshot request through the
        installed portal, answered in the shell's screenshot UI with real
        keys (docs/portal-screenshot-consent.md, "Interactive requests")."""
        return self.run_lock_cases("capture-screenshot", SCREENSHOT_CASES, (
            self.screenshot_escape, self.screenshot_screen, self.screenshot_area, self.screenshot_window,
            self.screenshot_lock_closes, self.screenshot_locked),
            cleanup_with=self.screenshot_cleanup)

    def screenshot_cleanup(self, shared):
        """Leave the next gate an unlocked session without this gate's
        callers, screenshot UI or pictures."""
        failures = []

        def attempt(step):
            try:
                step()
            except (RuntimeError, KeyError, OSError) as error:
                failures.append(f"cleanup: {error}")

        def forget_pictures():
            if "pictures" in shared:
                for name in self.screenshot_files() - shared["pictures"]:
                    self.app("app-screenshots-take", name)
        if shared["locked"]:
            attempt(lambda: self.capture_unlock(shared))
        attempt(self.screenshot_escape_ui)
        for key in list(shared["clients"]):
            attempt(lambda key=key: self.screenshot_end(key, shared))
        attempt(forget_pictures)
        for kind in list(shared.get("shot_windows", ())):
            attempt(lambda kind=kind: self.shot_window_stop(kind, shared))
        return failures

    def shot_window_start(self, kind, shared):
        shared.setdefault("shot_windows", []).append(kind)
        return self.app("app-shot-window-start", kind, shared["key"])["window"]

    def shot_window_stop(self, kind, shared):
        self.app("app-shot-window-stop", kind, shared["key"])
        shared["shot_windows"].remove(kind)

    def screenshot_nodes(self):
        """The screenshot UI's accessible nodes, none while it cannot be read."""
        try:
            return self.app("app-screenshot-request-tree")["nodes"]
        except AppError:
            return []

    def screenshot_selection(self):
        for node in self.screenshot_nodes():
            if found := SELECTION_LABEL.fullmatch(node["name"]):
                return [int(value) for value in found.groups()]
        return None

    def screenshot_drag(self, press, release, stage):
        def button(down):
            self.qmp.cmd("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": "left"}}])
            time.sleep(0.1)
        self.tablet_move(*press, stage)
        try:
            button(True)
            for step in (4, 2, 1):
                self.tablet_move(*(a + (b - a) / step for a, b in zip(press, release)), stage)
        finally:
            button(False)

    def screenshot_scale(self):
        """The primary logical monitor's scale."""
        return next(row for row in self.app("app-display")["logical"] if row["primary"])["scale"]

    def screenshot_captured(self, shared, key, detail):
        """Return, and the picture the app was given."""
        self.qmp.keys("ret")
        answer = self.screenshot_answer(key, detail)
        picture = (self.app("app-screenshot-request-pixels", key)
                   if answer["response"] == 0 and answer.get("uri") else None)
        detail["picture"] = picture and {name: value for name, value in picture.items() if name != "rgb"}
        wait_for(lambda: not self.screenshot_mapped(), 10, "the screenshot UI stayed open after Capture")
        self.screenshot_end(key, shared)
        return answer, picture

    def screenshot_area(self, shared, detail):
        """A dragged rectangle across the window's left edge."""
        rect = self.shot_window_start("target", shared)["rect"]
        stage = stage_extents(self.app("app-scene"))
        scale = self.screenshot_scale()
        want = detail["area"] = [rect[0] - 100, rect[1] + 40, 320, 160]
        if not (want[0] >= 0 and want[1] >= 0 and want[0] + want[2] + 60 < stage[0]
                and want[1] + want[3] + 60 < stage[1]):
            return [f"the window at {rect} leaves no room for the area {want} on {stage}"]
        key = self.screenshot_open(shared, detail)
        # Both, so that one of them changes the mode and proves the keyboard.
        self.screenshot_mode("c", "Screen")
        self.screenshot_mode("s", "Selection")
        initial = detail["initial"] = wait_for(self.screenshot_selection, 20, "the UI showed no selection")
        self.screenshot_drag(*drag_corners(want, initial), stage)
        wait_for(lambda: self.screenshot_selection() == want, 20, f"the drag never selected {want}")
        # The pointer out of the compared area.
        self.tablet_move(want[0] + want[2] + 60, want[1] + want[3] + 60, stage)
        time.sleep(0.5)
        screen = read_ppm(self.head_frame(0, "capture-screenshot-area-screen.ppm"))
        answer, picture = self.screenshot_captured(shared, key, detail)
        area = [round(value * scale) for value in want]
        # 20 px inside the window's left edge, halfway down the area.
        marker = (round(120 * scale), area[3] // 2)
        problems = area_screenshot_problems(answer, picture, screen, area, marker)
        self.shot_window_stop("target", shared)
        return problems

    def screenshot_window(self, shared, detail):
        """Window mode: the window clicked, not the focused one."""
        target = self.shot_window_start("target", shared)
        front = self.shot_window_start("front", shared)
        stage = stage_extents(self.app("app-scene"))
        scale = self.screenshot_scale()
        focused = self.app("app-scene").get("focused")
        if focused != front["id"]:
            return [f"the window to capture is not unfocused: {focused} has the focus, not {front['id']}"]
        size = detail["window_size"] = [round(value * scale) for value in target["rect"][2:]]
        key = self.screenshot_open(shared, detail)
        self.screenshot_mode("w", "Window")

        def node():
            return next((n for n in self.screenshot_nodes() if n["name"] == SHOT_TITLES["target"]), None)

        def checked():
            found = node()
            if found and found.get("checked"):
                return found
            if found:
                self.tablet_click(*center(found["extents"]), stage)
            return None
        detail["selector"] = wait_for(checked, 20, "the window's selector was never checked", interval=1)
        answer, picture = self.screenshot_captured(shared, key, detail)
        problems = window_screenshot_problems(answer, picture, size)
        for kind in ("front", "target"):
            self.shot_window_stop(kind, shared)
        return problems

    def screenshot_files(self):
        return set(self.app("app-screenshots-list")["names"])

    def screenshot_mapped(self):
        return screenshot_ui_shown(self.app("app-scene"))

    def screenshot_escape_ui(self):
        """Escape until the UI is gone: one sent before it had the keyboard
        is lost."""
        def gone():
            if not self.screenshot_mapped():
                return True
            self.qmp.keys("esc")
            return False
        wait_for(gone, 15, "the screenshot UI never closed on Escape", interval=1)

    def screenshot_state(self, key):
        state = self.app("app-screenshot-request-state", key)
        if state["error"]:
            raise AppError(f"the screenshot caller failed: {state['error']}")
        return state

    def screenshot_ask(self, shared, detail, action="start"):
        """A new request; `shared["before"]` is the pictures saved until now."""
        key = secrets.token_hex(8)
        shared["before"] = self.screenshot_files()
        shared.setdefault("pictures", shared["before"])
        shared["clients"].append(key)
        detail["request"] = self.app(f"app-screenshot-request-{action}", key)
        return key

    def screenshot_open(self, shared, detail, action="start"):
        key = self.screenshot_ask(shared, detail, action)

        def mapped():
            state = self.screenshot_state(key)
            if state["response"] is not None:
                raise AppError(f"the request answered {state['response']} before the screenshot UI mapped")
            return self.screenshot_mapped()
        wait_for(mapped, 20, "the screenshot UI never mapped")
        return key

    def screenshot_answer(self, key, detail):
        def answered():
            state = self.screenshot_state(key)
            return state if state["response"] is not None else None
        answer = detail["answer"] = wait_for(answered, 20, "the request was never answered")
        return answer

    def screenshot_end(self, key, shared):
        self.app("app-screenshot-request-stop", key)
        shared["clients"].remove(key)

    def screenshot_refused(self, shared, key, detail):
        answer = self.screenshot_answer(key, detail)
        new = detail["new_pictures"] = sorted(self.screenshot_files() - shared["before"])
        self.screenshot_end(key, shared)
        return refused_screenshot_problems(answer, new)

    def screenshot_mode(self, letter, name):
        """Press the mode's key until the UI shows its button checked."""
        def checked():
            try:
                nodes = self.app("app-screenshot-request-tree")["nodes"]
            except AppError:
                nodes = []
            if any(node["name"] == name and node.get("checked") for node in nodes):
                return True
            self.qmp.keys(letter)
            return False
        wait_for(checked, 30, f"the {name} mode was never chosen", interval=1)

    def screenshot_escape(self, shared, detail):
        key = self.screenshot_open(shared, detail)
        self.screenshot_escape_ui()
        return self.screenshot_refused(shared, key, detail)

    def screenshot_screen(self, shared, detail):
        size = detail["output"] = output_pixels(self.app("app-display"))
        key = self.screenshot_open(shared, detail)
        # Both, so that one of them changes the mode and proves the keyboard.
        self.screenshot_mode("s", "Selection")
        self.screenshot_mode("c", "Screen")
        self.qmp.keys("ret")
        answer = self.screenshot_answer(key, detail)
        picture = detail["picture"] = (self.app("app-screenshot-request-picture", key)
                                       if answer["response"] == 0 and answer.get("uri") else None)
        wait_for(lambda: not self.screenshot_mapped(), 10, "the screenshot UI stayed open after Capture")
        self.screenshot_end(key, shared)
        return granted_screenshot_problems(answer, picture, size)

    def screenshot_lock_closes(self, shared, detail):
        key = self.screenshot_open(shared, detail)
        shared["locked"] = True
        self.app("lock-session")
        wait_for(lambda: self.app("app-scene").get("locked") is True, 15, "session never locked")
        wait_for(lambda: not self.screenshot_mapped(), 15, "the lock left the screenshot UI open")
        return self.screenshot_refused(shared, key, detail)

    def screenshot_locked(self, shared, detail):
        # Still locked by the case before.
        if self.app("app-scene").get("locked") is not True:
            return ["the session is not locked"]
        key = self.screenshot_ask(shared, detail)
        shown = []

        def answered():
            shown.append(self.screenshot_mapped())
            return self.screenshot_state(key)["response"] is not None
        wait_for(answered, 20, "the locked request was never answered")
        problems = self.screenshot_refused(shared, key, detail)
        shown.append(self.screenshot_mapped())
        if any(shown):
            problems.append("a locked session showed the screenshot UI")
        return problems

    # ---- V-CAPTURE-SCREENSHOT-MULTI -------------------------------------
    def run_capture_screenshot_multi(self):
        """Per-monitor window selectors on a 125% second output beside the
        100% primary one: arrows move the check between outputs and Return
        captures the second output's window at its 125%-scaled size."""
        failures = []
        evidence = {}
        shared = {"key": secrets.token_hex(8), "clients": [], "locked": False, "window": False}
        try:
            scene, second = self.plug_second(evidence)
            evidence["outputs"] = output_rects(scene)
            primary = next((row["rect"] for row in scene["outputs"] if row.get("primary")), [0, 0, *TOPLEVEL])
            stage = stage_extents(scene)
            self.tablet_move(*center(second), stage)
            target = evidence["target"] = self.shot_window_start("target", shared)
            self.tablet_move(*center(primary), stage)
            front = evidence["front"] = self.shot_window_start("front", shared)
            if not contains(second, target["rect"]):
                failures.append(f"target window {target['rect']} is not on the second output {second}")
            if not contains(primary, front["rect"]):
                failures.append(f"front window {front['rect']} is not on the primary output {primary}")
            focused = self.app("app-scene").get("focused")
            if focused != front["id"]:
                failures.append(f"front window {front['id']} is not focused ({focused} has the focus)")
            if not failures:
                key = self.screenshot_open(shared, evidence)
                self.screenshot_mode("w", "Window")

                def both_selectors():
                    selectors = screenshot_selectors(self.screenshot_nodes(), scene)
                    return selectors if set(SHOT_TITLES.values()) <= set(selectors) else None

                initial = evidence["initial"] = wait_for(
                    both_selectors, 10, "both window selectors never appeared in Window mode")
                front_sel = initial[SHOT_TITLES["front"]]
                target_sel = initial[SHOT_TITLES["target"]]
                if front_sel["rect"][2] <= 0 or front_sel["rect"][3] <= 0 or not contains(primary, front_sel["rect"]):
                    failures.append(f"front selector {front_sel['rect']} is not within the primary output {primary}")
                if not front_sel["checked"]:
                    failures.append("front selector did not start checked")
                if target_sel["rect"][2] <= 0 or target_sel["rect"][3] <= 0 or not contains(second, target_sel["rect"]):
                    failures.append(f"target selector {target_sel['rect']} is not within the second output {second}")
                if target_sel["checked"]:
                    failures.append("target selector started checked instead of unchecked")
            if not failures:
                def checked_is(wanted, other):
                    selectors = screenshot_selectors(self.screenshot_nodes(), scene)
                    wanted_sel = selectors.get(SHOT_TITLES[wanted])
                    other_sel = selectors.get(SHOT_TITLES[other])
                    if wanted_sel and other_sel and wanted_sel["checked"] and not other_sel["checked"]:
                        return selectors
                    return None

                self.qmp.keys("right")
                evidence["after_right"] = wait_for(
                    lambda: checked_is("target", "front"), 10,
                    "Right arrow did not move the check from front to target")
                self.qmp.keys("left")
                evidence["after_left"] = wait_for(
                    lambda: checked_is("front", "target"), 10,
                    "Left arrow did not move the check back from target to front")
                self.qmp.keys("right")
                evidence["selected_target"] = wait_for(
                    lambda: checked_is("target", "front"), 10,
                    "second Right arrow did not move the check back to target")
                size = evidence["window_size"] = [round(value * PICKER_SCALE) for value in target["rect"][2:]]
                answer, picture = self.screenshot_captured(shared, key, evidence)
                failures.extend(window_screenshot_problems(answer, picture, size))
        except (RuntimeError, KeyError, TypeError, ValueError, IndexError, OSError) as error:
            failures.append(str(error) if isinstance(error, AppError) else f"{type(error).__name__}: {error}")
        finally:
            if failures:
                try:
                    self.frame("capture-screenshot-multi-failure.png")
                except (RuntimeError, OSError) as failed:
                    evidence["frame_error"] = str(failed)
            evidence["cleanup"] = cleanup = self.screenshot_cleanup(shared)
            failures.extend(cleanup)
            try:
                self.set_head(1, 0, 0)
                wait_for(lambda: len(self.app("app-display")["monitors"]) == 1, 20,
                         "cleanup: the second head did not unplug", interval=1)
            except (RuntimeError, OSError) as error:
                failures.append(str(error))
            self.save("capture-screenshot-multi.json", evidence)
        return failures

    # ---- V-CAPTURE-SCREENSHOT-POINTER -----------------------------------
    def run_capture_screenshot_pointer(self):
        """Interactive Selection mode with Show Pointer toggled on then back
        off via P: the frozen pointer appears only while Show Pointer is on."""
        failures = []
        evidence = {}
        shared = {"key": secrets.token_hex(8), "clients": [], "locked": False, "window": False}
        try:
            rect = evidence["target"] = self.shot_window_start("target", shared)["rect"]
            stage = stage_extents(self.app("app-scene"))
            scale = self.screenshot_scale()
            want = evidence["area"] = [rect[0], rect[1] + 40, rect[2] - 20, rect[3] - 80]
            if not (want[0] >= 0 and want[1] >= 0 and want[0] + want[2] + 60 < stage[0]
                    and want[1] + want[3] + 60 < stage[1]):
                failures.append(f"the window at {rect} leaves no room for the area {want} on {stage}")
            pointer = evidence["pointer"] = (rect[0] + rect[2] // 4, rect[1] + rect[3] // 2)
            captures = {}
            if not failures:
                for label, want_pointer in (("on", True), ("off", False)):
                    self.tablet_move(*pointer, stage)
                    time.sleep(0.5)
                    detail = evidence[label] = {}
                    key = self.screenshot_open(shared, detail)
                    self.screenshot_mode("s", "Selection")

                    def pointer_toggle():
                        return next((n for n in self.screenshot_nodes() if n.get("name") == "Show Pointer"), None)

                    toggle = wait_for(pointer_toggle, 10, f"{label}: the Show Pointer toggle never appeared")
                    if want_pointer:
                        if toggle.get("checked"):
                            failures.append(f'{label}: "Show Pointer" started checked')
                            break
                        self.qmp.keys("p")
                        wait_for(lambda: (node := pointer_toggle()) and node.get("checked"), 10,
                                 f'{label}: "Show Pointer" did not turn on after pressing p')
                    else:
                        if not toggle.get("checked"):
                            failures.append(f'{label}: "Show Pointer" did not stay checked before toggling off')
                            break
                        self.qmp.keys("p")
                        wait_for(lambda: (node := pointer_toggle()) and not node.get("checked"), 10,
                                 f'{label}: "Show Pointer" did not turn off after pressing p')
                    initial = detail["initial"] = wait_for(self.screenshot_selection, 20, "the UI showed no selection")
                    if initial != want:
                        self.screenshot_drag(*drag_corners(want, initial), stage)
                        wait_for(lambda: self.screenshot_selection() == want, 20, f"the drag never selected {want}")
                    self.tablet_move(want[0] + want[2] + 60, want[1] + want[3] + 60, stage)
                    time.sleep(0.2)
                    captures[label] = self.screenshot_captured(shared, key, detail)
                    if left := self.pick_color_left():
                        failures.extend(f"{label}: {problem}" for problem in left)
            if not failures and len(captures) == 2:
                right_point = (round((rect[0] + rect[2] * 3 // 4 - want[0]) * scale),
                               round((rect[1] + rect[3] // 2 - want[1]) * scale))
                failures.extend(pointer_screenshot_problems(
                    *captures["on"], *captures["off"], want, pointer, scale, right_point))
        except (RuntimeError, KeyError, TypeError, ValueError, IndexError, OSError) as error:
            failures.append(str(error) if isinstance(error, AppError) else f"{type(error).__name__}: {error}")
        finally:
            if failures:
                try:
                    self.frame("capture-screenshot-pointer-failure.png")
                except (RuntimeError, OSError) as failed:
                    evidence["frame_error"] = str(failed)
            evidence["cleanup"] = cleanup = self.screenshot_cleanup(shared)
            failures.extend(cleanup)
            self.save("capture-screenshot-pointer.json", evidence)
        return failures

    # ---- V-CAPTURE-SCREENCAST -------------------------------------------
    def screencast_files(self):
        return set(self.app("app-screencasts-list")["names"])

    def screencast_stop_node(self):
        return next((node for node in self.screenshot_nodes() if node.get("name") == "Stop Screencast"), None)

    def screencast_stop_recording(self):
        node = self.screencast_stop_node()
        if node is None:
            return
        stage = stage_extents(self.app("app-scene"))
        self.tablet_click(*center(node["extents"]), stage)
        wait_for(lambda: self.screencast_stop_node() is None, 10, "Stop Screencast stayed on the panel")

    def screencast_cleanup(self, shared, before):
        """Stop an open recording, leave the UI, and remove its WebM files."""
        failures = []

        def attempt(step):
            try:
                step()
            except (RuntimeError, KeyError, OSError) as error:
                failures.append(f"cleanup: {error}")

        attempt(self.screencast_stop_recording)
        time.sleep(1)
        failures.extend(self.screenshot_cleanup(shared))

        def forget_recordings():
            if before is None:
                return
            for name in self.screencast_files() - set(before):
                self.app("app-screencasts-take", name)
        attempt(forget_recordings)
        return failures

    def run_capture_screencast(self):
        """The shell's Record Screen UI records a selected area to WebM:
        real V, mode and drag keys, Return starts it, and the red panel
        indicator stops it. The decoded movie has the area's size and both
        of the target window's halves."""
        failures = []
        evidence = {}
        shared = {"key": secrets.token_hex(8), "clients": [], "locked": False, "window": False}
        before = None
        try:
            rect = evidence["target"] = self.shot_window_start("target", shared)["rect"]
            stage = stage_extents(self.app("app-scene"))
            scale = self.screenshot_scale()
            want = evidence["area"] = [rect[0], rect[1] + 40, rect[2] - 20, rect[3] - 80]
            if not (want[0] >= 0 and want[1] >= 0 and want[0] + want[2] + 60 < stage[0]
                    and want[1] + want[3] + 60 < stage[1]):
                failures.append(f"the window at {rect} leaves no room for the area {want} on {stage}")
            if not failures:
                before = set(self.screencast_files())
                evidence["before"] = sorted(before)
                # Plain Print is show-screenshot-ui; Alt+Print only saves the window.
                self.key("print", True)
                self.key("print", False)
                wait_for(self.screenshot_mapped, 20, "the screenshot UI never mapped")
                self.screenshot_mode("v", "Record Screen")
                self.screenshot_mode("s", "Selection")
                initial = wait_for(self.screenshot_selection, 20, "the UI showed no selection")
                if initial != want:
                    self.screenshot_drag(*drag_corners(want, initial), stage)
                    wait_for(lambda: self.screenshot_selection() == want, 20,
                             f"the drag never selected {want}")
                self.tablet_move(want[0] + want[2] + 60, want[1] + want[3] + 60, stage)
                time.sleep(0.2)
                self.qmp.keys("ret")
                wait_for(lambda: not self.screenshot_mapped(), 10,
                         "the screenshot UI stayed open after Capture")
                wait_for(self.screencast_stop_node, 10, "the Stop Screencast indicator never appeared")
                time.sleep(2)
                self.screencast_stop_recording()
                names = wait_for(lambda: sorted(self.screencast_files() - before), 15,
                                 "stopping the recording saved no WebM")
                evidence["names"] = names
                time.sleep(1)  # the file is named before its last byte is written
                if len(names) != 1:
                    failures.append(f"stopping the recording saved {len(names)} WebM files: {names}")
                else:
                    movie = self.app("app-screencasts-take", names[0])
                    evidence["recording"] = {key: value for key, value in movie.items() if key != "rgb"}
                    size = evidence["size"] = [round(value * scale) for value in want[2:]]
                    failures.extend(screencast_ui_problems(movie, size))
                    if left := self.screencast_files() - before:
                        failures.append(f"screencasts were left behind: {sorted(left)}")
        except (RuntimeError, KeyError, TypeError, ValueError, IndexError, OSError) as error:
            failures.append(str(error) if isinstance(error, AppError) else f"{type(error).__name__}: {error}")
        finally:
            if failures:
                try:
                    self.frame("capture-screencast-failure.png")
                except (RuntimeError, OSError) as failed:
                    evidence["frame_error"] = str(failed)
            evidence["cleanup"] = cleanup = self.screencast_cleanup(shared, before)
            failures.extend(cleanup)
            self.save("capture-screencast.json", evidence)
        return failures

    # ---- V-CAPTURE-PICK-COLOR -------------------------------------------
    def run_capture_pick_color(self):
        """An ordinary app's PickColor request through the installed portal,
        answered in the shell's color picker with real input
        (docs/portal-screenshot-consent.md, "Color picking")."""
        return self.run_lock_cases("capture-pick-color", PICK_COLOR_CASES, (
            self.pick_color_click, self.pick_color_escape, self.pick_color_lock_closes, self.pick_color_locked),
            cleanup_with=self.screenshot_cleanup)

    def pick_color_unanswered(self, key):
        """The app learns nothing before the user decides."""
        start = time.monotonic()
        while time.monotonic() - start < WATCH_SECONDS:
            answer = self.screenshot_state(key)
            if answer["response"] is not None:
                raise AppError(f"the request answered {answer['response']} before any input")
            time.sleep(0.25)

    def pick_color_left(self):
        """Pictures of the screen that outlived their request."""
        left = self.app("app-screenshot-request-outputs")["names"]
        return [f"pictures of the screen were left behind: {left}"] if left else []

    def pick_color_refused(self, shared, key, detail, expected=None):
        answer = self.screenshot_answer(key, detail)
        self.screenshot_end(key, shared)
        return no_color_problems(answer, expected) + self.pick_color_left()

    def pick_color_click(self, shared, detail):
        """A real click in each half of a two-color window."""
        x, y, width, height = self.shot_window_start("target", shared)["rect"]
        stage = stage_extents(self.app("app-scene"))
        scale = self.screenshot_scale()
        picks = detail["picks"] = []
        for index, point in enumerate(((x + width // 4, y + height // 2), (x + width * 3 // 4, y + height // 2))):
            # The pointer is not part of the color: away from both points.
            self.tablet_move(x + width // 2, y + height - 20, stage)
            time.sleep(0.5)
            screen = read_ppm(self.head_frame(0, f"capture-pick-color-{index}-screen.ppm"))
            seen = list(ppm_pixel(*screen, *(round(value * scale) for value in point)))
            key = self.screenshot_open(shared, detail, "pick")
            self.tablet_move(*point, stage)
            self.pick_color_unanswered(key)
            self.tablet_click(*point, stage)
            answer = self.screenshot_answer(key, detail)
            picks.append({"point": list(point), "screen": seen, "color": answer.get("color")})
            if answer["response"] != 0 or answer.get("color") is None:
                return [f"PickColor answered {answer['response']} with color {answer.get('color')}"]
            check_color(answer["color"], seen)
            wait_for(lambda: not self.screenshot_mapped(), 10, "the color picker stayed open after the click")
            self.screenshot_end(key, shared)
            if problems := self.pick_color_left():
                return problems
        self.shot_window_stop("target", shared)
        if max(abs(a - b) for a, b in zip(picks[0]["screen"], picks[1]["screen"])) < PICK_APART:
            return [f"the two points look alike: {picks}"]
        return []

    def pick_color_escape(self, shared, detail):
        key = self.screenshot_open(shared, detail, "pick")
        self.pick_color_unanswered(key)
        self.screenshot_escape_ui()
        return self.pick_color_refused(shared, key, detail, 1)

    def pick_color_lock_closes(self, shared, detail):
        key = self.screenshot_open(shared, detail, "pick")
        self.pick_color_unanswered(key)
        shared["locked"] = True
        self.app("lock-session")
        wait_for(lambda: self.app("app-scene").get("locked") is True, 15, "session never locked")
        wait_for(lambda: not self.screenshot_mapped(), 15, "the lock left the color picker open")
        return self.pick_color_refused(shared, key, detail, 1)

    def pick_color_locked(self, shared, detail):
        # Still locked by the case before.
        if self.app("app-scene").get("locked") is not True:
            return ["the session is not locked"]
        key = self.screenshot_ask(shared, detail, "pick")
        shown = []

        def answered():
            shown.append(self.screenshot_mapped())
            return self.screenshot_state(key)["response"] is not None
        wait_for(answered, 20, "the locked request was never answered")
        problems = self.pick_color_refused(shared, key, detail)
        shown.append(self.screenshot_mapped())
        if any(shown):
            problems.append("a locked session showed the color picker")
        return problems

    # ---- V-REMOTE-LOCK --------------------------------------------------
    def run_remote_lock(self):
        """Locking the session ends RemoteDesktop grants of keyboard and pointer,
        one used by Notify* and one by EIS, and they stay ended. A grant is judged
        by what a test window receives. A locked session hands that window
        nothing, so the end of a grant is also judged by what each route answers
        (route_problems)."""
        return self.run_lock_cases("remote-lock", REMOTE_CASES, (
            self.remote_granted, self.remote_revoked, self.remote_stays_revoked, self.remote_asks_again))

    def remote_window(self, shared):
        """What the test window has received."""
        client = self.app("app-scale-state", "wayland", shared["key"])["client"]
        return {"clicks": client["clicks"], "keys": client["keys"]}

    def remote_focus_click(self, shared):
        """A real click that reaches the window, which focuses it."""
        before = self.remote_window(shared)["clicks"]

        def clicked():
            self.capture_click(shared)
            time.sleep(0.5)
            return self.remote_window(shared)["clicks"] > before
        wait_for(clicked, 10, "real input never reached the window")
        return self.remote_window(shared)

    def remote_untouched(self, shared, before, when):
        """Nothing reaches the window over SILENT_SECONDS."""
        start = time.monotonic()
        while True:
            now = self.remote_window(shared)
            if now != before:
                return [f"injected input reached the window {when}: {before} became {now}"]
            if time.monotonic() - start >= SILENT_SECONDS:
                return []
            time.sleep(0.5)

    def remote_request(self, shared, detail, name, act, action="app-screencast-remote", gate="remote-lock"):
        """One RemoteDesktop request; `act` answers its consent dialog."""
        client = shared["client"] = secrets.token_hex(8)
        shared["clients"].append(client)
        action(client) if callable(action) else self.app(action, client)

        def state():
            value = detail["client"] = self.capture_state(shared)
            return value

        def dialog():
            if state()["response"] is not None:
                raise AppError(f"{name}: a new request was answered without a consent dialog")
            return self.only_window(SHARE_APP)
        wait_for(dialog, 40, f"{name}: the GNOME consent dialog never mapped")
        self.focus_dialog(SHARE_APP, "the GNOME consent dialog")
        wait_for(lambda: any(n["name"] == REMOTE_SWITCH for n in self.share_tree()), 20,
                 f"{name}: the dialog offers no {REMOTE_SWITCH!r}")
        self.frame(f"{gate}-{name}.png")
        act()
        detail["answer"] = wait_for(lambda: (lambda value: value if value["response"] is not None else None)(state()),
                                    30, f"{name}: Start was never answered")
        return detail["answer"]

    def remote_allow(self):
        """Switch remote interaction on and Share, with real keys."""
        self.share_focus(REMOTE_SWITCH)
        self.qmp.keys("spc")
        wait_for(lambda: any(n["name"] == REMOTE_SWITCH and n.get("checked") for n in self.share_tree()), 10,
                 f"{REMOTE_SWITCH!r} never switched on")
        self.share_focus("Share")
        self.qmp.keys("ret")

    def remote_states(self, shared):
        """What the Notify* caller and the EIS caller report."""
        return {route: self.capture_state({"client": shared[route]}) for route in ("notify", "eis")}

    def remote_inject(self, shared):
        """One injection by each route's own session."""
        return {**self.app("app-screencast-inject", shared["notify"]),
                **self.app("app-screencast-inject", shared["eis"])}

    def remote_grant(self, shared, detail, name, action):
        """One granted session with keyboard and pointer: what was wrong."""
        answer = self.remote_request(shared, detail, name, self.remote_allow, action)
        if answer["response"] != 0 or answer["devices"] != 3:
            return [f"Start answered {answer['response']} with devices {answer['devices']}, not 0 with 3"]
        return []

    def remote_granted(self, shared, detail):
        rows = detail["identity"] = self.app("app-screencast-identity")
        problems = remote_identity_problems(rows)
        if problems:
            return problems
        shared["window"] = True
        window = self.app("app-scale-start", "wayland", shared["key"])["window"]["id"]
        shared["rect"] = detail["rect"] = self.pick_windows(window)["ordinary"]
        # Two sessions: the portal refuses Notify* once a session uses EIS.
        notify = detail["notify_grant"] = {}
        problems = self.remote_grant(shared, notify, "granted-notify", "app-screencast-notify")
        if problems:
            return problems
        shared["notify"] = shared["client"]
        wait_for(lambda: self.capture_state(shared)["stage"] == "injecting", 20, "the Notify caller never got ready")
        problems = self.remote_grant(shared, detail, "granted", "app-screencast-remote")
        if problems:
            return problems
        shared["eis"] = shared["client"]
        wait_for(lambda: self.capture_state(shared)["eis"] == "resumed", 20, "the caller's EIS devices never resumed")
        before = detail["before"] = self.remote_focus_click(shared)
        detail["attempt"] = self.remote_inject(shared)

        def delivered():
            now = detail["after"] = self.remote_window(shared)
            return (now["clicks"] >= before["clicks"] + 2
                    and set(INJECTED_KEYS) <= set(now["keys"][len(before["keys"]):]))
        try:
            wait_for(delivered, 10, "")
        except AppError:
            return [f"Notify and EIS input did not reach the window: {before} became {detail['after']} "
                    f"({detail['attempt']})"]
        states = self.remote_states(shared)
        if any(state["closed_at"] is not None for state in states.values()) \
                or states["eis"]["eis_disconnected_at"] is not None:
            return ["the unlocked grant was already ended"]
        return []

    def remote_revoked(self, shared, detail):
        # Both on the guest's clock, from just before the lock was asked for.
        asked = self.capture_state(shared)["now"]  # the EIS caller's
        shared["locked"] = True
        self.app("lock-session")
        wait_for(lambda: self.app("app-scene").get("locked") is True, 15, "session never locked")
        deadline = time.monotonic() + REVOKE_SECONDS
        while True:
            states = detail["after"] = self.remote_states(shared)
            # Closed counts once both sessions got it, timed by the later one.
            ends = {"closed_after": ("portal Closed", [state["closed_at"] for state in states.values()]),
                    "eis_disconnected_after": ("EIS disconnect", [states["eis"]["eis_disconnected_at"]])}
            for after, (_, seen) in ends.items():
                if None not in seen:
                    detail[after] = round(max(seen) - asked, 3)
            missing = [name for after, (name, _) in ends.items() if after not in detail]
            if not missing or time.monotonic() >= deadline:
                break
            time.sleep(0.2)
        if missing:
            return [f"the caller got no {' or '.join(missing)} {REVOKE_SECONDS} s after the lock"]
        detail["attempt"] = self.remote_inject(shared)
        problems = route_problems(detail["attempt"], "while the session was locked")
        if self.app("app-scene").get("locked") is not True:
            problems.append("the session was not locked throughout")
        return problems

    def remote_stays_revoked(self, shared, detail):
        self.capture_unlock(shared)
        before = detail["before"] = self.remote_focus_click(shared)
        detail["attempt"] = self.remote_inject(shared)
        problems = (route_problems(detail["attempt"], "after the unlock")
                    + self.remote_untouched(shared, before, "after the unlock"))
        if problems:
            return problems
        # The window still takes keys, so the silence above means something.
        key, code = REAL_KEY
        self.qmp.keys(key)
        try:
            wait_for(lambda: code in self.remote_window(shared)["keys"][len(before["keys"]):], 10, "")
        except AppError:
            return ["a real key never reached the window after the unlock"]
        return []

    def remote_asks_again(self, shared, detail):
        for client in list(shared["clients"]):
            self.pick_end(client, shared["clients"])
        answer = self.remote_request(shared, detail, "asks-again", lambda: self.qmp.keys("esc"))
        self.pick_end(shared["client"], shared["clients"])
        if answer["response"] == 0 or answer["devices"]:
            return [f"Start answered {answer['response']} with devices {answer['devices']} after Escape"]
        return []

    # ---- V-REMOTE-KEYSYM ------------------------------------------------
    def run_remote_keysym(self):
        """A consented RemoteDesktop keyboard types by keysym into a real
        window, holding Shift only while a keysym needs it, and nothing once
        its session is closed."""
        return self.run_lock_cases("remote-keysym", KEYSYM_CASES, (
            self.keysym_granted, self.keysym_types, self.keysym_closed_refuses))

    def keysym_typed(self, shared):
        """[keyval, modifiers] of every key the test window has been given."""
        return self.app("app-scale-state", "wayland", shared["key"])["client"]["typed"]

    def keysym_real_key(self, shared, detail, when):
        """A key typed for real reaches the window with no modifier held."""
        before = len(self.keysym_typed(shared))
        self.qmp.keys(REAL_KEY[0])
        try:
            wait_for(lambda: len(self.keysym_typed(shared)) > before, 10, "")
        except AppError:
            return [f"a real key never reached the window {when}"]
        received = detail["real_key"] = self.keysym_typed(shared)[before:]
        if received != [REAL_TYPED]:
            return [f"a real key {when} arrived as {received}, not {[REAL_TYPED]}: a key or modifier is held"]
        return []

    def keysym_granted(self, shared, detail):
        rows = detail["identity"] = self.app("app-screencast-identity")
        problems = remote_identity_problems(rows)
        if problems:
            return problems
        shared["window"] = True
        window = self.app("app-scale-start", "wayland", shared["key"])["window"]["id"]
        shared["rect"] = detail["rect"] = self.pick_windows(window)["ordinary"]
        answer = self.remote_request(shared, detail, "granted", self.remote_allow,
                                     "app-screencast-keysym", "remote-keysym")
        if answer["response"] != 0 or answer["devices"] != 1:
            return [f"Start answered {answer['response']} with devices {answer['devices']}, not 0 with 1"]
        wait_for(lambda: self.capture_state(shared)["stage"] == "injecting", 20, "the keysym caller never got ready")
        return []

    def keysym_types(self, shared, detail):
        self.remote_focus_click(shared)
        before = len(self.keysym_typed(shared))
        answers = detail["attempt"] = self.app("app-screencast-inject", shared["client"])
        refused = {call: error for call, error in answers["keysym"].items() if error}
        if refused or set(answers["keysym"]) != set(KEYSYM_CALLS):
            return [f"the portal refused or skipped calls of a granted session: {answers['keysym']}"]

        def characters():
            received = detail["received"] = self.keysym_typed(shared)[before:]
            # Shift's own press is a key of its own, not a character.
            return [key for key in received if key[0] != SHIFT_L]
        try:
            wait_for(lambda: len(characters()) >= len(KEYSYM_TYPED), 10, "")
        except AppError:
            pass  # compared below
        typed = detail["typed"] = characters()
        if typed != KEYSYM_TYPED:
            return [f"the window received {detail['received']}, not the keys and modifiers {KEYSYM_TYPED}"]
        return self.keysym_real_key(shared, detail, "after the keysyms")

    def keysym_closed_refuses(self, shared, detail):
        self.app("app-screencast-close-session", shared["client"])
        before = self.remote_window(shared)
        answers = detail["attempt"] = self.app("app-screencast-inject", shared["client"])
        problems = []
        live = unrefused(answers["keysym"], KEYSYM_CALLS)
        if live:
            problems.append(f"the portal did not refuse {', '.join(live)} after Close: {answers['keysym']}")
        problems += self.remote_untouched(shared, before, "after Close")
        # The window still takes keys, so the silence above means something.
        return problems or self.keysym_real_key(shared, detail, "after Close")

    # ---- V-REMOTE-TOUCH -------------------------------------------------
    def run_remote_touch(self):
        """A consented RemoteDesktop touchscreen puts one contact down, moves
        and lifts it on a real window by NotifyTouch*, and touches nothing once
        its session is closed."""
        return self.run_lock_cases("remote-touch", TOUCH_CASES, (
            self.touch_granted, self.touch_delivered, self.touch_closed_refuses))

    def touch_window(self, shared):
        """What the test window has been given, and whether it has touch."""
        client = self.app("app-scale-state", "wayland", shared["key"])["client"]
        return {name: client[name] for name in ("clicks", "keys", "touches", "touch_seat")}

    def touch_allow(self):
        """Switch remote interaction on, choose the monitor and Share."""
        self.share_focus(REMOTE_SWITCH)
        self.qmp.keys("spc")
        wait_for(lambda: any(n["name"] == REMOTE_SWITCH and n.get("checked") for n in self.share_tree()), 10,
                 f"{REMOTE_SWITCH!r} never switched on")
        self.share_monitor()

    def touch_granted(self, shared, detail):
        rows = detail["identity"] = self.app("app-screencast-identity")
        problems = remote_identity_problems(rows)
        if problems:
            return problems
        shared["window"] = True
        window = self.app("app-scale-start", "wayland", shared["key"])["window"]["id"]
        x, y, width, height = shared["rect"] = detail["rect"] = self.pick_windows(window)["ordinary"]
        # Where the contact goes down, on screen and so also in the window.
        at = shared["at"] = (width // 4, height // 4)
        answer = self.remote_request(shared, detail, "granted", self.touch_allow,
                                     lambda client: self.app("app-screencast-touch", client,
                                                             str(x + at[0]), str(y + at[1])), "remote-touch")
        streams = len(answer["streams"] or [])
        if (answer["response"], answer["devices"], streams) != (0, 4, 1):
            return [f"Start answered {answer['response']} with devices {answer['devices']} and {streams} streams, "
                    "not 0 with 4 and 1"]
        wait_for(lambda: self.capture_state(shared)["stage"] == "injecting", 20, "the touch caller never got ready")
        return []

    def touch_inject(self, shared, detail):
        """One contact by the caller: what was wrong with the portal's answers."""
        answers = detail["attempt"] = self.app("app-screencast-inject", shared["client"])
        refused = {call: error for call, error in answers["touch"].items() if error}
        if refused or set(answers["touch"]) != set(TOUCH_CALLS):
            return [f"the portal refused or skipped calls of a granted session: {answers['touch']}"]
        return []

    def touch_delivered(self, shared, detail):
        # The first NotifyTouchDown makes the seat's touchscreen, so its contact
        # can arrive before the window has bound wl_touch: it is not judged.
        problems = self.touch_inject(shared, detail.setdefault("priming", {}))
        if problems:
            return problems
        try:
            wait_for(lambda: self.touch_window(shared)["touch_seat"], 10, "")
        except AppError:
            return ["the window never had a touchscreen"]
        time.sleep(TOUCH_SETTLE)
        before = len(self.touch_window(shared)["touches"])
        problems = self.touch_inject(shared, detail)
        if problems:
            return problems
        x, y = shared["at"]
        expected = [["begin", x, y], ["update", x + TOUCH_MOVE, y + TOUCH_MOVE],
                    ["end", x + TOUCH_MOVE, y + TOUCH_MOVE]]

        def arrived():
            received = detail["received"] = self.touch_window(shared)["touches"][before:]
            return [event[0] for event in received] == [event[0] for event in expected] \
                and all(abs(a - b) <= 1 for got, want in zip(received, expected) for a, b in zip(got[1:], want[1:]))
        try:
            wait_for(arrived, 10, "")
        except AppError:
            return [f"the window received {detail['received']}, not {expected}"]
        return []

    def touch_closed_refuses(self, shared, detail):
        # Input only: the seat rightly loses touch a second after Close.
        def given():
            window = self.touch_window(shared)
            return {name: window[name] for name in ("clicks", "keys", "touches")}
        # From before Close, which would lift a contact still held.
        before = detail["before"] = given()
        self.app("app-screencast-close-session", shared["client"])
        answers = detail["attempt"] = self.app("app-screencast-inject", shared["client"])
        problems = []
        live = unrefused(answers["touch"], TOUCH_CALLS)
        if live:
            problems.append(f"the portal did not refuse {', '.join(live)} after Close: {answers['touch']}")
        start = time.monotonic()
        while True:
            now = detail["after"] = given()
            if now != before:
                return problems + [f"injected input reached the window after Close: {before} became {now}"]
            if time.monotonic() - start >= SILENT_SECONDS:
                break
            time.sleep(0.5)
        if problems:
            return problems
        # The window still takes input, so the silence above means something.
        self.remote_focus_click(shared)
        return []

    # ---- V-REMOTE-CLIPBOARD ---------------------------------------------
    def run_remote_clipboard(self):
        """A consented RemoteDesktop session's clipboard hands text to a real
        GTK 4 window and takes the window's text, and its closed session is
        refused and leaves the window's clipboard alone."""
        return self.run_lock_cases("remote-clipboard", CLIPBOARD_CASES, (
            self.clipboard_granted, self.clipboard_to_local, self.clipboard_to_remote,
            self.clipboard_closed_refuses), cleanup_with=self.clipboard_cleanup)

    def clipboard_cleanup(self, shared):
        failures = self.capture_cleanup(shared)
        if shared.get("app"):
            try:
                self.app("app-x11-app-stop", "wayland", shared["key"])
            except (RuntimeError, OSError) as error:
                failures.append(f"cleanup: {error}")
        return failures

    def clipboard_window(self, shared):
        """The test window's state: its copy, its pastes, and the focus."""
        return self.app("app-x11-app-state", "wayland", shared["key"])

    def clipboard_focus(self, shared):
        """A real click gives the window the focus the consent dialog took."""
        def focused():
            value = self.clipboard_window(shared)
            return value if value["window"] and value["scene"]["focused"] == value["window"]["id"] else None
        value = focused()
        if value is None:
            self.qmp.click(*(int(v) for v in center(self.clipboard_window(shared)["window"]["rect"])))
            value = wait_for(focused, 10, "a real click never focused the test window")
        return value["client"]

    def clipboard_paste(self, shared, detail, key):
        """A real `v` in the focused window: what it pasted."""
        pasted = len(self.clipboard_focus(shared)["pasted"])
        self.qmp.keys("v")
        try:
            wait_for(lambda: len(self.clipboard_window(shared)["client"]["pasted"]) > pasted, 15, "")
        except AppError:
            return None
        detail[key] = self.clipboard_window(shared)["client"]["pasted"][pasted:]
        return detail[key]

    def clipboard_granted(self, shared, detail):
        rows = detail["identity"] = self.app("app-screencast-identity")
        problems = remote_identity_problems(rows)
        if problems:
            return problems
        shared["app"] = True
        detail["window"] = self.app("app-x11-app-start", "wayland", shared["key"], timeout=60)["window"]
        answer = self.remote_request(shared, detail, "granted", self.remote_allow,
                                     "app-screencast-clipboard", "remote-clipboard")
        if (answer["response"], answer["devices"], answer.get("clipboard_enabled")) != (0, 1, True):
            return [f"Start answered {answer['response']} with devices {answer['devices']} and clipboard_enabled "
                    f"{answer.get('clipboard_enabled')}, not 0 with 1 and true"]
        wait_for(lambda: self.capture_state(shared)["stage"] == "injecting", 20, "the clipboard caller never got ready")
        return []

    def clipboard_to_local(self, shared, detail):
        text = CLIPBOARD_TEXT.format(shared["client"])
        self.clipboard_focus(shared)
        attempt = detail["attempt"] = self.app("app-screencast-inject", shared["client"])
        if attempt["offer"] != {"SetSelection": None}:
            return [f"the portal refused SetSelection of a granted session: {attempt['offer']}"]
        pasted = self.clipboard_paste(shared, detail, "pasted")
        try:  # the caller ends the transfer after the window has its text
            wait_for(lambda: self.capture_state(shared)["served"], 10, "")
        except AppError:
            pass  # judged below
        state = detail["state"] = self.capture_state(shared)
        if pasted is None:
            return [f"the window's paste of the session's selection never finished: {state['transfers']}"]
        problems = []
        if pasted != [text]:
            problems.append(f"the window pasted {pasted}, not the session's {text!r}")
        served = [(row["mime"], row["ok"], row["error"]) for row in state["served"]]
        if not state["transfers"] or served != [(CLIPBOARD_MIME, True, None)]:
            problems.append(f"SelectionTransfer, SelectionWrite and SelectionWriteDone ended as {served} "
                            f"for the transfers {state['transfers']}")
        return problems

    def clipboard_to_remote(self, shared, detail):
        self.clipboard_focus(shared)
        before = self.capture_state(shared)["owners"]
        copied = self.clipboard_window(shared)["client"]["copied"]
        self.qmp.keys("c")
        text = wait_for(lambda: (lambda c: c if c != copied else None)(self.clipboard_window(shared)["client"]["copied"]),
                        10, "a real key never made the window copy")
        detail["copied"] = text
        try:
            detail["owner"] = wait_for(lambda: (lambda o: o[-1] if len(o) > len(before) else None)(
                self.capture_state(shared)["owners"]), 15, "")
        except AppError:
            return ["the session was never told of the window's selection (SelectionOwnerChanged)"]
        problems = []
        if detail["owner"]["session_is_owner"] is not False or CLIPBOARD_MIME not in detail["owner"]["mime_types"]:
            problems.append(f"SelectionOwnerChanged said {detail['owner']}, not another owner with {CLIPBOARD_MIME}")
        read = detail["attempt"] = self.app("app-screencast-read", shared["client"])["read"]
        if read["SelectionRead"] is not None or read["text"] != text:
            problems.append(f"SelectionRead returned {read}, not the window's {text!r}")
        return problems

    def clipboard_closed_refuses(self, shared, detail):
        copied = self.clipboard_window(shared)["client"]["copied"]
        before = detail["before"] = self.capture_state(shared)
        self.app("app-screencast-close-session", shared["client"])
        answers = detail["attempt"] = self.app("app-screencast-probe", shared["client"])["probe"]
        problems = []
        live = unrefused(answers, CLIPBOARD_CALLS)
        if live:
            problems.append(f"the portal did not refuse {', '.join(live)} after Close: {answers}")
        pasted = self.clipboard_paste(shared, detail, "pasted")
        after = detail["after"] = self.capture_state(shared)
        if after["transfers"] != before["transfers"]:
            problems.append(f"the compositor asked a closed session for data: {after['transfers']}")
        # The window's own text is still what it pastes, so the calls changed nothing.
        if pasted != [copied]:
            problems.append(f"the window pasted {pasted} after Close, not its own {copied!r}")
        return problems

    # ---- a portal service's own dialog ----------------------------------
    def only_window(self, app_id):
        """(scene, window) for the app's one mapped window, else None."""
        scene = self.app("app-scene")
        windows = [w for w in scene["windows"] if w.get("app_id") == app_id]
        return (scene, windows[0]) if len(windows) == 1 else None

    def focus_dialog(self, app_id, what):
        """The service's dialog, mapped and holding the keyboard."""
        scene, window = wait_for(lambda: self.only_window(app_id), 40, f"{what} never mapped")
        if scene["focused"] != window["id"]:
            # Its title, between its two header buttons. The dialog has no
            # parent, so focus-stealing prevention may leave it unfocused.
            x, y, width, _ = window["rect"]
            self.qmp.click(int(x + width / 2), int(y + 24))
        wait_for(lambda: (lambda found: found and found[0]["focused"] == found[1]["id"])(self.only_window(app_id)),
                 10, f"{what} never took the focus")

    # ---- V-GLOBAL-SHORTCUTS ---------------------------------------------
    def shortcuts(self, action, *args, timeout=60):
        return self.app(f"app-shortcuts-{action}", *args, timeout=timeout)

    def shortcut_event(self, role, key, names, skip, message, timeout=30):
        """The caller's first event called one of `names` after its first `skip`."""
        def seen():
            events = self.shortcuts("state", role, key)["events"][skip:]
            return next((event for event in events if event["event"] in names), None)
        return wait_for(seen, timeout, message)

    def provider_window(self):
        return self.only_window(SHORTCUT_PROVIDER)

    def provider_dialog(self):
        self.focus_dialog(SHORTCUT_PROVIDER, "GNOME Settings' shortcut dialog")

    def tree(self, consent=False):
        """The provider's (or the shell question's) controls; none while it
        is still registering with AT-SPI or has just gone."""
        try:
            if consent:
                return [n for n in self.app("gates-a11y")["nodes"] if n.get("toplevel") == CONSENT_TITLE]
            return self.shortcuts("tree")["nodes"]
        except AppError:
            return []

    def activate(self, name, consent=False):
        """Tab to the control called `name` and press Enter."""
        wait_for(lambda: any(n["name"] == name for n in self.tree(consent)), 20, f"no {name!r} control showing")
        for _ in range(12):
            if focus_is(self.tree(consent), name):
                self.qmp.keys("ret")
                return
            self.qmp.keys("tab")
            time.sleep(0.2)
        raise AppError(f"Tab never focused {name!r}")

    def press_chord(self, role, key, letter):
        """Hold and release Ctrl+Alt+letter; the activations the caller then had."""
        def activations():
            return [event for event in self.shortcuts("state", role, key)["events"]
                    if event["event"] in ("Activated", "Deactivated")]
        skip = len(activations())
        held = []
        try:
            for code in ("ctrl", "alt", letter):
                self.key(code, True)
                held.append(code)
            time.sleep(0.4)
            down = activations()[skip:]
        finally:
            for code in reversed(held):
                self.key(code, False)
        if any(event["event"] == "Deactivated" for event in down):
            raise AppError(f"Ctrl+Alt+{letter} was reported released while held")
        time.sleep(1)
        return activations()[skip:]

    def expect_chords(self, role, key, session, live, dead):
        """Ctrl+Alt+`live` reaches the session; Ctrl+Alt+`dead` reaches nobody."""
        problem = chord_problem(self.press_chord(role, key, live), session)
        if problem:
            raise AppError(f"Ctrl+Alt+{live}: {problem}")
        stray = self.press_chord(role, key, dead)
        if stray:
            raise AppError(f"Ctrl+Alt+{dead}, not bound, delivered {stray}")

    def expect_binding(self, role, key, bound, letter):
        """The portal's answer and the saved binding are both Ctrl+Alt+letter."""
        rows = bound["shortcuts"]
        if [row["id"] for row in rows] != [SHORTCUT_ID] or accelerators(rows[0]["trigger"]) != [chord(letter)]:
            raise AppError(f"the portal reported {rows}, not {SHORTCUT_ID} on Ctrl+Alt+{letter}")
        # dconf commits after the provider's answer.
        wait_for(lambda: accelerators(self.shortcuts("state", role, key)["persisted"]) == [chord(letter)], 10,
                 f"GNOME Settings never saved Ctrl+Alt+{letter} for the {role} app")

    def shortcut_identity(self):
        rows = self.shortcuts("identity")
        problems = shortcut_identity_problems(rows)
        if problems:
            raise AppError("; ".join(problems))
        return rows

    def shortcut_caller(self, role, evidence, case):
        """One caller, native or Flatpak, through the real portal. `case` runs
        one step, and records it as passed or failed."""
        asked, rebound = SHORTCUT_KEYS[role]
        running = []

        def start():
            key = secrets.token_hex(8)
            running.append(key)
            self.shortcuts("start", role, key, asked)
            session = self.shortcut_event(role, key, ("session", "refused"), 0, "the portal never answered CreateSession")
            if session["event"] != "session" or session["response"] != 0:
                raise AppError(f"the portal refused the {role} caller: {session}")
            if self.shortcuts("state", role, key)["sandboxed"] != (role == "flatpak"):
                raise AppError(f"the {role} caller's Flatpak sandbox is not as expected")
            return key, session["session"]

        def stop(key):
            evidence.setdefault("callers", []).append(self.shortcuts("state", role, key))
            self.shortcuts("stop", role, key)
            running.remove(key)

        def bound(key):
            return self.shortcut_event(role, key, ("bound",), 0, "the portal never answered BindShortcuts")

        def cancel():
            key, _ = start()
            before = self.shortcuts("state", role, key)["persisted"]
            if accelerators(before):
                raise AppError(f"the {role} app already had a saved binding: {before}")
            self.provider_dialog()
            self.frame(f"global-shortcuts-{role}-dialog.png")
            self.qmp.keys("esc")
            answer = bound(key)
            if answer["response"] == 0 or answer["shortcuts"]:
                raise AppError(f"cancel answered {answer}")
            stray = self.press_chord(role, key, asked)
            if stray:
                raise AppError(f"a cancelled shortcut delivered {stray}")
            saved = self.shortcuts("state", role, key)["persisted"]
            if accelerators(saved):
                raise AppError(f"cancel saved {saved}")
            stop(key)

        def add():
            key, session = start()
            self.provider_dialog()
            evidence["identity"] = self.shortcut_identity()
            self.activate("Add")
            answer = bound(key)
            if answer["response"] != 0:
                raise AppError(f"Add answered {answer}")
            self.expect_binding(role, key, answer, asked)
            self.expect_chords(role, key, session, asked, rebound)
            return key, session

        def rebind(key, session):
            skip = len(self.shortcuts("state", role, key)["events"])
            self.shortcuts("configure", role, key)
            self.provider_dialog()
            self.activate(SHORTCUT_TEXT)
            wait_for(lambda: any("Enter new keyboard shortcut" in n["name"] for n in self.tree()), 15,
                     "GNOME Settings' shortcut editor never opened")
            # The editor asks to inhibit system shortcuts after 100 ms; the
            # shell's question appears unless the user already answered it.
            deadline = time.monotonic() + 4
            while not self.consent_open() and time.monotonic() < deadline:
                time.sleep(0.3)
            evidence["inhibit_question"] = self.consent_open()
            if evidence["inhibit_question"]:
                self.activate("Allow", consent=True)
                wait_for(lambda: not self.consent_open(), 10, "the shortcut-inhibit question never closed")
                self.provider_dialog()
            self.qmp.keys("ctrl", "alt", rebound)
            self.frame(f"global-shortcuts-{role}-editor.png")
            self.activate("Done")
            wait_for(lambda: not any(n["name"] == "Done" for n in self.tree()), 10, "the shortcut editor never closed")
            self.activate("Add")
            changed = self.shortcut_event(role, key, ("changed",), skip, "no ShortcutsChanged after rebinding")
            self.expect_binding(role, key, changed, rebound)
            self.expect_chords(role, key, session, rebound, asked)

        def restored(what):
            """A new caller gets the saved binding back, and nobody is asked."""
            key, session = start()

            def answered():
                if self.provider_window():
                    raise AppError(f"{what} asked the user to add the saved shortcut again")
                return next((e for e in self.shortcuts("state", role, key)["events"] if e["event"] == "bound"), None)
            answer = wait_for(answered, 30, f"BindShortcuts never answered after {what}")
            if answer["response"] != 0:
                raise AppError(f"BindShortcuts answered {answer} after {what}")
            self.expect_binding(role, key, answer, rebound)
            self.expect_chords(role, key, session, rebound, asked)
            return key

        def app_restart(key):
            stop(key)
            return restored("the app restart")

        def service_restart(key):
            # The caller's session is live while its portal, backend and
            # provider go away.
            before = self.shortcut_identity()
            self.shortcuts("restart", timeout=120)
            stop(key)
            key = restored("the service restart")
            after = evidence["restarted_identity"] = self.shortcut_identity()
            same = [name for name in SHORTCUT_BINARIES
                    if (before[name]["pid"], before[name]["start_ticks"])
                    == (after[name]["pid"], after[name]["start_ticks"])]
            if same:
                raise AppError(f"{same} still the same process after the service restart")
            stop(key)

        try:
            case(role, "cancel", cancel)
            key, session = case(role, "add", add)
            case(role, "rebind", lambda: rebind(key, session))
            key = case(role, "app-restart", lambda: app_restart(key))
            case(role, "service-restart", lambda: service_restart(key))
        finally:
            for key in list(running):
                stop(key)

    def consent_open(self):
        return consent_shown(self.app("app-scene"))

    def run_shortcuts(self):
        """The GlobalShortcuts portal for a native and a Flatpak caller, and
        for a host process the portal cannot name. A case a failure kept from
        running stays unmeasured."""
        failures = []
        cases = [{"role": role, "case": name, "result": "unmeasured"}
                 for role, names in SHORTCUT_CASES.items() for name in names]
        evidence = {"cases": cases, "native": {}, "flatpak": {}}

        def case(role, name, step):
            row = next(r for r in cases if (r["role"], r["case"]) == (role, name))
            try:
                result = step()
            except (AppError, KeyError, TypeError) as error:
                row.update(result="failed", error=f"{type(error).__name__}: {error}")
                raise AppError(f"{role} {name}: {error}") from error
            row["result"] = "passed"
            return result

        def unidentified():
            key = secrets.token_hex(8)
            self.shortcuts("start", "unidentified", key, "y")
            try:
                answer = evidence["unidentified"] = self.shortcut_event(
                    "unidentified", key, ("session", "refused"), 0, "the portal never answered CreateSession")
            finally:
                self.shortcuts("stop", "unidentified", key)
            if answer["event"] != "refused" or "NotAllowed" not in answer["error"]:
                raise AppError(f"a host process without an app ID was not refused: {answer}")

        try:
            evidence["install"] = self.shortcuts("install", timeout=400)
            steps = [lambda: case("unidentified", "refused", unidentified)]
            steps += [lambda role=role: self.shortcut_caller(role, evidence[role], case) for role in SHORTCUT_KEYS]
            for number, step in enumerate(steps):
                try:
                    step()
                except AppError as error:
                    failures.append(str(error))
                    self.frame(f"global-shortcuts-failure-{number}.png")
                    # Leave no question or dialog behind for the next caller.
                    for _ in range(3):
                        if not self.consent_open() and not self.provider_window():
                            break
                        self.qmp.keys("esc")
                        time.sleep(1)
        except AppError as error:
            failures.append(str(error))
        finally:
            self.save("global-shortcuts.json", evidence)
        return failures

    # ---- V-SWITCH-MONITOR ------------------------------------------------
    def key(self, name, down):
        """One QEMU keyboard event: a key held down or released."""
        self.qmp.cmd("input-send-event", events=[{"type": "key", "data": {
            "down": down, "key": {"type": "qcode", "data": name}}}])
        time.sleep(0.05)

    def switch_to(self, target, current, has_builtin, steps):
        """Hold Super, press P until `target` is selected, check the popup is
        up, release Super (the choice applies on the modifier's release) and
        wait for GetCurrentState to show it. Returns failures."""
        problem = mirror_problem if target == "Mirror" else join_problem
        presses = switch_presses(target, current, has_builtin)
        record = {"target": target, "after": current, "presses": presses}
        steps.append(record)
        held = False
        try:
            self.key("meta_l", True)
            held = True
            self.key("p", True)
            self.key("p", False)
            try:
                opened = wait_for(lambda: (lambda s: s if popup_open(s) else None)(self.app("app-scene")),
                                  10, f"Super+P did not open the switch-monitor popup for {target}")
            except AppError as error:
                record["no_popup"] = self.app("app-scene")
                self.frame(f"switch-monitor-{target.split()[0].lower()}-nopopup.png")
                return [str(error)]
            record["popup"] = [layer for layer in opened["layers"] if layer["namespace"] == SWITCH_POPUP]
            for _ in range(presses - 1):
                self.key("p", True)
                self.key("p", False)
            time.sleep(0.6)  # past POPUP_DELAY, so the frame shows it
            self.frame(f"switch-monitor-{target.split()[0].lower()}-popup.png")
            if not popup_open(self.app("app-scene")):
                return [f"the switch-monitor popup closed before Super was released ({target})"]
        finally:
            if held:
                self.key("meta_l", False)
        last = {}

        def applied():
            scene, display = self.app("app-scene"), self.app("app-display")
            last.update(scene=scene, display=display, problem=problem(display))
            if popup_open(scene) or last["problem"]:
                return None
            return scene, display
        try:
            scene, display = wait_for(applied, 30, f"{target} never applied", interval=1)
        except AppError as error:
            record["failure"] = last
            self.frame(f"switch-monitor-{target.split()[0].lower()}-unapplied.png")
            return [f"{error}: {last.get('problem') or 'the popup stayed open'}"]
        record["applied"] = display
        self.frame(f"switch-monitor-{target.split()[0].lower()}.png")
        if scene["display_config"]["awaiting_confirmation"]:
            return [f"{target} asks to keep the changes; the popup applies a temporary configuration"]
        return []

    def run_switch_monitor(self):
        failures = []
        steps = []
        evidence = {"steps": steps}
        try:
            self.set_head(1, *SECOND, x=TOPLEVEL[0], y=0)
            evidence["plugged"] = wait_for(
                lambda: (lambda d: d if len(d["monitors"]) == 2 and len(d["logical"]) == 2 else None)(
                    self.app("app-display")),
                45, "the hotplugged second output never joined the layout", interval=1)
            # The compositor tells the shell it may switch on the same tick.
            time.sleep(1)
            builtin = any(m["builtin"] for m in evidence["plugged"]["monitors"])
            # The hotplug layout is no switch choice: Mirror first, then back.
            failures = self.switch_to("Mirror", None, builtin, steps)
            if not failures:
                failures = self.switch_to("Join Displays", "Mirror", builtin, steps)
        except (AppError, KeyError, TypeError) as error:
            failures.append(f"{type(error).__name__}: {error}")
        finally:
            try:
                self.set_head(1, 0, 0)
                evidence["unplugged"] = wait_for(
                    lambda: (lambda d: d if len(d["monitors"]) == 1 else None)(self.app("app-display")),
                    45, "the second output never left the layout", interval=1)
            except AppError as error:
                failures.append(f"unplug: {error}")
            self.save("switch-monitor.json", evidence)
        return failures

    # ---- V-IME -----------------------------------------------------------
    def ime_state(self):
        return self.app("app-ime-state", self.ime_key)

    def ime_wait(self, steps, name, predicate, message, timeout=10):
        """The first state for which `predicate` holds, kept as steps[name];
        a failure reports what the field and the engine last held."""
        def reached():
            steps[name] = value = self.ime_state()
            return value if predicate(value) else None
        try:
            return wait_for(reached, timeout, message, interval=0.3)
        except AppError as error:
            last = steps.get(name) or {}
            raise AppError(f"{error} (field {last.get('client')}, engine {last.get('engine')})") from error

    def ime_compose(self, steps):
        """Pinyin waits in the field's preedit; Space commits the hanzi."""
        # The caret reaches IBus once the field's input method is active.
        # The keys below decide, so a miss here is only recorded.
        try:
            self.ime_wait(steps, "active", lambda v: v["engine"]["cursor"] is not None
                          and inside(v["engine"]["cursor"][:2], v["window"]["rect"]), "no caret yet")
        except AppError as error:
            steps["inactive"] = str(error)
        for letter in "nihao":
            self.qmp.keys(letter)
        self.ime_wait(steps, "preedit", lambda v: (v["client"]["preedit"], v["client"]["text"]) == ("nihao", ""),
                      "typed pinyin did not wait in the field's preedit")
        self.frame("ime-preedit.png")
        self.qmp.keys("spc")
        self.ime_wait(steps, "committed", lambda v: (v["client"]["preedit"], v["client"]["text"]) == ("", "你好"),
                      "Space did not commit 你好")

    def ime_surrounding(self, steps):
        """The engine reads the field in characters and deletes from it."""
        self.ime_wait(steps, "surrounding", lambda v: v["engine"]["surrounding"] == ["你好", 2, 2],
                      "the engine never got the surrounding text 你好 with the cursor after 2 characters")
        self.qmp.keys("f2")
        self.ime_wait(steps, "deleted", lambda v: v["client"]["text"] == "你|你好|2"
                      and v["engine"]["surrounding"] == ["你|你好|2", 6, 6],
                      "F2 did not delete the character before the cursor and commit what the engine read")

    def ime_caret(self, steps):
        """IBus's caret is global and follows the window without typing."""
        before = steps["placed"] = self.ime_state()
        caret, rect = before["engine"]["cursor"], before["window"]["rect"]
        if caret is None or not inside(caret[:2], rect) or caret[3] <= 0:
            raise AppError(f"IBus has the text cursor at {caret}, outside the window {rect}")
        x, y = center(rect)
        self.super_drag((x, y), (x + IME_MOVE[0], y + IME_MOVE[1]), stage_extents(before["scene"]))

        def moved(value):
            # The tablet's rounding may cost a pixel; the caret may not.
            by = [now - then for now, then in zip(value["window"]["rect"][:2], rect[:2])]
            return by if all(abs(have - want) <= 2 for have, want in zip(by, IME_MOVE)) else None
        after = self.ime_wait(steps, "dragged", moved, f"the window at {rect} did not move by {IME_MOVE}")
        dx, dy = moved(after)
        expected = [caret[0] + dx, caret[1] + dy, *caret[2:]]
        self.ime_wait(steps, "followed", lambda v: v["engine"]["cursor"] == expected,
                      f"IBus's text cursor did not follow the window to {expected}")

    def ime_candidate(self):
        """The three candidates as the shell shows them, by name; None while
        any is missing or the popup is not in the accessibility tree yet."""
        try:
            nodes = self.app("gates-a11y", CANDIDATES_TITLE)["nodes"]
        except AppError:
            return None
        rows = {n["name"]: n["extents"] for n in nodes if n["name"] in CANDIDATES}
        return rows if len(rows) == len(CANDIDATES) else None

    def ime_candidates(self, steps):
        """The shell draws the engine's candidates; a click commits one."""
        for letter in "ni":
            self.qmp.keys(letter)
        try:
            value = self.ime_wait(steps, "candidates", lambda v: v["client"]["preedit"] == "ni"
                                  and candidates_problem(v) is None, "no candidate popup under the text cursor")
        except AppError as error:
            raise AppError(f"{candidates_problem(steps['candidates'])}: {error}") from error
        rows = steps["rows"] = wait_for(self.ime_candidate, 15, f"the candidate popup never showed {CANDIDATES}")
        self.frame("ime-candidates.png")
        popup = next(layer["rect"] for layer in value["scene"]["layers"] if layer["namespace"] == CANDIDATES_LAYER)
        x, y = center(rows["尼"])
        self.tablet_click(popup[0] + x, popup[1] + y, stage_extents(value["scene"]))
        done = self.ime_wait(
            steps, "chosen", lambda v: v["client"]["text"] == "你|你好|2尼"
            and not any(layer.get("namespace") == CANDIDATES_LAYER for layer in v["scene"]["layers"] or ()),
            "clicking 尼 did not commit it and close the popup")
        if [click[:2] for click in done["engine"]["clicked"]] != [[1, 1]]:
            raise AppError(f"the engine heard clicks {done['engine']['clicked']}, not one of candidate 1 with button 1")
        if done["scene"]["focused"] != done["window"]["id"]:
            raise AppError("clicking a candidate took the focus from the text field")

    def run_ime(self):
        """The installed IBus composes in a GTK app: each step types into the
        field the one before left, so the first failure ends the gate."""
        self.ime_key = secrets.token_hex(8)
        failures, steps = [], {}
        try:
            steps["started"] = self.app("app-ime-start", self.ime_key, timeout=110)
            failures.extend(ime_identity_problems(steps["started"]["identity"]))
            for name, step in (("compose", self.ime_compose), ("surrounding", self.ime_surrounding),
                               ("caret", self.ime_caret), ("candidates", self.ime_candidates)):
                try:
                    step(steps)
                except AppError as error:
                    failures.append(f"{name}: {error}")
                    self.frame("ime-failure.png")
                    break
        except (AppError, KeyError, TypeError, ValueError, OSError, RuntimeError) as error:
            failures.append(f"{type(error).__name__}: {error}")
        finally:
            try:
                steps["stopped"] = self.app("app-ime-stop", self.ime_key, timeout=80)
            except AppError as error:
                failures.append(f"stop: {error}")
            self.save("ime.json", steps)
        return failures

    # ---- V-SHORTCUT-INHIBIT and V-VIEWPORTER ------------------------------
    def held_wait(self, steps, name, client, predicate, message, timeout=10):
        """The client's first state for which `predicate` holds, kept as
        steps[name]; a failure reports what the client last printed."""
        def reached():
            steps[name] = value = self.app("app-client-state", *client)
            failed = next((line for line in value["output"] if line.startswith("FAIL")), None)
            if failed:
                raise AppError(failed)
            return value if predicate(value) else None
        try:
            return wait_for(reached, timeout, message, interval=0.3)
        except AppError as error:
            last = steps.get(name) or {}
            raise AppError(f"{error} (alive {last.get('alive')}, output {last.get('output')})") from error

    def held_watch(self, steps, name, client):
        """What the client and the shell do for WATCH_SECONDS, one row a look."""
        rows = steps[name] = []
        end = time.monotonic() + WATCH_SECONDS
        while True:
            value = self.app("app-client-state", *client)
            rows.append({"t": round(WATCH_SECONDS - end + time.monotonic(), 2), "alive": value["alive"],
                         "output": value["output"], "question": consent_shown(value["scene"]),
                         "overview_open": value["scene"]["overview_open"], "focused": value["scene"]["focused"]})
            if time.monotonic() >= end:
                break
            time.sleep(0.3)
        if not all(row["alive"] for row in rows):
            raise AppError(f"the client exited: {rows[-1]['output']}")
        return rows

    def held_leftovers(self, app_ids):
        """What of a gate is still on screen: the next needs a quiet session."""
        scene = self.app("app-scene")
        left = [f"window {w['id']} of {w['app_id']}" for w in scene["windows"] or () if w.get("app_id") in app_ids]
        if consent_shown(scene):
            left.append("the shortcut-inhibit question")
        if scene["overview_open"] is not False:
            left.append("the overview")
        return left

    def held_settle(self):
        """Close a question or an overview that a failed step left open."""
        for _ in range(3):
            scene = self.app("app-scene")
            if not consent_shown(scene) and scene["overview_open"] is False:
                return
            self.qmp.keys("esc")
            time.sleep(1)

    def held_cleanup(self, failures, clients, app_ids):
        """Answer a question and close an overview a failure left, end every
        client with all it installed, and check that nothing is left."""
        def step(what, act):
            try:
                act()
            except (KeyError, TypeError, ValueError, OSError, RuntimeError) as error:
                failures.append(f"{what}: {error}")

        def clean():
            last = []

            def gone():
                last[:] = self.held_leftovers(app_ids)
                return not last
            try:
                wait_for(gone, 10, "left behind")
            except AppError as error:
                raise AppError(f"{error}: {', '.join(last)}") from error
        # Before the clients end: an answered question is stored, and stopping
        # its client deletes that.
        step("settle", self.held_settle)
        for client in clients:
            step("stop", lambda client=client: self.app("app-client-stop", *client))
        step("cleanup", clean)

    def failure_frame(self, name):
        try:
            self.frame(name)
        except (OSError, RuntimeError, ValueError):
            pass  # the failure it would show is recorded already

    def consent_client(self, steps, name, role, clients):
        """A new focused client of the role's app, which then asks to inhibit
        shortcuts; its request starts out inactive."""
        client = (role, secrets.token_hex(8))
        clients.append(client)
        steps[f"{name}_started"] = self.app("app-client-start", *client)
        self.held_wait(steps, f"{name}_focused", client,
                       lambda v: v["window"] and v["scene"]["focused"] == v["window"]["id"],
                       "the client did not map and take focus", timeout=30)
        self.app("app-client-request", *client)
        return client

    def consent_ask(self, steps, role, clients):
        """The first request of an app: inactive until the user answers the
        question that names it, with real keys."""
        client = self.consent_client(steps, "first", role, clients)
        self.held_wait(steps, "asked", client, lambda v: "INACTIVE" in v["output"] and consent_shown(v["scene"]),
                       "the request did not start inactive with the shell's question", timeout=15)
        rows = self.held_watch(steps, "before_answer", client)
        if any("ACTIVE" in row["output"] for row in rows):
            raise AppError("the request was granted before the answer")
        title = f"Allow {CONSENT_ROLES[role][1]} to inhibit shortcuts?"

        def named():
            steps["question"] = [node["name"] for node in self.tree(consent=True)]
            return title in steps["question"]
        try:
            wait_for(named, 15, f"the question does not name the app: no {title!r}")
        except AppError as error:
            raise AppError(f"{error} in {steps['question']}") from error
        self.frame(f"shortcut-inhibit-{role}-question.png")
        self.activate(role.capitalize(), consent=True)
        self.held_wait(steps, "answered", client,
                       lambda v: not consent_shown(v["scene"]) and v["scene"]["focused"] == v["window"]["id"],
                       "the question did not close and give the focus back")
        return client

    def super_opens(self, steps, name, client):
        """A real Super tap reaches the shell; the overview is closed again."""
        before = self.app("app-scene")["overview_open"]
        if before is not False:
            raise AppError(f"overview_open is {before} before the Super tap")
        self.qmp.keys("meta_l")
        self.held_wait(steps, name, client, lambda v: v["scene"]["overview_open"] is True,
                       "a Super tap did not open the overview")
        time.sleep(0.5)  # its opening animation
        self.qmp.keys("esc")
        self.held_wait(steps, f"{name}_closed", client, lambda v: v["scene"]["overview_open"] is False,
                       "Escape did not close the overview")

    def consent_allow(self, steps, clients):
        client = self.consent_ask(steps, "allow", clients)
        self.held_wait(steps, "active", client, lambda v: "ACTIVE" in v["output"],
                       "choosing Allow did not activate the inhibitor")
        self.qmp.keys("meta_l")
        if any(row["overview_open"] is not False for row in self.held_watch(steps, "super_while_active", client)):
            raise AppError("a Super tap reached the shell while the client inhibits shortcuts")
        self.qmp.keys("meta_l", "esc")
        self.held_wait(steps, "restored", client, lambda v: v["output"].count("INACTIVE") >= 2,
                       "Super+Escape did not restore the shortcuts")
        if any(row["overview_open"] is not False for row in self.held_watch(steps, "after_escape", client)):
            raise AppError("Super+Escape itself opened the overview")
        self.super_opens(steps, "super_after_escape", client)
        # The next client is a new process of the same app.
        self.app("app-client-stop", *client, "keep")

        def unasked(value):
            if consent_shown(value["scene"]):
                raise AppError("the remembered Allow was asked again")
            return "ACTIVE" in value["output"]
        client = self.consent_client(steps, "remembered", "allow", clients)
        self.held_wait(steps, "remembered_active", client, unasked, "the remembered Allow did not activate")
        if any(row["question"] for row in self.held_watch(steps, "remembered_quiet", client)):
            raise AppError("the remembered Allow was asked again")

    def consent_deny(self, steps, clients):
        client = self.consent_ask(steps, "deny", clients)
        if any("ACTIVE" in row["output"] for row in self.held_watch(steps, "after_deny", client)):
            raise AppError("choosing Deny activated the inhibitor")
        self.super_opens(steps, "super_after_deny", client)
        self.app("app-client-stop", *client, "keep")
        client = self.consent_client(steps, "remembered", "deny", clients)
        self.held_wait(steps, "remembered_inactive", client, lambda v: "INACTIVE" in v["output"],
                       "the second request was not answered inactive")
        rows = self.held_watch(steps, "remembered_quiet", client)
        if any(row["question"] for row in rows):
            raise AppError("the remembered Deny was asked again")
        if any("ACTIVE" in row["output"] for row in rows):
            raise AppError("the remembered Deny activated the inhibitor")

    def run_shortcut_inhibit(self):
        """keyboard-shortcuts-inhibit's consent on the installed session: one
        app is allowed, another denied, each then asks again unasked."""
        failures, evidence, clients = [], {"allow": {}, "deny": {}}, []
        errors = (KeyError, TypeError, ValueError, OSError, RuntimeError)
        app_ids = [desktop.removesuffix(".desktop") for desktop, _, _ in CONSENT_ROLES.values()]
        try:
            for role, step in (("allow", self.consent_allow), ("deny", self.consent_deny)):
                started = []
                try:
                    step(evidence[role], started)
                except errors as error:
                    evidence[role]["error"] = f"{type(error).__name__}: {error}"
                    failures.append(f"{role}: {error}")
                    self.failure_frame(f"shortcut-inhibit-{role}-failure.png")
                clients.extend(started)
                # The other app starts from a desktop without this one's.
                try:
                    self.held_settle()
                    for client in started:
                        self.app("app-client-stop", *client, "keep")
                except errors as error:
                    failures.append(f"{role} stop: {error}")
            expected = {desktop: [answer] for desktop, _, answer in CONSENT_ROLES.values()}

            def remembered():
                evidence["permissions"] = self.app("app-client-permissions")["permissions"]
                return evidence["permissions"] == expected
            try:
                wait_for(remembered, 5, f"PermissionStore does not hold {expected}")
            except errors as error:
                failures.append(f"{error}: {evidence.get('permissions')}")
        finally:
            self.held_cleanup(failures, clients, app_ids)
            self.save("shortcut-inhibit.json", evidence)
        return failures

    def run_viewporter(self):
        """protocol-probe viewporter's window in the virtual GPU's scanout: the
        green right half of its buffer alone, at the viewport's size."""
        failures, steps = [], {}
        client = ("viewporter", secrets.token_hex(8))
        try:
            steps["started"] = self.app("app-client-start", *client)
            # `ready` follows the three protocol-error checks.
            value = self.held_wait(steps, "ready", client, lambda v: "ready" in v["output"] and v["window"],
                                   "the probe never got ready", timeout=40)
            stage = stage_extents(value["scene"])
            self.tablet_move(stage[0] - 2, stage[1] - 2, stage)
            time.sleep(1.5)  # the map animation settles
            value = steps["settled"] = self.app("app-client-state", *client)
            rect, pointer = value["window"]["rect"], value["scene"]["pointer_position"]
            if inside(pointer, rect):
                raise AppError(f"the pointer at {pointer} is still on the window {rect}")
            if rect[2:] != VIEWPORT_SIZE:
                failures.append(f"the window is {rect[2]}x{rect[3]}, not its viewport's "
                                f"{VIEWPORT_SIZE[0]}x{VIEWPORT_SIZE[1]}")
            display = steps["display"] = self.app("app-display")
            output, = display["logical"]
            image = read_ppm(self.head_frame(0, "viewporter.ppm"))
            steps["frame"] = list(image[:2])
            if steps["frame"] != display["monitors"][0]["current"]:
                raise AppError(f"the frame is {steps['frame']}, not the mode {display['monitors'][0]['current']}")
            pixels = steps["pixels"] = viewport_pixels(image, rect, (output["x"], output["y"]), output["scale"])
            failures.extend(f"the {place} pixel is {pixel}, not the source's green {list(VIEWPORT_GREEN)}"
                            for place, pixel in pixels.items()
                            if not near_color(pixel, VIEWPORT_GREEN, VIEWPORT_TOLERANCE))
        except (KeyError, TypeError, ValueError, OSError, RuntimeError) as error:
            steps["error"] = f"{type(error).__name__}: {error}"
            failures.append(steps["error"])
            self.failure_frame("viewporter-failure.png")
        finally:
            self.held_cleanup(failures, [client], [VIEWPORT_APP])
            self.save("viewporter.json", steps)
        return failures

    def run_hw_cursor(self):
        """TUNA_HW_CURSOR=1 (#1931, ADR 0015): where the integration leg's
        image sets it for the Tuna session, the compositor must have run on
        the input thread, and the journal of the whole boot must show no
        refused plane call. No plane need be in use: virtio-vga may offer
        none. Nothing is checked or written without the flag."""
        try:
            sample = self.app("app-hw-cursor")
        except AppError as error:
            return [f"the compositor's cursor thread and plane calls could not be read: {error}"]
        receipt = drm_hw_cursor.guest_receipt(sample, "app-integration")
        if receipt is None:
            return []
        self.save("hw-cursor.json", receipt)
        if not receipt["problems"]:
            return []
        return ["TUNA_HW_CURSOR=1 did not reach the compositor: " + "; ".join(receipt["problems"])]

    def run_protocol_clients(self):
        """Every protocol-probe check as a client of the login session. No
        input is sent: idle-inhibit needs a quiet session."""
        failures, evidence = [], {}
        for name in PROTOCOL_PROBES:
            try:
                result = evidence[name] = self.app("app-protocol-client", name, timeout=90)
                problem = protocol_problem(result)
            except (OSError, RuntimeError, ValueError, KeyError, TypeError) as error:
                problem = f"{type(error).__name__}: {error}"
                evidence.setdefault(name, {"error": problem})
            if problem:
                failures.append(f"{name}: {problem}")
        self.save("protocol-clients.json", evidence)
        return failures

    def _await_clouddrive_nautilus(self, key, predicate, timeout=10):
        deadline = time.monotonic() + timeout
        state = self.app("app-clouddrive-nautilus", key)
        while not predicate(state) and time.monotonic() < deadline:
            time.sleep(0.5)
            state = self.app("app-clouddrive-nautilus", key)
        return state

    def run_clouddrive_mount(self):
        """V-CLOUDDRIVE-MOUNT: stock session packaged unit, example drop-in,
        ~/Nextcloud FUSE mount, real Nautilus browsing/search observation, and
        explicit online-only open."""
        failures, evidence = [], {}
        key = secrets.token_hex(8)
        started_guest = False
        try:
            defaults = evidence["defaults"] = self.app("app-clouddrive-defaults")
            failures.extend(clouddrive_defaults_problems(defaults))
            if not failures:
                started_guest = True
                started = evidence["start"] = self.app("app-clouddrive-start", key, timeout=90)
                failures.extend(clouddrive_mount_problems(started))
            if not failures:
                browse = evidence["browse"] = self.app("app-clouddrive-browse", key, timeout=90)
                self.frame("clouddrive-nautilus.png")
                drive_dir = (browse.get("drive_dir") or "/home/tuna-test/Nextcloud").rstrip("/")
                drive_uri = f"file://{drive_dir}"
                docs_uri = f"{drive_uri}/docs"
                # Navigate to docs/ and back via Ctrl+L, then trigger Files search.
                time.sleep(0.5)
                self.qmp.keys("ctrl", "l")
                time.sleep(0.4)
                self.qmp.keys("ctrl", "a")
                type_path(self.qmp, f"{drive_dir}/docs")
                self.qmp.keys("ret")
                docs_nautilus = evidence["docs_nautilus"] = self._await_clouddrive_nautilus(
                    key, lambda s: any(loc.rstrip("/") == docs_uri for loc in s.get("locations") or ()))
                self.qmp.keys("ctrl", "l")
                time.sleep(0.4)
                self.qmp.keys("ctrl", "a")
                type_path(self.qmp, drive_dir)
                self.qmp.keys("ret")
                back_nautilus = evidence["back_nautilus"] = self._await_clouddrive_nautilus(
                    key,
                    lambda s: (any(loc.rstrip("/") == drive_uri for loc in s.get("locations") or ())
                               and not any(loc.rstrip("/") == docs_uri for loc in s.get("locations") or ())))
                self.qmp.keys("ctrl", "f")
                time.sleep(0.4)
                type_path(self.qmp, "readme")
                mount_count = len(evidence["start"].get("mount_requests") or ())
                observed = evidence["observed"] = self.app(
                    "app-clouddrive-observe", key, str(CLOUDDRIVE_OBSERVE_SECONDS), str(mount_count), timeout=60)
                self.frame("clouddrive-nautilus-search.png")
                self.qmp.keys("esc")
                failures.extend(clouddrive_browse_problems(
                    observed, browse=browse, docs=docs_nautilus, back=back_nautilus, drive_dir=drive_dir))
            # Also after a browsing problem: the read's own GET shows whether
            # an opener can be recorded at all.
            if "observed" in evidence:
                before_count = len(evidence["observed"].get("requests") or ())
                read_res = evidence["read"] = self.app("app-clouddrive-read", key, CLOUDDRIVE_TARGET, timeout=60)
                failures.extend(clouddrive_read_problems(read_res, before_count))
        except (AppError, OSError, RuntimeError, ValueError, KeyError, TypeError) as error:
            failures.append(f"{type(error).__name__}: {error}")
        finally:
            if started_guest:
                try:
                    cleaned = evidence["cleanup"] = self.app("app-clouddrive-cleanup", key, timeout=60)
                    failures.extend(clouddrive_cleanup_problems(cleaned))
                except (AppError, OSError, RuntimeError, ValueError, KeyError, TypeError) as error:
                    failures.append(f"cleanup: {error}")
            self.save("clouddrive-mount.json", evidence)
        return failures

    # ---- V-BACKGROUND-OUTPUTS --------------------------------------------
    def set_background(self, **values):
        """org.gnome.desktop.background keys and color-scheme, `_` for `-`, one after another."""
        for key, value in values.items():
            self.app("gates-appearance", "set", key.replace("_", "-"), value)

    def backdrop_stage(self, evidence, key, label, connectors, name, style, stale=None, seconds=None):
        """Wait for each head, `connectors` in head order, to show the picture
        `name` placed `style`: a change repaints asynchronously, over a 1 s
        crossfade, within `seconds` (REPAINT_SECONDS). Returns failures."""
        logical = {c: lm for lm in self.app("app-display")["logical"] for c in lm["monitors"]}
        stage = {"label": label, "picture": name, "placement": style}
        evidence["stages"].append(stage)
        deadline = time.monotonic() + (seconds or REPAINT_SECONDS)
        while True:
            scene, failures, stage["heads"] = self.app("gates-state", key)["scene"], [], []
            if scene.get("overview_open"):
                failures.append(f"{label}: the overview is open")
            for head, connector in enumerate(connectors):
                frame = read_ppm(self.head_frame(head, f"background-outputs-{label}-head{head}.ppm"))
                problems, record = backdrop_problems(
                    frame, scene, connector, logical[connector]["scale"], name, style, stale)
                stage["heads"].append({"head": head, "connector": connector, **record})
                failures.extend(f"{label}: head {head} ({connector}): {p}" for p in problems)
            if not failures or time.monotonic() >= deadline:
                stage["failures"] = failures
                return failures
            time.sleep(0.5)

    def slideshow_stages(self, evidence, key, connectors):
        """An XML slideshow zoomed on every head: its day picture in a day hold
        and its night picture in a night hold, by the guest's clock. Returns
        failures."""
        show = self.app("gates-wallpaper", "slideshow", key)
        self.set_background(picture_options="zoom", picture_uri=show["uri"], picture_uri_dark=show["uri"])

        def elapsed():
            return self.app("gates-wallpaper", "clock", key)["now"] - show["start"]
        failures = []
        for hold, name, begins in SLIDESHOW_HOLDS:
            label = f"slideshow-{hold}"
            deadline = time.monotonic() + CYCLE_SECONDS + LAG_SECONDS
            while True:
                entered = elapsed()
                if 0 <= (entered - begins) % CYCLE_SECONDS <= STATIC_SECONDS - SLIDESHOW_REPAINT_SECONDS:
                    break
                if time.monotonic() >= deadline:
                    raise AppError(f"{label}: the guest's clock never reached the start of the hold")
                time.sleep(0.5)
            failures.extend(self.backdrop_stage(evidence, key, label, connectors, name, "zoom",
                                                seconds=SLIDESHOW_REPAINT_SECONDS))
            accepted = elapsed()
            stage = evidence["stages"][-1]
            stage["phase"] = [entered, accepted]
            ends = entered - (entered - begins) % CYCLE_SECONDS + STATIC_SECONDS
            if not entered <= accepted < ends:
                problem = f"{label}: the clock left the hold: {accepted:.1f} s into the slideshow, not before {ends:.0f}"
                stage["failures"].append(problem)
                failures.append(problem)
        return failures

    def run_background_outputs(self):
        """One picture on the primary output at 150% and a second one at 200%,
        an XML slideshow on both, then on the primary alone after the second is
        unplugged."""
        failures, evidence = [], {"stages": []}
        key = secrets.token_hex(8)
        original = initial = None
        try:
            initial = evidence["initial_display"] = self.app("app-display")
            if len(initial["monitors"]) != 1:
                raise AppError(f"expected 1 initial monitor, got {len(initial['monitors'])}")
            primary = initial["monitors"][0]["connector"]
            original = evidence["original"] = self.app("gates-appearance", "get")
            uris = self.app("gates-wallpaper", "start", key)["uris"]

            self.set_head(1, *BACKDROP_SECOND, x=TOPLEVEL[0], y=0)
            plugged = wait_for(lambda: (d := self.app("app-display")) and len(d["monitors"]) == 2 and d,
                               45, "the second virtio-gpu output did not plug", interval=1)
            first, other = sorted(plugged["monitors"], key=lambda m: m["connector"] != primary)
            second = other["connector"]
            modes = [pick_scale_mode(monitor, (scale,)) for monitor, scale in zip((first, other), BACKDROP_SCALES)]
            if None in modes:
                raise AppError(f"no modes for {BACKDROP_SCALES}: {plugged['monitors']}")
            sizes = [[round(mode[side] / scale) for side in ("width", "height")]
                     for mode, scale in zip(modes, BACKDROP_SCALES)]
            applied = self.app("app-apply-monitors", str(plugged["serial"]), "1", json.dumps([
                [0, 0, BACKDROP_SCALES[0], 0, True, [[primary, modes[0]["id"]]]],
                [sizes[0][0], 0, BACKDROP_SCALES[1], 0, False, [[second, modes[1]["id"]]]]]))
            if not applied.get("ok"):
                raise AppError(f"150% beside 200% was refused: {applied}")
            expected = {primary: [0, 0, *sizes[0]], second: [sizes[0][0], 0, *sizes[1]]}
            scene = wait_for(lambda: (v := self.app("app-scene")) and output_rects(v) == expected and v,
                             10, f"the outputs did not settle to {expected}")
            evidence["outputs"], stage = expected, stage_extents(scene)
            # Out of the way of the pictures, in the primary's lower right corner.
            self.tablet_move(sizes[0][0] - 20, sizes[0][1] - 20, stage)

            self.set_background(primary_color="#ff00ff", color_shading_type="solid")
            # Spanned last, for the unplug to change.
            def still(label, name, style):
                self.set_background(picture_options=style, picture_uri=uris[name], picture_uri_dark=uris[name])
                failures.extend(self.backdrop_stage(evidence, key, label, (primary, second), name, style))

            still("day-zoom", "day.png", "zoom")
            still("day-centered", "day.png", "centered")
            still("night-zoom", "night.svg", "zoom")
            failures.extend(self.slideshow_stages(evidence, key, (primary, second)))
            still("day-spanned", "day.png", "spanned")

            self.set_head(1, 0, 0)
            wait_for(lambda: len((d := self.app("app-display"))["monitors"]) == len(d["logical"]) == 1
                     and list(output_rects(self.app("app-scene"))) == [primary],
                     45, "the second output never left the layout", interval=1)
            failures.extend(self.backdrop_stage(
                evidence, key, "unplugged", (primary,), "day.png", "spanned",
                stale=(expected[primary], (0, 0, *stage), BACKDROP_SCALES[0])))
        except (AppError, KeyError, TypeError, ValueError, OSError) as error:
            failures.append(f"{type(error).__name__}: {error}")
        finally:
            for step in ([lambda name=name: self.app("gates-appearance", "set", name, original[name])
                          for name in BACKGROUND_KEYS] if original else []) + [
                    lambda: self.app("gates-wallpaper", "stop", key),
                    lambda: self.restore_display(initial)]:
                try:
                    step()
                except (AppError, KeyError, TypeError, OSError, subprocess.SubprocessError) as error:
                    failures.append(f"cleanup: {type(error).__name__}: {error}")
            self.save("background-outputs.json", evidence)
        return failures

    # ---- V-BACKGROUND-STOCK ----------------------------------------------
    def stock_reference(self, pair, size):
        """Each role's picture, zoomed on a head of `size` physical pixels, at
        the whole grid: {role: {point: (its mean colour, its range)}}."""
        points = desktop_points({"outputs": []}, (0, 0), 1.0, size)
        reference = {}
        for role in ("light", "dark"):
            picture = pair[role]["size"]
            width, height, corners = source_patches(
                picture_area(pair["options"], None, None, 1.0, size, picture), picture, points)
            decoded = self.app("gates-stock-background", "patches", role, str(width), str(height),
                               " ".join(f"{x},{y}" for x, y in corners))
            pair[role]["cicp"], patches = decoded.get("cicp"), decoded["patches"]
            reference[role] = {point: (tuple(patch[:3]), patch[3])
                               for point, patch in zip(points, patches, strict=True)}
        return reference

    def run_background_stock(self):
        """gnome-backgrounds' own light/dark pair on the one head, by color-scheme."""
        failures, evidence = [], {"tolerance": STOCK_TOLERANCE, "spread": STOCK_SPREAD, "stages": []}
        key, original = secrets.token_hex(8), None
        try:
            original = evidence["original"] = self.app("gates-appearance", "get")
            pair = evidence["pair"] = self.app("gates-stock-background", "find")
            display = evidence["display"] = self.app("app-display")
            if len(display["monitors"]) != 1:
                raise AppError(f"expected 1 monitor, got {len(display['monitors'])}")
            connector, size = display["monitors"][0]["connector"], tuple(display["monitors"][0]["current"])
            reference = self.stock_reference(pair, size)
            self.set_background(color_scheme="default", primary_color="#ff00ff", color_shading_type="solid",
                                picture_options=pair["options"], picture_uri=pair["light"]["uri"],
                                picture_uri_dark=pair["dark"]["uri"])
            for role, scheme in (("light", "default"), ("dark", "prefer-dark")):
                self.set_background(color_scheme=scheme)
                stage = {"variant": role, "color-scheme": scheme}
                evidence["stages"].append(stage)
                deadline = time.monotonic() + REPAINT_SECONDS
                while True:
                    scene = self.app("gates-state", key)["scene"]
                    frame = read_ppm(self.head_frame(0, f"background-stock-{role}.ppm"))
                    problems, record = stock_problems(
                        frame, size, scene, connector, display["logical"][0]["scale"], role, reference)
                    stage.update(record)
                    if not problems or time.monotonic() >= deadline:
                        break
                    time.sleep(0.5)
                stage["failures"] = problems
                failures.extend(f"{role}: {problem}" for problem in problems)
        except (AppError, KeyError, TypeError, ValueError, OSError) as error:
            failures.append(f"{type(error).__name__}: {error}")
        finally:
            for name in (*BACKGROUND_KEYS, "color-scheme") if original else ():
                try:
                    self.app("gates-appearance", "set", name, original[name])
                except (AppError, KeyError) as error:
                    failures.append(f"cleanup: {type(error).__name__}: {error}")
            self.save("background-stock.json", evidence)
        return failures

    def restore_display(self, initial):
        """Unplug the second head and give the first its `initial` mode and
        scale back, for this session only."""
        self.set_head(1, 0, 0)
        current = wait_for(lambda: (d := self.app("app-display")) and len(d["monitors"]) == 1 and d,
                           20, "the second head did not unplug", interval=1)
        if initial is None:
            return
        monitor, scale = initial["monitors"][0], initial["logical"][0]["scale"]

        def restored(display):
            return (display["monitors"][0]["current"] == monitor["current"]
                    and abs(display["logical"][0]["scale"] - scale) < 1e-3)
        if restored(current):
            return
        mode = pick_exact_mode(monitor, *monitor["current"])
        applied = self.app("app-apply-monitors", str(current["serial"]), "1",
                           json.dumps([[0, 0, scale, 0, True, [[monitor["connector"], mode["id"]]]]]))
        if not applied.get("ok"):
            raise AppError(f"the first mode was refused: {applied}")
        wait_for(lambda: restored(self.app("app-display")), 10, "the first mode did not return")

    # ---- V-WORKSPACES-SETTINGS -------------------------------------------
    def multitasking(self):
        return self.app("wm-multitasking", "observe")["scene"]

    def multitasking_wait(self, problems_of, what, timeout=15):
        """The first scene without problems, or a failure naming the last ones."""
        deadline = time.monotonic() + timeout
        while True:
            scene = self.multitasking()
            problems = problems_of(scene)
            if not problems:
                return scene
            if time.monotonic() >= deadline:
                raise AppError(f"{what}: {'; '.join(problems)}")
            time.sleep(0.3)

    def settings_window(self, scene):
        found = [w for w in scene["windows"] or [] if w.get("app_id") == SETTINGS_APP_ID]
        return found[0] if len(found) == 1 else None

    def focus_settings(self):
        """Settings has the keyboard: a click on its title when it does not."""
        def focused(scene):
            window = self.settings_window(scene)
            return [] if window and scene["focused"] == window["id"] else ["Settings is not the focused window"]
        scene = wait_for(lambda: (s := self.multitasking()) and self.settings_window(s) and s, 40,
                         "GNOME Settings never mapped")
        if focused(scene):
            x, y, width, _ = self.settings_window(scene)["rect"]
            self.tablet_click(x + width / 2, y + 24, stage_extents(scene))
        return self.multitasking_wait(focused, "a click on its title")

    def focus_row(self, title, control=False):
        """Tab, or Shift+Tab from below it, to the page's row `title`; with
        `control`, on to the control inside the row. The keys and what each was
        pressed on stay in `focus_trail`, the last dump in `focus_tree`."""
        self.focus_settings()
        at = role = key = None
        self.focus_trail, self.focus_tree = [], None
        for _ in range(80):
            try:
                nodes = self.app("wm-settings", "tree", self.settings_key)["nodes"]
            except AppError as error:  # not on the accessibility bus yet
                at, role = None, str(error)
                time.sleep(0.5)
                continue
            previous, self.focus_tree = at, nodes
            at, role = page_focus(nodes)
            if at == title and not (control and role == "list item"):
                return
            if at is None and control and in_silent_control(title, previous, key):
                return  # step_count checks every arrow key against the compositor
            if at is not None:
                key = ("shift", "tab") if PAGE.index(at) > PAGE.index(title) else ("tab",)
            key = key or ("tab",)  # unmarked focus: keep going the same way
            self.focus_trail.append({"key": "+".join(key), "title": at, "role": role})
            self.qmp.keys(*key)
            time.sleep(0.2)
        raise AppError(f"the keyboard never reached {title!r} in GNOME Settings (last on {at!r}, {role!r})")

    def choose_row(self, title, **expected):
        """Press the row; the compositor must then apply `expected`."""
        self.focus_row(title)
        self.qmp.keys("ret")
        return self.multitasking_wait(
            lambda scene: [f"{name} is {scene['multitasking'][name]}, not {value}" for name, value in expected.items()
                           if scene["multitasking"][name] != value],
            f"choosing {title!r} did not reach the compositor")

    def step_count(self, want, evidence, window=None):
        """The number row by arrow keys, one workspace a key, to `want`. Each
        step must reach the compositor and, with `window`, leave that window on
        the last workspace there is."""
        self.focus_row(COUNT, control=True)
        count = len(self.multitasking()["workspaces"])
        while count != want:
            key = "up" if count < want else "down"
            count += 1 if key == "up" else -1
            self.qmp.keys(key)
            scene = self.multitasking_wait(
                lambda s, n=count: (fixed_workspace_problems(s, window, n) if window is not None else
                                    [f"{len(s['workspaces'])} workspaces, not {n}"] if len(s["workspaces"]) != n else []),
                f"{key.capitalize()} on {COUNT!r}")
            evidence.append({"key": key, "count": count, "scene": scene})

    def switch_workspace(self, key, index):
        """Super+`key` until the workspace at `index` is active and settled."""
        self.qmp.keys("meta_l", key)
        return self.multitasking_wait(
            lambda s: [] if s["active_workspace"] == s["workspaces"][index]
            and (s.get("workspace_slide") or {}).get("in_flight") is None
            else [f"workspace {s['active_workspace']} is active, not {s['workspaces'][index]}, or still sliding"],
            f"Super+{key}")

    def second_shows(self, rect, second, shown, name):
        """The second head's own pixels show the window's colour, or none of
        it, at five points well inside its rectangle."""
        points = [(int((rect[0] - second[0] + rect[2] * fx) * PICKER_SCALE),
                   int((rect[1] - second[1] + rect[3] * fy) * PICKER_SCALE))
                  for fx, fy in ((0.5, 0.5), (0.3, 0.4), (0.7, 0.4), (0.3, 0.8), (0.7, 0.8))]
        deadline = time.monotonic() + 10
        while True:
            image = read_ppm(self.head_frame(1, name))
            seen = [ppm_pixel(*image, *point) for point in points]
            if all(near_color(pixel, MODAL_PARENT_COLOR, SAME_TOLERANCE) is shown for pixel in seen):
                return seen
            if time.monotonic() >= deadline:
                raise AppError(f"the second output {'does not show' if shown else 'still shows'} its window: {seen}")
            time.sleep(0.5)

    def per_output(self, title, only_on_primary, other, second, evidence):
        """After choosing `title`: whether Super+Page Down takes the second
        output's window away with the primary's."""
        def split(scene):
            windows = {w["id"]: w for w in scene["windows"]}
            wrong = windows[other]["on_all_workspaces"] is not only_on_primary
            if self.settings_window(scene)["on_all_workspaces"]:
                return ["the primary output's window is on every workspace"]
            return [f"on_all_workspaces is not {only_on_primary}"] if wrong else []
        name = "primary-only" if only_on_primary else "all-displays"
        step = evidence[name] = {}
        self.choose_row(title, workspaces_only_on_primary=only_on_primary)
        scene = self.multitasking_wait(split, f"{title!r} did not reach the second output's window")
        rect = next(w["rect"] for w in scene["windows"] if w["id"] == other)
        step["before"] = self.second_shows(rect, second, True, f"workspaces-{name}-before.ppm")
        step["switched"] = self.switch_workspace("pgdn", 1)
        if self.settings_window(step["switched"])["workspace"] == step["switched"]["active_workspace"]:
            raise AppError("Super+Page Down took the primary output's window along")
        step["after"] = self.second_shows(rect, second, only_on_primary, f"workspaces-{name}-after.ppm")
        self.switch_workspace("pgup", 0)

    def workspaces_settings(self, second, stage, evidence):
        """The page's Workspaces and Multi-Monitor groups, worked by keys."""
        # A new window opens on the pointer's output.
        self.tablet_move(*center(second), stage)
        other = self.app("gates-start", "modal-parent", self.settings_key, timeout=60)["window"]["id"]
        self.tablet_move(*center((0, 0, *TOPLEVEL)), stage)
        self.app("wm-settings", "open", self.settings_key)
        scene = self.focus_settings()
        window = self.settings_window(scene)
        placed = {w["id"]: w["rect"] for w in scene["windows"]}
        if not contains(second, placed[other]) or not contains((0, 0, *TOPLEVEL), window["rect"]):
            raise AppError(f"the windows are not one on each output: {placed}")
        # Both ways, whichever the session started with.
        self.per_output(ALL_DISPLAYS, False, other, second, evidence)
        self.per_output(PRIMARY_ONLY, True, other, second, evidence)

        fixed = evidence["fixed"] = self.choose_row(FIXED, dynamic_workspaces=False)
        if len(fixed["workspaces"]) != fixed["multitasking"]["num_workspaces"]:
            raise AppError(f"{FIXED!r} gave {len(fixed['workspaces'])} workspaces, not "
                           f"{fixed['multitasking']['num_workspaces']}")
        counts = evidence["counts"] = []
        self.step_count(WORKSPACES_MOST, counts)
        self.focus_settings()
        self.qmp.keys("meta_l", "shift", "end")
        evidence["moved"] = self.multitasking_wait(
            lambda s: fixed_workspace_problems(s, window["id"], WORKSPACES_MOST), "Super+Shift+End")
        self.step_count(WORKSPACES_LEAST, counts, window["id"])
        self.frame("workspaces-settings.png")

        def compacted(current):
            row = self.settings_window(current)
            return [] if len(current["workspaces"]) == 2 and row["workspace"] == current["workspaces"][0] else [
                f"workspaces {current['workspaces']} with the window on {row['workspace']}"]
        self.choose_row(DYNAMIC, dynamic_workspaces=True)
        evidence["dynamic"] = self.multitasking_wait(
            compacted, "dynamic workspaces did not compact to the window's and one empty")

    def run_workspaces_settings(self):
        """GNOME Settings' Multitasking page on the installed image, with a
        window on each of two outputs. The restart half is V-WORKSPACES-PERSIST."""
        failures, evidence, original = [], {}, None
        self.settings_key = secrets.token_hex(8)
        self.focus_trail, self.focus_tree = [], None
        # A QMP error reply and a failed reconnect are plain RuntimeErrors.
        errors = (RuntimeError, KeyError, TypeError, ValueError, IndexError, OSError, StopIteration,
                  subprocess.SubprocessError)
        try:
            original = evidence["original"] = applied_values(self.multitasking())
            scene, second = self.plug_second(evidence)
            self.workspaces_settings(second, stage_extents(scene), evidence)
        except errors as error:
            failures.append(f"{type(error).__name__}: {error}")
            evidence["focus_trail"], evidence["focus_tree"] = self.focus_trail, self.focus_tree
            try:
                evidence["failure_scene"] = self.multitasking()
                self.frame("workspaces-settings-failure.png")
            except errors as diagnostic:
                evidence["failure_diagnostic"] = f"{type(diagnostic).__name__}: {diagnostic}"
        finally:
            # One step each, so a failed one skips none of the others.
            steps = [lambda: self.app("wm-settings", "close", self.settings_key),
                     lambda: self.app("gates-stop", self.settings_key),
                     *(lambda n=name, v=value: self.app("wm-multitasking", "set", n, v)
                       for name, value in (original or {}).items())]
            if original:
                steps.append(lambda: self.multitasking_wait(
                    lambda s: value_problems({"scene": s}, original), "the original settings"))
            steps.append(lambda: self.restore_display(None))
            for step in steps:
                try:
                    step()
                except errors as error:
                    failures.append(f"cleanup: {type(error).__name__}: {error}")
            self.save("workspaces-settings.json", evidence)
        return failures

    # ---- V-MULTITASKING-SETTINGS-APPS-EDGES ------------------------------
    def start_other(self):
        """A new coloured GTK window on the active workspace, focused."""
        self.other_key = secrets.token_hex(8)
        return self.app("gates-start", "modal-parent", self.other_key, timeout=60)["window"]["id"]

    def stop_other(self, ident):
        self.app("gates-stop", self.other_key)
        self.multitasking_wait(lambda s: [f"window {ident} is still there" for w in s["windows"] if w["id"] == ident],
                               "the other app's window did not close")

    def app_switcher(self, current_only, record):
        """Super held after Tab, until the app switcher lists what it should.
        Not Alt+Tab: the image binds that to switch-windows, the window
        switcher, which follows its own current-workspace-only key."""
        self.key("meta_l", True)
        try:
            self.qmp.keys("tab")
            deadline = time.monotonic() + 20
            while True:
                items = record["items"] = switcher_items(self.app("wm-shell-tree", timeout=60)["nodes"])
                problems = switcher_problems(items, current_only)
                if not problems:
                    return
                if time.monotonic() >= deadline:
                    raise AppError(f"{'; '.join(problems)} (chose {record['chosen']!r}, "
                                   f"stored current-workspace-only {record['stored']!r})")
                time.sleep(0.5)
        finally:
            try:
                self.qmp.keys("esc")
            finally:
                self.key("meta_l", False)

    def app_switching(self, evidence):
        """Settings on the first workspace, another app on the second: each
        choice on the page, then what Super+Tab lists."""
        other = self.start_other()
        self.qmp.keys("meta_l", "shift", "pgdn")
        self.multitasking_wait(
            lambda s: [] if s["active_workspace"] == s["workspaces"][1]
            and any(w["id"] == other and w["workspace"] == s["workspaces"][1] for w in s["windows"])
            else ["the other app's window is not on the second workspace"], "Super+Shift+Page Down")
        self.switch_workspace("pgup", 0)
        steps = evidence["app_switching"] = []
        # The last two are changes whatever the session started with.
        for title in (ALL_APPS, CURRENT_APPS, ALL_APPS):
            record = {"chosen": title}
            steps.append(record)
            self.focus_row(title)
            self.qmp.keys("ret")
            self.focus_settings()
            # Read first, so the evidence of a failed switcher has it.
            record["stored"] = self.app("wm-apps-edges", "get")["current-workspace-only"]
            self.app_switcher(title == CURRENT_APPS, record)
        self.stop_other(other)

    def drag_to_edge(self, ident, tiling, record):
        """Drag the window by its title bar to the left screen edge."""
        scene = self.multitasking()
        stage = stage_extents(scene)
        before = record["before"] = next(w["rect"] for w in scene["windows"] if w["id"] == ident)
        start, end = (before[0] + before[2] / 2, before[1] + 20), (1, stage[1] / 2)

        def button(down):
            self.qmp.cmd("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": "left"}}])
        self.tablet_move(*start, stage)
        try:
            button(True)
            time.sleep(0.1)
            for step in range(1, 13):
                self.tablet_move(start[0] + (end[0] - start[0]) * step / 12,
                                 start[1] + (end[1] - start[1]) * step / 12, stage)
            record["held"] = self.multitasking_wait(
                lambda s: [] if s["interactive_move_window"] == ident else ["the window is not being moved"],
                "the drag of its title bar")
            if tiling:
                record["preview"] = self.multitasking_wait(
                    lambda s: [] if (s["tile_preview"] or {}).get("window") == ident else ["no tile preview"],
                    "holding the window on the left edge")["tile_preview"]
            else:
                deadline = time.monotonic() + 2
                while time.monotonic() < deadline:
                    preview = self.multitasking()["tile_preview"]
                    if preview is not None:
                        raise AppError(f"a tile preview showed with edge tiling off: {preview}")
                    time.sleep(0.2)
            self.frame(f"multitasking-edges-{'on' if tiling else 'off'}-held.png")
        finally:
            button(False)
        time.sleep(1)

        def dropped(current):
            after = record["after"] = next(w["rect"] for w in current["windows"] if w["id"] == ident)
            if current["interactive_move_window"] is not None:
                return ["the window is still being moved"]
            return edge_drop_problems(before, after, tiling, stage[0])
        self.multitasking_wait(dropped, "releasing the window on the left edge")

    def edge_tiling(self, evidence):
        """The page's Window Resize switch off, then on, each with a real drag."""
        for tiling in (False, True):
            record = evidence["edge_tiling_on" if tiling else "edge_tiling_off"] = {}
            self.focus_settings()
            if self.multitasking()["multitasking"]["edge_tiling"] is tiling:
                # Started off: change it away first, so the page is what sets it.
                self.choose_row(EDGE_TILING, edge_tiling=not tiling)
            self.choose_row(EDGE_TILING, edge_tiling=tiling)
            other = self.start_other()
            self.drag_to_edge(other, tiling, record)
            self.stop_other(other)

    def run_apps_edges_settings(self):
        """GNOME Settings' App Switching and Window Resize controls on the
        installed image, on the one output."""
        failures, evidence, original, tiling = [], {}, None, None
        self.settings_key, self.other_key = secrets.token_hex(8), None
        self.focus_trail, self.focus_tree = [], None
        errors = (RuntimeError, KeyError, TypeError, ValueError, IndexError, OSError, StopIteration,
                  subprocess.SubprocessError)
        try:
            original = evidence["original"] = self.app("wm-apps-edges", "get")
            scene = self.multitasking()
            tiling = scene["multitasking"]["edge_tiling"]
            self.tablet_move(*center((0, 0, *TOPLEVEL)), stage_extents(scene))
            self.app("wm-settings", "open", self.settings_key)
            self.focus_settings()
            self.app_switching(evidence)
            self.edge_tiling(evidence)
        except errors as error:
            failures.append(f"{type(error).__name__}: {error}")
            evidence["focus_trail"], evidence["focus_tree"] = self.focus_trail, self.focus_tree
            try:
                evidence["failure_scene"] = self.multitasking()
                self.frame("multitasking-apps-edges-failure.png")
            except errors as diagnostic:
                evidence["failure_diagnostic"] = f"{type(diagnostic).__name__}: {diagnostic}"
        finally:
            # One step each, so a failed one skips none of the others.
            steps = [lambda: self.app("wm-settings", "close", self.settings_key)]
            if self.other_key:
                steps.append(lambda: self.app("gates-stop", self.other_key))
            steps += [lambda n=name, v=value: self.app("wm-apps-edges", "set", n, v)
                      for name, value in (original or {}).items()]
            if tiling is not None:
                steps.append(lambda: self.multitasking_wait(
                    lambda s: [] if s["multitasking"]["edge_tiling"] is tiling else ["edge tiling was not restored"],
                    "the original settings"))
            for step in steps:
                try:
                    step()
                except errors as error:
                    failures.append(f"cleanup: {type(error).__name__}: {error}")
            self.save("multitasking-apps-edges.json", evidence)
        return failures

    # ---- V-SETTINGS-APPS -------------------------------------------------
    def settings_apps_tree(self, timeout=SETTINGS_APPS_REGISTER_TIMEOUT):
        """Settings' showing AT-SPI nodes, waiting while Settings registers on
        the accessibility bus."""
        deadline = time.monotonic() + timeout
        while True:
            try:
                return self.app("wm-settings", "tree", self.settings_key)["nodes"]
            except AppError as error:
                if "accessibility root is not unique" not in str(error) or time.monotonic() >= deadline:
                    raise
                time.sleep(0.3)

    def focus_settings_apps(self):
        """Focus GNOME Settings using app-scene."""
        def focused():
            scene = self.app("app-scene")
            window = self.settings_window(scene)
            return scene if window and scene.get("focused") == window["id"] else None
        scene = wait_for(lambda: (s := self.app("app-scene")) and self.settings_window(s) and s,
                         40, "GNOME Settings never mapped")
        window = self.settings_window(scene)
        if scene.get("focused") != window["id"]:
            x, y, width, _ = window["rect"]
            self.tablet_click(x + width / 2, y + 24, stage_extents(scene))
        return wait_for(focused, 15, "GNOME Settings never took focus")

    def settings_apps_bring(self, find, title, what):
        """Bring `find`'s node into the Settings window and return its settled
        screen centre, node and tree."""
        deadline, tabs, last = time.monotonic() + SETTINGS_APPS_TIMEOUT, 0, None
        while True:
            nodes = self.settings_apps_tree()
            window = self.settings_window(self.app("app-scene"))
            node = find(nodes)
            point = None
            if window is not None and node is not None:
                try:
                    point = widget_point(window["rect"], node["extents"])
                except GateError:
                    if not apps_focus_on(nodes, title):
                        if tabs >= SETTINGS_APPS_TAB_LIMIT:
                            raise AppError(f"Tab never brought {what} into view")
                        tabs += 1
                        deadline = time.monotonic() + SETTINGS_APPS_TIMEOUT
                        self.qmp.keys("tab")
            if point is not None and point == last:
                return point, node, nodes
            last = point
            if time.monotonic() >= deadline:
                raise AppError(f"Settings never showed {what} on screen")
            time.sleep(0.3)

    def toggle_apps_permission(self, key, title, subtitle, evidence):
        """Click one permission switch, verify its backing store updates, click
        again to restore it, and verify the backing store restores."""
        point, node, _ = self.settings_apps_bring(
            lambda nodes: apps_switch_row(nodes, title, subtitle),
            title,
            f"the {title!r} switch",
        )
        initial_checked = bool(node["checked"])
        before = self.app("app-settings-apps-store", "get")

        def matches(store, expected_checked):
            return store.get(key) == (["yes"] if expected_checked else ["no"])

        self.qmp.click(*point)
        toggled_checked = not initial_checked
        toggled_store = wait_for(
            lambda: (s := self.app("app-settings-apps-store", "get")) and (s if matches(s, toggled_checked) else None),
            15,
            f"toggling {title!r} did not update the backing store to {toggled_checked}",
        )
        wait_for(
            lambda: (sw := apps_switch_row(self.settings_apps_tree(), title, subtitle))
            and bool(sw["checked"]) is toggled_checked,
            10,
            f"the {title!r} switch state did not update to {toggled_checked}",
        )

        point, _, _ = self.settings_apps_bring(
            lambda nodes: apps_switch_row(nodes, title, subtitle),
            title,
            f"the {title!r} switch to restore",
        )
        self.qmp.click(*point)
        restored_store = wait_for(
            lambda: (s := self.app("app-settings-apps-store", "get"))
            and (s if matches(s, initial_checked) else None),
            15,
            f"restoring {title!r} did not update the backing store back to {initial_checked}",
        )
        wait_for(
            lambda: (sw := apps_switch_row(self.settings_apps_tree(), title, subtitle))
            and bool(sw["checked"]) is initial_checked,
            10,
            f"the {title!r} switch state did not restore to {initial_checked}",
        )
        evidence["toggles"][key] = {
            "label": title,
            "initial_checked": initial_checked,
            "before": before,
            "toggled": toggled_store,
            "restored": restored_store,
        }

    def settings_apps_background_control(self, evidence):
        """The portal enforces the Run in Background entry on a call from the
        app's own sandbox: refused at "no", granted at "yes". The caller
        restores the original entries."""
        notifications = serialize_settings_apps_store_value(
            self.app("app-settings-apps-store", "get")["notifications"], "notifications")
        control = evidence["background_control"] = {}
        for value, granted in (("no", False), ("yes", True)):
            store = self.app("app-settings-apps-store", "restore", json.dumps([value]), notifications)
            reply = self.app("app-settings-apps-background")
            control[value] = {"store": store, "reply": reply}
            if reply.get("event") != "background":
                raise AppError(f"RequestBackground got no answer: {reply.get('error')}")
            if reply.get("sandboxed") is not True:
                raise AppError("RequestBackground was not made from inside a Flatpak sandbox")
            response, background = reply.get("response"), reply.get("background")
            expected = (response == 0 and background is True) if granted else (response == 1 or background is False)
            if not expected:
                raise AppError(f"with the background store at {value!r}, RequestBackground answered "
                               f"Response {response}, background={background}")

    def settings_apps_banners(self):
        """The nodes of the shell's notification frame, or None while it
        cannot be read."""
        try:
            return self.app("gates-a11y", SETTINGS_APPS_BANNERS).get("nodes")
        except AppError:
            return None

    def settings_apps_banner_absent(self, title):
        """No notification named `title` for SETTINGS_APPS_HOLD seconds, seen
        in at least SETTINGS_APPS_READS readable trees; returns how many. A
        tree that cannot be read proves no absence."""
        begun, read = time.monotonic(), 0
        while time.monotonic() - begun < (SETTINGS_APPS_HOLD if read >= SETTINGS_APPS_READS
                                          else 3 * SETTINGS_APPS_HOLD):
            nodes = self.settings_apps_banners()
            if nodes is not None:
                read += 1
                if has(nodes, title, SETTINGS_APPS_BANNERS):
                    raise AppError(f"the notification {title!r} showed with the notifications store at 'no'")
            time.sleep(0.4)
        if read < SETTINGS_APPS_READS:
            raise AppError(f"the shell's notifications could not be read: {read} of its trees "
                           f"in {3 * SETTINGS_APPS_HOLD} s")
        return read

    def settings_apps_banner_shown(self, title):
        """The shell's notification tree once it names `title`."""
        def shown():
            nodes = self.settings_apps_banners()
            return nodes if nodes is not None and has(nodes, title, SETTINGS_APPS_BANNERS) else None
        return wait_for(shown, SETTINGS_APPS_BANNER_TIMEOUT, f"the notification {title!r} never showed "
                        "with the notifications store at 'yes'", interval=0.4)

    def settings_apps_notification_control(self, evidence):
        """The notifications entry is enforced on a call from the app's own
        sandbox: a Notification.AddNotification is not shown by the shell at
        "no" and is shown at "yes". The original entries are restored, and
        the notification removed, whatever happens."""
        before = self.app("app-settings-apps-store", "get")
        control = evidence["notification_control"] = {}
        sent, problems = [], []
        try:
            for value, granted in (("no", False), ("yes", True)):
                token = secrets.token_hex(6)
                ident, title = f"tuna-{value}-{token}", f"Tuna VM notification {value} {token}"
                record = control[value] = {"id": ident, "title": title,
                                           "store": self.settings_apps_set_entry("notifications", value)}
                sent.append(ident)  # a call that fails may still have posted it
                reply = record["reply"] = self.app("app-settings-apps-notify", ident, title)
                if reply.get("event") == "notify" and reply.get("sandboxed") is not True:
                    raise AppError("AddNotification was not called from inside a Flatpak sandbox")
                if granted:
                    if reply.get("event") != "notify":
                        raise AppError(f"AddNotification got no answer: {reply.get('error')}")
                    record["tree"] = self.settings_apps_banner_shown(title)
                    self.frame("settings-apps-notification.png")
                else:
                    # A refusal by the portal is enforcement too, but only one of AddNotification itself:
                    # a failed connection or an unreadable reply says nothing about the store.
                    if reply.get("event") == "refused" and reply.get("stage") != "AddNotification":
                        raise AppError(f"AddNotification was not answered by the portal: {reply}")
                    if reply.get("event") not in ("notify", "refused"):
                        raise AppError(f"AddNotification gave an unexpected answer: {reply}")
                    # The shell must show nothing either way.
                    record["trees_read"] = self.settings_apps_banner_absent(title)
        finally:
            for ident in sent:
                try:
                    removed = control.setdefault("removed", {})[ident] = self.app("app-settings-apps-unnotify", ident)
                    if removed.get("event") != "unnotify" or removed.get("id") != ident:
                        problems.append(f"RemoveNotification {ident} was not done: {removed}")
                    elif removed.get("sandboxed") is not True:
                        problems.append(f"RemoveNotification {ident} was not called from inside a Flatpak sandbox")
                except (RuntimeError, KeyError, TypeError, ValueError, OSError) as error:
                    problems.append(f"RemoveNotification {ident}: {type(error).__name__}: {error}")
            try:
                self.restore_settings_apps_store(before)
            except (RuntimeError, KeyError, TypeError, ValueError, OSError) as error:
                problems.append(f"restoring the store: {type(error).__name__}: {error}")
            control["cleanup_problems"] = problems
        if problems:
            raise AppError("; ".join(problems))

    def restore_settings_apps_store(self, store):
        """Write back every entry of a store as `app-settings-apps-store get` gave it."""
        return self.app("app-settings-apps-store", "restore",
                        *[serialize_settings_apps_store_value(store[key], key) for key in SETTINGS_APPS_STORE_KEYS])

    def settings_apps_set_entry(self, key, value):
        """Write one PermissionStore entry, leaving the others as they are."""
        store = self.app("app-settings-apps-store", "get")
        args = [serialize_settings_apps_store_value([value] if name == key else store[name], name)
                for name in SETTINGS_APPS_STORE_KEYS]
        return self.app("app-settings-apps-store", "restore", *args)

    def settings_apps_device_switch(self, evidence, row, record):
        """A device switch, shown because its entry exists, is on at 'yes' and
        writes the entry when clicked off and on."""
        key, title, subtitle = row
        # Settings reads the store when it opens the page, so seed, then reopen.
        self.app("wm-settings", "close", self.settings_key)
        record["seeded"] = self.settings_apps_set_entry(key, "yes")
        self.settings_key = secrets.token_hex(8)
        self.open_settings_apps_page(evidence)
        _, node, _ = self.settings_apps_bring(
            lambda nodes: apps_switch_row(nodes, title, subtitle), title, f"the {title!r} switch")
        if not node["checked"]:
            raise AppError(f"with the {key} store at 'yes', the {title!r} switch is off")
        self.frame(f"settings-apps-{key}.png")
        self.toggle_apps_permission(key, title, subtitle, record)

    def settings_apps_camera(self, evidence):
        """The Camera switch writes its PermissionStore entry, and the portal
        enforces that entry on a call from the app's own sandbox. The caller
        restores the original entries."""
        record = evidence["camera"] = {"toggles": {}, "control": {}}
        self.settings_apps_device_switch(evidence, SETTINGS_APPS_CAMERA, record)
        for value, response in (("no", 1), ("yes", 0)):
            seeded = self.settings_apps_set_entry("camera", value)
            reply = self.app("app-settings-apps-camera")
            record["control"][value] = {"store": seeded, "reply": reply}
            if reply.get("event") != "camera":
                raise AppError(f"AccessCamera got no answer: {reply.get('error')}")
            if reply.get("sandboxed") is not True:
                raise AppError("AccessCamera was not called from inside a Flatpak sandbox")
            if reply.get("response") != response:
                raise AppError(f"with the camera store at {value!r}, AccessCamera answered "
                               f"Response {reply.get('response')}")

    def settings_apps_microphone(self, evidence):
        """The Microphone switch writes its PermissionStore entry. No portal
        call from the sandbox is answered from it (xdg-desktop-portal 1.19.0
        neutralized the Device portal), so enforcement is not measured."""
        record = evidence["microphone"] = {"toggles": {}, "enforcement": "unmeasured"}
        self.settings_apps_device_switch(evidence, SETTINGS_APPS_MICROPHONE, record)

    def open_settings_apps_page(self, evidence, list_frame=None):
        """Open Settings > Apps and click through to the Flatpak app's page;
        returns that page's nodes."""
        self.app("wm-settings", "open", self.settings_key, "applications")
        self.focus_settings_apps()

        def list_settled():
            nodes = self.settings_apps_tree()
            evidence["last_tree"] = nodes
            status, detail = apps_list_ready(nodes)
            if status == "error":
                raise AppError(f"Settings > Apps showed {detail!r}")
            return (nodes, detail) if status == "ready" else None

        _, listed = wait_for(list_settled, SETTINGS_APPS_TIMEOUT,
                             "Settings > Apps did not list a native app and the Flatpak app")
        evidence["listed"] = listed
        if list_frame:
            self.frame(list_frame)

        point, _, _ = self.settings_apps_bring(
            lambda nodes: app_list_label(nodes, SETTINGS_APPS_NAME),
            SETTINGS_APPS_NAME,
            f"the row of {SETTINGS_APPS_NAME!r}",
        )
        self.qmp.click(*point)

        def page_opened():
            nodes = self.settings_apps_tree()
            evidence["last_tree"] = nodes
            return nodes if apps_page_permissions_shown(nodes) else None

        page_nodes = wait_for(page_opened, SETTINGS_APPS_TIMEOUT,
                              f"clicking {SETTINGS_APPS_NAME!r} did not open its Permissions page")
        return page_nodes

    def settings_apps_persistence(self, evidence):
        """Both switches, turned off with real clicks, are still off after
        Settings and the permission store have each been restarted."""
        record = evidence["persistence"] = {}
        off = ["no"]
        for key, title, subtitle in SETTINGS_APPS_TOGGLES:
            point, node, _ = self.settings_apps_bring(
                lambda nodes: apps_switch_row(nodes, title, subtitle), title, f"the {title!r} switch")
            if node["checked"]:
                self.qmp.click(*point)
            wait_for(lambda: self.app("app-settings-apps-store", "get")[key] == off, 15,
                     f"turning {title!r} off did not update the backing store")
            wait_for(lambda: (sw := apps_switch_row(self.settings_apps_tree(), title, subtitle))
                     and not sw["checked"], 10, f"the {title!r} switch did not turn off")

        def state():
            # The store call comes first: it activates a store that is not running.
            store = self.app("app-settings-apps-store", "get")
            return {"store": store, "processes": self.app("app-settings-apps-identity")}

        before = record["before"] = state()
        self.app("wm-settings", "close", self.settings_key)
        record["restart"] = self.app("app-settings-apps-restart-store", timeout=70)
        self.settings_key = secrets.token_hex(8)
        self.open_settings_apps_page(evidence)
        after = record["after"] = state()
        for name in ("store", "settings"):
            old, new = before["processes"][name], after["processes"][name]
            if not old or not new:
                raise AppError(f"no {name} process to compare across the restart: {old!r}, {new!r}")
            if (old["pid"], old["start_ticks"]) == (new["pid"], new["start_ticks"]):
                raise AppError(f"after the restart {name} is the same process: {new!r}")
        switches = record["switches_after"] = {}
        for key, title, subtitle in SETTINGS_APPS_TOGGLES:
            if after["store"][key] != off:
                raise AppError(f"the restart lost the {key} value: PermissionStore holds {after['store'][key]!r}")
            _, node, _ = self.settings_apps_bring(
                lambda nodes: apps_switch_row(nodes, title, subtitle), title, f"the {title!r} switch")
            switches[key] = bool(node["checked"])
            if switches[key]:
                raise AppError(f"after the restart the {title!r} switch shows the old state")
        self.frame("settings-apps-restarted.png")

    def run_settings_apps(self):
        """GNOME Settings' Apps page on the installed Marlin image (#361,
        P-ST-09)."""
        failures, evidence = [], {"app_id": SETTINGS_APPS_ID, "app_name": SETTINGS_APPS_NAME, "toggles": {}}
        self.settings_key = secrets.token_hex(8)
        original_store = None
        errors = (RuntimeError, KeyError, TypeError, ValueError, IndexError, OSError, StopIteration,
                  subprocess.SubprocessError)
        try:
            evidence["install"] = self.app("app-flatpak-apps-install", timeout=400)
            original_store = evidence["store_before"] = self.app("app-settings-apps-store", "get")
            page_nodes = self.open_settings_apps_page(evidence, "settings-apps-list.png")
            if apps_not_sandboxed_shown(page_nodes):
                raise AppError(f"{SETTINGS_APPS_NAME!r} showed {SETTINGS_APPS_NOT_SANDBOXED!r}")
            evidence["permissions_shown"] = True
            evidence["not_sandboxed_shown"] = False
            evidence["page_labels"] = [n["name"] for n in page_nodes if n["role"] == "label" and n["name"]]
            self.frame("settings-apps.png")

            for key, title, subtitle in SETTINGS_APPS_TOGGLES:
                self.toggle_apps_permission(key, title, subtitle, evidence)
            missing = [key for key, _, _ in SETTINGS_APPS_TOGGLES if key not in evidence["toggles"]]
            if missing:
                raise AppError(f"Settings > Apps did not toggle {', '.join(missing)}")
            self.settings_apps_background_control(evidence)
            self.settings_apps_notification_control(evidence)
            self.settings_apps_persistence(evidence)
            self.settings_apps_camera(evidence)
            self.settings_apps_microphone(evidence)
            evidence.pop("last_tree", None)  # kept only for a failed run
        except errors as error:
            failures.append(f"{type(error).__name__}: {error}")
            try:
                evidence["failure_scene"] = self.app("app-scene")
                self.frame("settings-apps-failure.png")
            except errors as diagnostic:
                evidence["failure_diagnostic"] = f"{type(diagnostic).__name__}: {diagnostic}"
        finally:
            steps = [lambda: self.app("wm-settings", "close", self.settings_key)]
            if original_store is not None:
                steps.append(lambda: self.restore_settings_apps_store(original_store))
            for step in steps:
                try:
                    step()
                except errors as error:
                    failures.append(f"cleanup: {type(error).__name__}: {error}")
            self.save("settings-apps.json", evidence)
        return failures

    # ---- V-DEFAULT-HANDLERS ----------------------------------------------
    def open_default_apps_page(self):
        """Open Settings > Apps and click through to its Default Apps page;
        returns the page's nodes."""
        self.app("wm-settings", "open", self.settings_key, "applications")
        self.focus_settings_apps()
        point, _, _ = self.settings_apps_bring(
            lambda nodes: default_apps_entry(nodes), DEFAULT_HANDLERS_PAGE, f"the {DEFAULT_HANDLERS_PAGE!r} row")
        self.qmp.click(*point)
        return wait_for(lambda: (n := self.settings_apps_tree()) and default_apps_row(n) is not None and n,
                        SETTINGS_APPS_TIMEOUT, f"the Default Apps page never showed its {DEFAULT_HANDLERS_ROW!r} row")

    def default_handler_check(self, state, key, what):
        """`state` names app `key` as the default of every Photos type, in
        xdg-mime and in mimeapps.list."""
        want = DEFAULT_HANDLERS_APPS[key][0]
        for mime in DEFAULT_HANDLERS_TYPES:
            for source in ("defaults", "mimeapps"):
                if state[source].get(mime) != want:
                    raise AppError(f"{what}: {source} says {state[source].get(mime)!r} for {mime}, not {want!r}")

    def default_handler_opens(self, key, what):
        """Opening the fixture through GIO starts app `key` once, on the fixture."""
        state = self.app("app-default-handlers", "open", timeout=40)
        if state["opened"] != [[key, state["fixture"]]]:
            raise AppError(f"{what}: opening the fixture launched {state['opened']!r}, "
                           f"not {key!r} once on {state['fixture']!r}")
        return state

    def default_handler_choose(self, key):
        """Open the Photos row's list with a real click and choose app `key`
        with real keys; returns once the row shows it."""
        name = DEFAULT_HANDLERS_APPS[key][1]
        point, _, _ = self.settings_apps_bring(
            default_apps_row, DEFAULT_HANDLERS_ROW, f"the {DEFAULT_HANDLERS_ROW!r} row")
        self.qmp.click(*point)
        wait_for(lambda: default_apps_list_labels(self.settings_apps_tree()) is not None, 10,
                 f"the {DEFAULT_HANDLERS_ROW!r} row's list did not open")
        for _ in range(DEFAULT_HANDLERS_STEPS):
            labels = default_apps_list_labels(self.settings_apps_tree())
            if labels is not None and name in labels:
                self.qmp.keys("ret")
                break
            self.qmp.keys("down")
            time.sleep(0.3)
        else:
            raise AppError(f"the {DEFAULT_HANDLERS_ROW!r} row's list never focused {name!r}")
        wait_for(lambda: default_apps_row_shows(self.settings_apps_tree(), name), 10,
                 f"the {DEFAULT_HANDLERS_ROW!r} row did not show {name!r} after Return")

    def run_default_handlers(self):
        """GNOME Settings' Default Apps page switches a type's handler, and
        GIO opens a file with it (#361, P-ST-09)."""
        failures, evidence = [], {"apps": DEFAULT_HANDLERS_APPS, "types": DEFAULT_HANDLERS_TYPES}
        self.settings_key = secrets.token_hex(8)
        prepared = False
        errors = (RuntimeError, KeyError, TypeError, ValueError, IndexError, OSError, StopIteration,
                  subprocess.SubprocessError)
        try:
            prepared = True
            evidence["prepare"] = self.app("app-default-handlers", "prepare", timeout=60)
            self.default_handler_check(evidence["prepare"], "a", "baseline")
            evidence["baseline_open"] = self.default_handler_opens("a", "baseline")

            nodes = self.open_default_apps_page()
            if not default_apps_row_shows(nodes, DEFAULT_HANDLERS_APPS["a"][1]):
                raise AppError(f"the {DEFAULT_HANDLERS_ROW!r} row does not start on {DEFAULT_HANDLERS_APPS['a'][1]!r}")
            self.default_handler_choose("b")
            self.frame("default-handlers.png")
            evidence["switched"] = wait_for(
                lambda: (s := self.app("app-default-handlers", "state"))
                and s["defaults"].get(DEFAULT_HANDLERS_TYPES[0]) == DEFAULT_HANDLERS_APPS["b"][0] and s,
                15, "choosing the handler in Settings did not change xdg-mime's default")
            self.default_handler_check(evidence["switched"], "b", "after the switch")
            evidence["switched_open"] = self.default_handler_opens("b", "after the switch")

            self.app("wm-settings", "close", self.settings_key)
            self.settings_key = secrets.token_hex(8)
            nodes = self.open_default_apps_page()
            if not default_apps_row_shows(nodes, DEFAULT_HANDLERS_APPS["b"][1]):
                raise AppError(f"after reopening Settings the {DEFAULT_HANDLERS_ROW!r} row lost "
                               f"{DEFAULT_HANDLERS_APPS['b'][1]!r}")
            self.frame("default-handlers-restarted.png")
            evidence["restarted"] = self.app("app-default-handlers", "state")
            self.default_handler_check(evidence["restarted"], "b", "after reopening Settings")

            # Negative control: the original handler, set outside Settings, launches again.
            evidence["restored"] = self.app("app-default-handlers", "set", "a")
            self.default_handler_check(evidence["restored"], "a", "after restoring")
            evidence["restored_open"] = self.default_handler_opens("a", "after restoring")
        except errors as error:
            failures.append(f"{type(error).__name__}: {error}")
            try:
                evidence["failure_scene"] = self.app("app-scene")
                self.frame("default-handlers-failure.png")
            except errors as diagnostic:
                evidence["failure_diagnostic"] = f"{type(diagnostic).__name__}: {diagnostic}"
            try:
                evidence["failure_tree"] = self.settings_apps_tree(timeout=2)
            except errors as diagnostic:
                evidence["failure_tree_diagnostic"] = f"{type(diagnostic).__name__}: {diagnostic}"
        finally:
            steps = [lambda: self.app("wm-settings", "close", self.settings_key)]
            if prepared:
                steps.append(lambda: evidence.__setitem__("cleanup", self.app("app-default-handlers", "cleanup")))
            for step in steps:
                try:
                    step()
                except errors as error:
                    failures.append(f"cleanup: {type(error).__name__}: {error}")
            if evidence.get("cleanup", {}).get("left"):
                failures.append(f"cleanup: the proof apps {evidence['cleanup']['left']} are still installed")
            self.save("default-handlers.json", evidence)
        return failures

    # ---- V-SCALE-MIXED ---------------------------------------------------
    def head_frame(self, head, name):
        """Capture one virtio-gpu head's scanout via QMP screendump (PPM)."""
        path = os.path.join(self.evidence, name)
        if os.path.exists(path):
            os.remove(path)
        self.qmp.cmd("screendump", filename=path, format="ppm", device="tuna-gpu", head=head)
        for _ in range(50):
            if os.path.exists(path) and os.path.getsize(path) > 0:
                return path
            time.sleep(0.1)
        raise AppError(f"screendump head {head} did not write {name}")

    def tablet_move(self, lx, ly, stage):
        sw, sh = stage
        ax = max(0, min(32767, round(lx * 32767 / sw)))
        ay = max(0, min(32767, round(ly * 32767 / sh)))
        self.qmp.cmd("input-send-event", events=[
            {"type": "abs", "data": {"axis": "x", "value": ax}},
            {"type": "abs", "data": {"axis": "y", "value": ay}},
        ])
        time.sleep(0.06)

    def tablet_click(self, lx, ly, stage, button="left"):
        self.tablet_move(lx, ly, stage)
        for down in (True, False):
            self.qmp.cmd("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": button}}])
            time.sleep(0.08)

    def super_drag(self, start, end, stage, steps=12, button="left"):
        held_key = False
        held_btn = False
        try:
            self.key("meta_l", True)
            held_key = True
            self.tablet_move(start[0], start[1], stage)
            self.qmp.cmd("input-send-event", events=[{"type": "btn", "data": {"down": True, "button": button}}])
            held_btn = True
            time.sleep(0.08)
            for step in range(1, steps + 1):
                lx = start[0] + (end[0] - start[0]) * step / steps
                ly = start[1] + (end[1] - start[1]) * step / steps
                self.tablet_move(lx, ly, stage)
            time.sleep(0.25)
        finally:
            if held_btn:
                self.qmp.cmd("input-send-event", events=[{"type": "btn", "data": {"down": False, "button": button}}])
                time.sleep(0.08)
            if held_key:
                self.key("meta_l", False)
        wait_for(lambda: self.app("app-scene").get("interactive_move_window") is None,
                 10, "Super+drag move did not release")

    def run_scale_mixed(self):
        failures = []
        steps = {}
        active_clients = []
        initial_mode = None
        primary_name = None
        try:
            initial = steps["initial_display"] = self.app("app-display")
            steps["initial_xml"] = xml_before = self.app("app-monitors-xml", "read")
            if len(initial["monitors"]) != 1:
                return [f"expected 1 initial monitor, got {len(initial['monitors'])}"]
            mon_a = initial["monitors"][0]
            primary_name = mon_a["connector"]
            initial_mode = pick_exact_mode(mon_a, *mon_a["preferred"])
            mode_a = pick_scale_mode(mon_a, (1.0, 1.25, 1.5, 2.0))
            if mode_a is None:
                return [f"{primary_name} lacks a mode supporting 1.0/1.25/1.5/2.0: {mon_a.get('mode_details')}"]
            wa, ha = mode_a["width"], mode_a["height"]

            # 1. Denied / unsupported cases and Revert Settings without saving.
            bad_scale = self.app("app-apply-monitors", str(initial["serial"]), "1",
                                 json.dumps([[0, 0, 1.3, 0, True, [[primary_name, mode_a["id"]]]]]))
            steps["denied_scale"] = bad_scale
            if bad_scale.get("ok"):
                failures.append("ApplyMonitorsConfig accepted unsupported scale 1.3")
            if initial_mode is not None:
                tiny = self.app("app-apply-monitors", str(initial["serial"]), "1",
                                json.dumps([[0, 0, 2.0, 0, True, [[primary_name, initial_mode["id"]]]]]))
                steps["denied_area"] = tiny
                if tiny.get("ok"):
                    failures.append(f"ApplyMonitorsConfig accepted scale 2.0 on {initial_mode['width']}x{initial_mode['height']}")
            stale = self.app("app-apply-monitors", str(initial["serial"] + 1), "1",
                             json.dumps([[0, 0, 1.25, 0, True, [[primary_name, mode_a["id"]]]]]))
            steps["denied_stale"] = stale
            if stale.get("ok"):
                failures.append("ApplyMonitorsConfig accepted a stale serial")

            reverted_apply = self.app("app-apply-monitors", str(initial["serial"]), "2",
                                      json.dumps([[0, 0, 1.25, 0, True, [[primary_name, mode_a["id"]]]]]))
            steps["revert_apply"] = reverted_apply
            if not reverted_apply.get("ok"):
                failures.append(f"persistent 125% before revert failed: {reverted_apply}")
            else:
                wait_for(lambda: (s := self.app("app-scene"))["display_config"].get("awaiting_confirmation")
                         and any(l.get("namespace") == "tuna-display-change" for l in s.get("layers") or ()),
                         10, "Keep these display settings? dialog did not appear for revert")
                xml_pending = self.app("app-monitors-xml", "read")
                if xml_pending != xml_before:
                    failures.append("monitors.xml changed before Keep Changes was confirmed")
                self.qmp.keys("esc")
                wait_for(lambda: (not self.app("app-scene")["display_config"].get("awaiting_confirmation")
                                  and abs(self.app("app-display")["logical"][0]["scale"] - 1.0) < 1e-3),
                         10, "Escape did not revert scale to 1.0")
                if self.app("app-monitors-xml", "read") != xml_before:
                    failures.append("Revert Settings wrote monitors.xml")

            # 2. Persistent 125% on primary output, saved to monitors.xml.
            cur = self.app("app-display")
            keep_125 = self.app("app-apply-monitors", str(cur["serial"]), "2",
                                json.dumps([[0, 0, 1.25, 0, True, [[primary_name, mode_a["id"]]]]]))
            if not keep_125.get("ok"):
                return failures + [f"persistent 125% failed: {keep_125}"]
            wait_for(lambda: self.app("app-scene")["display_config"].get("awaiting_confirmation"),
                     10, "125% persistent change did not await confirmation")
            self.qmp.keys("ret")
            wait_for(lambda: (not self.app("app-scene")["display_config"].get("awaiting_confirmation")
                              and self.app("app-monitors-xml", "read").get("exists")),
                     10, "Keep Changes did not confirm 125% and write monitors.xml")
            la125, lh125 = round(wa / 1.25), round(ha / 1.25)
            wait_for(lambda: output_rects(self.app("app-scene")) == {primary_name: [0, 0, la125, lh125]},
                     10, f"125% logical output was not {la125}x{lh125}")
            steps["xml_125"] = self.app("app-monitors-xml", "read")
            failures.extend(check_kept_scales(steps["xml_125"]["content"], {primary_name: 1.25}))

            key_125 = secrets.token_hex(8)
            active_clients.append(("wayland", key_125))
            self.app("app-scale-start", "wayland", key_125, timeout=60)
            st_125 = wait_for(lambda: (v := self.app("app-scale-state", "wayland", key_125))
                              and not scale_problems(v["client"], 1.25) and v,
                              10, "Wayland client did not receive wp_fractional_scale 1.25")
            steps["client_125"] = st_125["client"]
            self.app("app-scale-stop", "wayland", key_125)
            active_clients.remove(("wayland", key_125))

            # 3. Plug second output and apply persistent mixed DPI: 150% + 200%.
            self.set_head(1, 1920, 1080, x=la125, y=0)
            plugged = steps["plugged_display"] = wait_for(
                lambda: (d := self.app("app-display")) and len(d["monitors"]) == 2 and d,
                45, "second virtio-gpu output did not plug for mixed DPI", interval=1)
            mon_b = next(m for m in plugged["monitors"] if m["connector"] != primary_name)
            secondary_name = mon_b["connector"]
            mode_b = pick_scale_mode(mon_b, (2.0,))
            if mode_b is None:
                return failures + [f"{secondary_name} lacks a mode supporting 2.0: {mon_b.get('mode_details')}"]
            wb, hb = mode_b["width"], mode_b["height"]
            la, lha = round(wa / 1.5), round(ha / 1.5)
            lb, lhb = round(wb / 2.0), round(hb / 2.0)

            mixed_apply = self.app("app-apply-monitors", str(plugged["serial"]), "2", json.dumps([
                [0, 0, 1.5, 0, True, [[primary_name, mode_a["id"]]]],
                [la, 0, 2.0, 0, False, [[secondary_name, mode_b["id"]]]],
            ]))
            if not mixed_apply.get("ok"):
                return failures + [f"mixed DPI 150%+200% ApplyMonitorsConfig failed: {mixed_apply}"]
            wait_for(lambda: self.app("app-scene")["display_config"].get("awaiting_confirmation"),
                     10, "mixed DPI change did not await confirmation")
            self.qmp.keys("ret")
            wait_for(lambda: not self.app("app-scene")["display_config"].get("awaiting_confirmation"),
                     10, "Keep Changes did not confirm mixed DPI")
            expected_outs = {primary_name: [0, 0, la, lha], secondary_name: [la, 0, lb, lhb]}
            mixed_scene = wait_for(
                lambda: (s := self.app("app-scene")) and output_rects(s) == expected_outs and s,
                10, f"mixed DPI outputs did not settle to {expected_outs}")
            steps["mixed_scene"] = mixed_scene
            steps["mixed_display"] = self.app("app-display")
            failures.extend(top_bar_problems(mixed_scene, 2))
            if sorted(steps["mixed_display"]["logical"], key=lambda lm: lm["x"]) != [
                {"x": 0, "y": 0, "scale": 1.5, "transform": 0, "primary": True, "monitors": [primary_name]},
                {"x": la, "y": 0, "scale": 2.0, "transform": 0, "primary": False, "monitors": [secondary_name]},
            ]:
                failures.append(f"unexpected GetCurrentState logical layout: {steps['mixed_display']['logical']}")
            steps["xml_mixed"] = self.app("app-monitors-xml", "read")
            failures.extend(check_kept_scales(steps["xml_mixed"]["content"], {primary_name: 1.25}))
            failures.extend(check_kept_scales(steps["xml_mixed"]["content"], {primary_name: 1.5, secondary_name: 2.0}))

            panel_ppm = self.head_frame(0, "scale-mixed-panel-150.ppm")
            pw, ph, pdata = read_ppm(panel_ppm)
            if (pw, ph) != (wa, ha):
                failures.append(f"head 0 physical capture is {pw}x{ph}, not {wa}x{ha}")
            else:
                bar_in = ppm_pixel(pw, ph, pdata, 100, round(16 * 1.5))
                bar_out = ppm_pixel(pw, ph, pdata, 100, round(38 * 1.5))
                if bar_in != (0, 0, 0) or bar_out == (0, 0, 0):
                    failures.append(f"150% top bar physical pixels unexpected: inside={bar_in}, below={bar_out}")

            # 4. Wayland client across 150%/200% boundary: fractional scale, pointer, physical pixels.
            stage = stage_extents(mixed_scene)
            self.tablet_move(la // 2, lha // 2, stage)
            key_wl = secrets.token_hex(8)
            active_clients.append(("wayland", key_wl))
            self.app("app-scale-start", "wayland", key_wl, timeout=60)
            st_a = wait_for(lambda: (v := self.app("app-scale-state", "wayland", key_wl))
                            and v["window"] and not scale_problems(v["client"], 1.5) and v,
                            10, f"Wayland client on {primary_name} did not get scale 1.5")
            rect_a = st_a["window"]["rect"]
            before_clicks = st_a["client"]["clicks"]
            self.tablet_click(rect_a[0] + 180, rect_a[1] + 120, stage)
            self.tablet_move(rect_a[0] + 220, rect_a[1] + 150, stage)
            st_a_ptr = wait_for(lambda: (v := self.app("app-scale-state", "wayland", key_wl))
                                and v["client"]["clicks"] > before_clicks
                                and not pointer_problems(v["client"], v["scene"], v["window"]["rect"]) and v,
                                10, f"pointer click/motion mismatch on {primary_name} at 150%")
            steps["wl_on_a"] = st_a_ptr["client"]
            # Move pointer off the sampled corner before capturing head 0 pixels.
            head0_ppm = self.head_frame(0, "scale-mixed-wl-head0.ppm")
            w0, h0, d0 = read_ppm(head0_ppm)
            sx0, sy0 = round((rect_a[0] + 40) * 1.5), round((rect_a[1] + 40) * 1.5)
            rgb0 = ppm_pixel(w0, h0, d0, sx0, sy0)
            if not is_marker_rgb(rgb0):
                failures.append(f"head 0 client pixel at ({sx0},{sy0}) is {rgb0}, not magenta")

            # Drag to span A and B, overlapping B (200%) most.
            target_bx = la - round(rect_a[2] * 0.3)
            target_by = 120
            self.super_drag((rect_a[0] + rect_a[2] // 2, rect_a[1] + rect_a[3] // 2),
                            (target_bx + rect_a[2] // 2, target_by + rect_a[3] // 2), stage)
            st_b = wait_for(lambda: (v := self.app("app-scale-state", "wayland", key_wl))
                            and v["window"] and spans_outputs(v["window"]["rect"], v["scene"], primary_name, secondary_name)
                            and output_overlapping_most(v["window"]["rect"], v["scene"]) == secondary_name
                            and not scale_problems(v["client"], 2.0) and v,
                            10, f"spanning window mostly on {secondary_name} did not switch to scale 2.0")
            rect_b = st_b["window"]["rect"]
            before_clicks = st_b["client"]["clicks"]
            self.tablet_click(la + 140, rect_b[1] + 120, stage)
            self.tablet_move(la + 170, rect_b[1] + 150, stage)
            st_b_ptr = wait_for(lambda: (v := self.app("app-scale-state", "wayland", key_wl))
                                and v["client"]["clicks"] > before_clicks
                                and not pointer_problems(v["client"], v["scene"], v["window"]["rect"]) and v,
                                10, f"pointer click/motion mismatch on {secondary_name} at 200%")
            steps["wl_on_b"] = st_b_ptr["client"]
            head1_ppm = self.head_frame(1, "scale-mixed-wl-head1.ppm")
            w1, h1, d1 = read_ppm(head1_ppm)
            if (w1, h1) != (wb, hb):
                failures.append(f"head 1 physical capture is {w1}x{h1}, not {wb}x{hb}")
            else:
                sx1, sy1 = round(60 * 2.0), round((rect_b[1] + 40) * 2.0)
                rgb1 = ppm_pixel(w1, h1, d1, sx1, sy1)
                if not is_marker_rgb(rgb1):
                    failures.append(f"head 1 client pixel at ({sx1},{sy1}) is {rgb1}, not magenta")

            # Drag back left so the spanning window overlaps A (150%) most again.
            target_ax = la - round(rect_b[2] * 0.7)
            self.super_drag((rect_b[0] + rect_b[2] // 2, rect_b[1] + rect_b[3] // 2),
                            (target_ax + rect_b[2] // 2, target_by + rect_b[3] // 2), stage)
            st_back = wait_for(lambda: (v := self.app("app-scale-state", "wayland", key_wl))
                               and v["window"] and spans_outputs(v["window"]["rect"], v["scene"], primary_name, secondary_name)
                               and output_overlapping_most(v["window"]["rect"], v["scene"]) == primary_name
                               and not scale_problems(v["client"], 1.5) and v,
                               10, f"spanning window mostly back on {primary_name} did not return to scale 1.5")
            rect_back = st_back["window"]["rect"]
            before_clicks = st_back["client"]["clicks"]
            self.tablet_click(rect_back[0] + 80, rect_back[1] + 120, stage)
            self.tablet_move(rect_back[0] + 110, rect_back[1] + 140, stage)
            st_back_ptr = wait_for(lambda: (v := self.app("app-scale-state", "wayland", key_wl))
                                   and v["client"]["clicks"] > before_clicks
                                   and not pointer_problems(v["client"], v["scene"], v["window"]["rect"]) and v,
                                   10, f"pointer click/motion mismatch returning to {primary_name} at 150%")
            steps["wl_back_a"] = st_back_ptr["client"]
            self.app("app-scale-stop", "wayland", key_wl)
            active_clients.remove(("wayland", key_wl))

            # 5. Genuine X11 client on fractional 150% output.
            self.tablet_move(la // 2, lha // 2, stage)
            key_x11 = secrets.token_hex(8)
            active_clients.append(("x11", key_x11))
            st_x11 = self.app("app-scale-start", "x11", key_x11, timeout=60)
            rx = st_x11["window"]["rect"]
            self.tablet_click(rx[0] + rx[2] // 2, rx[1] + rx[3] // 2, stage)
            self.tablet_move(rx[0] + rx[2] // 2 + 40, rx[1] + rx[3] // 2 + 40, stage)
            st_x11_after = wait_for(lambda: (v := self.app("app-scale-state", "x11", key_x11))
                                    and v["client"]["clicks"] >= 1 and v,
                                    10, "X11 client at 150% did not receive QMP click")
            steps["x11_150"] = st_x11_after["client"]
            x11_ppm = self.head_frame(0, "scale-mixed-x11-head0.ppm")
            wx0, hx0, dx0 = read_ppm(x11_ppm)
            sxx, syx = round((rx[0] + 40) * 1.5), round((rx[1] + 40) * 1.5)
            rgb_x11 = ppm_pixel(wx0, hx0, dx0, sxx, syx)
            if not is_marker_rgb(rgb_x11):
                failures.append(f"X11 pixel at 150% ({sxx},{syx}) is {rgb_x11}, not magenta")
            self.app("app-scale-stop", "x11", key_x11)
            active_clients.remove(("x11", key_x11))

            # 6. Hotplug scale preservation from tuna/monitors.xml.
            self.set_head(1, 0, 0)
            unplugged = wait_for(
                lambda: (d := self.app("app-display")) and len(d["monitors"]) == 1
                and len(d["logical"]) == 1 and abs(d["logical"][0]["scale"] - 1.25) < 1e-3 and d,
                30, "unplugging second head did not restore saved 1.25 scale for primary", interval=1)
            steps["hotplug_unplugged"] = unplugged
            self.set_head(1, 1920, 1080, x=la125, y=0)
            replugged = wait_for(
                lambda: (d := self.app("app-display")) and len(d["monitors"]) == 2
                and len(d["logical"]) == 2
                and any(lm["monitors"] == [primary_name] and abs(lm["scale"] - 1.5) < 1e-3 for lm in d["logical"])
                and any(lm["monitors"] == [secondary_name] and abs(lm["scale"] - 2.0) < 1e-3 for lm in d["logical"])
                and d,
                45, "replugging second head did not restore saved 1.5 + 2.0 mixed-DPI layout from monitors.xml",
                interval=1)
            steps["hotplug_replugged"] = replugged
        except (AppError, KeyError, TypeError, ValueError, OSError) as error:
            failures.append(f"{type(error).__name__}: {error}")
        finally:
            for role, key in list(active_clients):
                try:
                    self.app("app-scale-stop", role, key)
                except AppError:
                    pass
            try:
                self.app("app-monitors-xml", "clear")
            except AppError:
                pass
            try:
                self.set_head(1, 0, 0)
                wait_for(lambda: (d := self.app("app-display")) and len(d["monitors"]) == 1 and d,
                         20, "cleanup: second head unplug", interval=1)
                if primary_name and initial_mode is not None:
                    cur = self.app("app-display")
                    self.app("app-apply-monitors", str(cur["serial"]), "1",
                             json.dumps([[0, 0, 1.0, 0, True, [[primary_name, initial_mode["id"]]]]]))
            except AppError:
                pass
            self.save("scale-mixed.json", steps)
        return failures


def backdrop_problems(frame, scene, connector, scale, name, style, stale=None):
    """One head's captured frame against the picture its output should draw, as
    (problems, what was compared). `stale` is the (output, desktop, scale) of a
    layout this head must no longer show."""
    width, height, pixels = frame
    output, desktop = output_rects(scene)[connector], (0, 0, *stage_extents(scene))
    if max(abs(width - output[2] * scale), abs(height - output[3] * scale)) > 2:
        return [f"its capture is {width}x{height}, not {output} at {scale:.0%}"], {"compared": 0}
    area = picture_area(style, output, desktop, scale, (width, height))
    want = steady_colors(name, area, desktop_points(scene, output, scale, (width, height)))
    record = {"output": output, "scale": scale, "area": area, "compared": len(want)}
    if len(want) < BACKDROP_POINTS:
        covers = [w["rect"] for w in scene.get("windows") or []]
        return [f"too little of the desktop is clear: {len(want)} points, windows {covers}"], record
    # The points must tell this placement from every other and from no picture.
    others = {other: picture_area(other, output, desktop, scale, (width, height)) for other in BACKDROP_STYLES}
    if stale:
        others["the unplugged layout"] = picture_area(style, *stale, (width, height))
    telling = record["telling"] = {
        other: sum(area_color(name, place, *point) != color for point, color in want.items())
        for other, place in others.items() if place != area}
    telling["primary-color"] = sum(color != MAGENTA for color in want.values())
    if min(telling.values()) < BACKDROP_TELLING:
        return [f"the points do not tell {style} from the rest: {telling}"], record
    wrong = [(point, seen, color) for point, color in want.items()
             if not near_color(seen := ppm_pixel(width, height, pixels, *point), color, COLOR_TOLERANCE)]
    record["wrong"] = len(wrong)
    return ([f"{len(wrong)} of {len(want)} points are not {name} {style}, first "
             + ", ".join(f"{point} is {seen}, not {color}" for point, seen, color in wrong[:3])] if wrong else [],
            record)


def source_patches(area, picture, points):
    """The part of a `picture` (width, height), drawn over `area` of a head,
    under the STOCK_PATCH square round each point: (width, height, corners)."""
    left, top, wide, high = area
    width, height = (math.ceil(STOCK_PATCH * whole / drawn) for whole, drawn in zip(picture, (wide, high)))
    return width, height, [
        (min(max(int((x - STOCK_PATCH // 2 - left) * picture[0] / wide), 0), picture[0] - width),
         min(max(int((y - STOCK_PATCH // 2 - top) * picture[1] / high), 0), picture[1] - height)) for x, y in points]


def patch_mean(frame, x, y):
    """The mean colour of the STOCK_PATCH square round one of a frame's pixels."""
    around = range(-(STOCK_PATCH // 2), STOCK_PATCH // 2 + 1)
    pixels = [ppm_pixel(*frame, x + dx, y + dy) for dy in around for dx in around]
    return tuple(round(sum(channel) / len(pixels), 1) for channel in zip(*pixels))


def stock_problems(frame, size, scene, connector, scale, role, reference):
    """The captured head against the `role` picture of stock_reference, as
    (problems, what was compared)."""
    if scene.get("overview_open"):
        return ["the overview is open"], {"compared": 0}
    if tuple(frame[:2]) != size:
        return [f"the capture is {frame[0]}x{frame[1]}, not {size}"], {"compared": 0}
    other = {"light": "dark", "dark": "light"}[role]
    clear = desktop_points(scene, output_rects(scene)[connector], scale, size)
    smooth = [point for point in clear if all(reference[r][point][1] <= STOCK_SPREAD for r in reference)]
    record = {"clear": len(clear), "compared": len(smooth)}
    if len(smooth) < BACKDROP_POINTS:
        covers = [w["rect"] for w in scene.get("windows") or []]
        return [f"too little of the desktop is clear and smooth: {len(smooth)} points, windows {covers}"], record
    # No colour may pass for two of the light picture, the dark one and magenta.
    colors = {point: (reference[role][point][0], reference[other][point][0], MAGENTA) for point in smooth}
    record["telling"] = sum(not any(near_color(a, b, 2 * STOCK_TOLERANCE) for a, b in ((want, not_), (want, plain)))
                            for want, not_, plain in colors.values())
    if record["telling"] < BACKDROP_POINTS:
        return [f"light, dark and magenta cannot be told apart: {record['telling']} of {len(smooth)} points"], record
    seen = {point: patch_mean(frame, *point) for point in smooth}
    wrong = [point for point in smooth if not near_color(seen[point], colors[point][0], STOCK_TOLERANCE)]
    record.update(wrong=len(wrong), magenta=sum(near_color(seen[p], MAGENTA, STOCK_TOLERANCE) for p in wrong),
                  other=sum(near_color(seen[p], colors[p][1], STOCK_TOLERANCE) for p in wrong),
                  furthest=max(abs(a - b) for p in smooth for a, b in zip(seen[p], colors[p][0])),
                  sample=[{"point": p, "seen": seen[p], "want": colors[p][0]} for p in (wrong or smooth)[:5]])
    if not wrong:
        return [], record
    point = wrong[0]
    return [f"{len(wrong)} of {len(smooth)} points are not the {role} picture, first {point} is {seen[point]}, not "
            f"{colors[point][0]}; {record['other']} show the {other} picture, "
            f"{record['magenta']} the magenta primary-color"], record


def pick_exact_mode(monitor, width, height):
    for mode in monitor.get("mode_details") or ():
        if mode["width"] == width and mode["height"] == height:
            return mode
    return None


def pick_scale_mode(monitor, required_scales):
    candidates = []
    for mode in monitor.get("mode_details") or ():
        supported = mode.get("supported_scales") or ()
        if all(any(abs(s - req) < 1e-3 for s in supported) for req in required_scales):
            candidates.append((mode["width"] * mode["height"], mode))
    return min(candidates, key=lambda item: item[0])[1] if candidates else None


def picture_area(style, output, desktop, scale, size, picture=(PICTURE_SIZE, PICTURE_SIZE)):
    """Where one output of `size` physical pixels draws a picture of `picture` pixels, as
    (x, y, width, height) in those pixels: Mutter 51 meta-background.c
    get_texture_area on the monitor's scaled rectangle, as `source_coordinate`
    in crates/wallpaper/src/background.rs. `output` and `desktop`, the union of
    the outputs, are logical."""
    width, height = size
    if style == "stretched":
        return 0, 0, width, height
    if style == "spanned":
        return (round((desktop[0] - output[0]) * scale), round((desktop[1] - output[1]) * scale),
                round(desktop[2] * scale), round(desktop[3] * scale))
    # Centered is the picture's own size in physical pixels at every scale.
    ratio = {"centered": 1, "zoom": max(width / picture[0], height / picture[1])}[style]
    wide, high = (int(side * ratio) for side in picture)
    return width // 2 - wide // 2, height // 2 - high // 2, wide, high


def area_color(name, area, x, y):
    """The colour a head shows at one pixel: the picture's, or primary-color
    where the picture does not reach."""
    left, top, width, height = area
    column, row = (x - left) * PICTURE_SIZE / width, (y - top) * PICTURE_SIZE / height
    if not (0 <= column < PICTURE_SIZE and 0 <= row < PICTURE_SIZE):
        return MAGENTA
    return picture_color(name, column, row)


def steady_colors(name, area, points):
    """The expected colour at each point that lies BACKDROP_MARGIN inside it."""
    steady = {}
    for x, y in points:
        around = {area_color(name, area, x + dx, y + dy)
                  for dx in (-BACKDROP_MARGIN, 0, BACKDROP_MARGIN) for dy in (-BACKDROP_MARGIN, 0, BACKDROP_MARGIN)}
        if len(around) == 1:
            steady[x, y] = around.pop()
    return steady


def desktop_points(scene, output, scale, size):
    """The physical pixels of BACKDROP_GRID on one output where only the
    desktop is drawn: clear of windows (and their shadows), of the pointer and
    of every layer surface but one covering a whole output, which draws nothing
    on an idle desktop."""
    outputs = [o["rect"] for o in scene["outputs"]]
    covers = [(window["rect"], 40) for window in scene.get("windows") or []
              if window.get("workspace") in (None, scene.get("active_workspace"))]
    covers += [(layer["rect"], 8) for layer in scene.get("layers") or []
               if not any(contains(layer["rect"], rect) for rect in outputs)]
    if scene.get("pointer_position"):
        covers.append(([*scene["pointer_position"], 1, 1], 40))
    grown = [(x - pad, y - pad, w + 2 * pad, h + 2 * pad) for (x, y, w, h), pad in covers]
    columns, rows = BACKDROP_GRID
    points = [(int((i + 0.5) * size[0] / columns), int((j + 0.5) * size[1] / rows))
              for j in range(rows) for i in range(columns)]
    return [(x, y) for x, y in points
            if not any(inside((output[0] + x / scale, output[1] + y / scale), rect) for rect in grown)]


def output_rects(scene):
    return {o["name"]: o["rect"] for o in scene.get("outputs") or ()}


def stage_extents(scene):
    rects = [o["rect"] for o in scene.get("outputs") or ()]
    if not rects:
        return TOPLEVEL
    return (max(r[0] + r[2] for r in rects), max(r[1] + r[3] for r in rects))


def overlap_area(rect, other):
    w = min(rect[0] + rect[2], other[0] + other[2]) - max(rect[0], other[0])
    h = min(rect[1] + rect[3], other[1] + other[3]) - max(rect[1], other[1])
    return max(w, 0) * max(h, 0)


def output_overlapping_most(rect, scene):
    best, best_area = None, -1
    for out in sorted(scene.get("outputs") or (), key=lambda item: not item.get("primary")):
        area = overlap_area(rect, out["rect"])
        if area > best_area:
            best, best_area = out["name"], area
    return best if best_area > 0 else None


def x11_resize_problems(before, after):
    """The window grew by the drag from its far corner, and the X11 client
    was allocated exactly that size."""
    old, new = before["window"]["rect"], (after["window"] or {}).get("rect")
    if new is None:
        return ["the X11 window went away while it was resized"]
    problems = []
    grown = (new[2] - old[2], new[3] - old[3])
    # The absolute pointer has 32768 steps an axis: a pixel of rounding.
    if new[:2] != old[:2] or any(abs(got - want) > 1 for got, want in zip(grown, RESIZE)):
        problems.append(f"a Super+middle drag by {list(RESIZE)} took the X11 window from {old} to {new}")
    if after["client"]["size"] != new[2:]:
        problems.append(f"the X11 client was allocated {after['client']['size']}, not {new[2:]}")
    return problems


def x11_dialog_window(value, xid):
    return next((w for w in value["scene"]["windows"] or [] if w.get("x11_window_id") == xid), None)


def x11_dialog_problems(value):
    """The app's own X11 dialog is the focused transient child of its window,
    stacked above it and centred on it."""
    parent, opened = value["window"], value["client"]["dialog"]
    dialog = x11_dialog_window(value, opened["xid"]) if opened else None
    if parent is None or dialog is None:
        return ["the X11 app's dialog never mapped as a window"]
    problems = []
    if dialog.get("parent_window_id") != parent["id"]:
        problems.append(f"the dialog's parent is {dialog.get('parent_window_id')}, not the app's window {parent['id']}")
    if value["scene"]["focused"] != dialog["id"]:
        problems.append(f"window {value['scene']['focused']} has focus, not the dialog {dialog['id']}")
    order = value["scene"]["stacking"] or []
    if dialog["id"] not in order or parent["id"] not in order or order.index(dialog["id"]) < order.index(parent["id"]):
        problems.append(f"the dialog {dialog['id']} is not above its parent {parent['id']}: {order}")
    if abs(center(dialog["rect"])[0] - center(parent["rect"])[0]) > 2:
        problems.append(f"the dialog {dialog['rect']} is not centred on its parent {parent['rect']}")
    return problems


def protocol_problem(result):
    """Why one protocol-probe run did not pass, or None."""
    code = result["exit"]
    if code in (124, 137):
        return f"exit {code}: timed out"
    if code != 0:
        why = next((line for line in result["stderr"].splitlines() if line.startswith("FAIL")), None)
        return f"exit {code}: {why or 'no FAIL line; ' + result['stderr'].strip()[:200]}"
    if not any(line.startswith("ok ") for line in result["stdout"].splitlines()):
        return "exit 0 without an 'ok ' line"
    return None


def spans_outputs(rect, scene, first, second):
    rects = output_rects(scene)
    return (first in rects and second in rects
            and overlap_area(rect, rects[first]) > 0 and overlap_area(rect, rects[second]) > 0)


def scale_problems(client, expected_scale):
    reported = (client or {}).get("scale")
    wire = round(expected_scale * 120) / 120
    if reported is None or abs(reported - wire) > 1e-3:
        return [f"client scale is {reported}, not {wire:g} (output {expected_scale:g})"]
    return []


def pointer_problems(client, scene, rect, tolerance=1.5):
    motion = (client or {}).get("motion")
    pointer = (scene or {}).get("pointer_position")
    if motion is None or pointer is None or rect is None:
        return [f"missing pointer sample (client={motion}, pointer={pointer}, rect={rect})"]
    want = (pointer[0] - rect[0], pointer[1] - rect[1])
    if math.hypot(motion[0] - want[0], motion[1] - want[1]) > tolerance:
        return [f"client motion {motion} != logical {want} (pointer={pointer}, rect={rect[:2]})"]
    return []


def check_kept_scales(xml_text, expected):
    root = ET.fromstring(xml_text)
    want = sorted(expected)
    for config in root.findall("configuration"):
        found = {}
        for lm in config.findall("logicalmonitor"):
            scale = float(lm.findtext("scale", "1"))
            for c in lm.findall("monitor/monitorspec/connector"):
                if c.text:
                    found[c.text] = scale
        if sorted(found) == want:
            mismatches = {k: (found[k], v) for k, v in expected.items() if abs(found[k] - v) > 1e-3}
            return [f"monitors.xml scales for {want} are {found}, not {expected}"] if mismatches else []
    return [f"no saved monitors.xml configuration for {want}"]


def read_ppm(path):
    with open(path, "rb") as stream:
        data = stream.read()
    tokens = []
    idx = 0
    n = len(data)
    while len(tokens) < 4 and idx < n:
        if data[idx:idx + 1] == b"#":
            end = data.find(b"\n", idx)
            idx = n if end < 0 else end + 1
        elif data[idx:idx + 1] in b" \t\r\n":
            idx += 1
        else:
            start = idx
            while idx < n and data[idx:idx + 1] not in b" \t\r\n#":
                idx += 1
            tokens.append(data[start:idx].decode("ascii"))
    if len(tokens) != 4 or tokens[0] != "P6" or tokens[3] != "255":
        raise ValueError(f"unsupported PPM header: {tokens}")
    # Exactly one whitespace byte separates maxval (255) from pixel bytes.
    idx += 1
    width, height = int(tokens[1]), int(tokens[2])
    pixels = data[idx:idx + width * height * 3]
    if len(pixels) != width * height * 3:
        raise ValueError(f"truncated PPM {width}x{height}: {len(pixels)} bytes")
    return width, height, pixels


def ppm_pixel(width, height, pixels, x, y):
    if not (0 <= x < width and 0 <= y < height):
        raise ValueError(f"pixel ({x},{y}) outside {width}x{height}")
    offset = (y * width + x) * 3
    return (pixels[offset], pixels[offset + 1], pixels[offset + 2])


def is_marker_rgb(rgb):
    return rgb[0] > 200 and rgb[1] < 60 and rgb[2] > 200


def serialize_settings_apps_store_value(value, key):
    """Serialize one PermissionStore entry (`None` or `list[str]`), or fail."""
    if value is not None and not (isinstance(value, list) and all(isinstance(item, str) for item in value)):
        raise ValueError(f"unexpected {key} PermissionStore value: {value!r}")
    return json.dumps(value)


def apps_node_texts(nodes):
    """Cleaned name, description and text strings across showing AT-SPI nodes."""
    for node in nodes:
        for field in ("name", "description", "text"):
            value = (node.get(field) or "").replace("_", "")
            if value:
                yield value


def apps_error_text(nodes):
    """First empty/error placeholder shown in Settings > Apps, or None."""
    texts = list(apps_node_texts(nodes))
    return next((err for err in SETTINGS_APPS_ERRORS if any(err in text for text in texts)), None)


def app_list_label(nodes, title):
    """The showing row/label for app `title` in Settings > Apps, ignoring
    top-level window frames."""
    for index, node in enumerate(nodes):
        if node["role"] in ("application", "frame", "window", "dialog"):
            continue
        if node["role"] == "list item":
            if node["name"] == title:
                return node
            for child in nodes[index + 1:]:
                if child["depth"] <= node["depth"]:
                    break
                if child["role"] == "label" and child["name"] == title:
                    return child
    if title != "Settings":
        for node in nodes:
            if node["role"] == "label" and node["name"] == title:
                return node
    return None


def apps_list_ready(nodes):
    """Status of the Settings > Apps list: ('error', text), ('ready', detail), or
    ('waiting', None)."""
    err = apps_error_text(nodes)
    if err is not None:
        return "error", err
    native = next((name for name in SETTINGS_APPS_NATIVE if app_list_label(nodes, name) is not None), None)
    flatpak_node = app_list_label(nodes, SETTINGS_APPS_NAME)
    if native is not None and flatpak_node is not None:
        return "ready", {"native": native, "flatpak": SETTINGS_APPS_NAME}
    return "waiting", None


def apps_page_permissions_shown(nodes):
    """Whether the app details page is showing its Permissions section."""
    return any(node["role"] not in ("application", "frame", "window", "dialog")
               and node["name"].replace("_", "") == SETTINGS_APPS_PERMISSIONS
               for node in nodes)


def apps_not_sandboxed_shown(nodes):
    """Whether 'App is not sandboxed' is shown on the app details page."""
    return any(SETTINGS_APPS_NOT_SANDBOXED in text for text in apps_node_texts(nodes))


def apps_focus_on(nodes, title):
    """Whether keyboard focus is on a widget/row carrying `title`."""
    for index, node in enumerate(nodes):
        if not node.get("focused") or node["role"] in ("application", "frame", "window", "dialog"):
            continue
        if (node["name"].replace("_", "") == title
                or (node.get("description") or "").replace("_", "") == title
                or title in (text.replace("_", "") for text in labels_under(nodes, index))):
            return True
    return False


def default_apps_entry(nodes):
    """The label of the Apps list's row that opens the Default Apps page."""
    return next((node for node in nodes if node["role"] == "label"
                 and node["name"].replace("_", "") == DEFAULT_HANDLERS_PAGE), None)


def default_apps_row(nodes):
    """The Default Apps page's one combo row for Photos, or None."""
    rows = [node for node in nodes if node["role"] == "combo box"
            and node["name"].replace("_", "") == DEFAULT_HANDLERS_ROW]
    if len(rows) > 1:
        raise GateError(f"{len(rows)} rows are called {DEFAULT_HANDLERS_ROW!r}")
    return rows[0] if rows else None


def default_apps_row_shows(nodes, name):
    """Whether the Photos row shows app `name`. AdwComboRow draws its current
    app inside a list item, so labels in list items count, except while an
    item of the row's open list has focus."""
    for index, node in enumerate(nodes):
        if node["role"] == "combo box" and node["name"].replace("_", "") == DEFAULT_HANDLERS_ROW:
            shown = []
            for inner in nodes[index + 1:]:
                if inner["depth"] <= node["depth"]:
                    break
                if inner["role"] == "list item" and inner.get("focused"):
                    return False
                if inner["role"] == "label":
                    shown.append(inner["name"])
            return name in shown
    return False


def default_apps_list_labels(nodes):
    """The labels of the focused item of an open app list, or None."""
    for index, node in enumerate(nodes):
        if node["role"] == "list item" and node.get("focused"):
            return labels_under(nodes, index)
    return None


def apps_switch_row(nodes, title, subtitle=None):
    """The one switch of the row with `title` (or `subtitle`), or None."""
    targets = {title} | ({subtitle} if subtitle else set())
    found, outer = [], None
    for index, node in enumerate(nodes):
        if outer is not None and node["depth"] > outer:
            continue
        outer = None
        if node["role"] != "switch":
            continue
        depth = outer = node["depth"]
        if ((node.get("description") or "").replace("_", "") in targets
                or node["name"].replace("_", "") in targets):
            found.append(node)
            continue
        labels = {text.replace("_", "") for text in labels_under(nodes, index)}
        for above in range(index - 1, -1, -1):
            if labels:
                break
            if nodes[above]["depth"] >= depth:
                continue
            depth = nodes[above]["depth"]
            labels = {text.replace("_", "") for text in labels_under(nodes, above)}
        if labels & targets:
            found.append(node)
    if len(found) > 1:
        raise AppError(f"{len(found)} switches match {title!r}")
    return found[0] if found else None


X11_APP_GATES = {
    "V-X11-RESIZE": "a real Super+middle-button drag from its lower right corner grows an X11 app's window by the "
                    "drag; the client is allocated that size and paints the new corner (app-integration/x11-apps.json)",
    "V-X11-DIALOG": "an X11 app's own dialog maps as the focused transient child, above its window and centred on it, "
                    "and takes a real key its parent does not; Escape closes it and focus returns "
                    "(app-integration/x11-apps.json, x11-dialog.png)",
    "V-X11-CLIPBOARD": "text copied with a real key in an X11 app pastes in a native Wayland app, and the other way "
                       "round (app-integration/x11-apps.json)",
    "V-X11-CAPTURE": "real Alt+Print saves the focused X11 window alone, at its size, its own pixels throughout "
                     "(app-integration/x11-apps.json)",
}
GATES = ("V-XWAYLAND", *X11_APP_GATES, "V-PICKER", "V-PICKER-LOCKED", "V-INTROSPECT-SCREEN", "V-MULTI-OUTPUT",
         "V-INTROSPECT-SANDBOX", "V-INTROSPECT-TRANSIENT", "V-INTROSPECT-PICK", "V-INTROSPECT-X11",
         "V-SERVICE-BOUNDARY", "V-PICKER-FLATPAK", "V-PICKER-TEARDOWN", "V-CAPTURE-LOCK", "V-CAPTURE-CAST-PIXELS",
         "V-CAPTURE-CAST-MONITOR", "V-CAPTURE-SCREENSHOT", "V-CAPTURE-SCREENSHOT-MULTI", "V-CAPTURE-SCREENSHOT-POINTER",
         "V-CAPTURE-SCREENCAST", "V-CAPTURE-PICK-COLOR", "V-REMOTE-LOCK", "V-REMOTE-KEYSYM", "V-REMOTE-TOUCH",
         "V-REMOTE-CLIPBOARD", "V-GLOBAL-SHORTCUTS",
         "V-SWITCH-MONITOR", "V-SCALE-MIXED", "V-BACKGROUND-OUTPUTS", "V-BACKGROUND-STOCK",
         "V-PICKER-OUTPUTS", SETTINGS_GATE, APPS_EDGES_GATE, SETTINGS_APPS_GATE, DEFAULT_HANDLERS_GATE,
         "V-REMOVABLE-MEDIA", "V-MOUNT-HANDLER", "V-ENCRYPTED-MEDIA",
         "V-CLOUDDRIVE-MOUNT", "V-IME", "V-SHORTCUT-INHIBIT", "V-VIEWPORTER", "V-PROTOCOL-CLIENTS")


DBUS_ERROR = "org.freedesktop.DBus.Error."
# The calls an untrusted app must be denied, by tuna-vm-service-boundary's
# case names; run at baseline, while a forged name is held, and while locked.
DENIAL_CONTROLS = ("typed-portal", "typed-file-chooser", "typed-global-shortcuts", "introspect-windows",
                   "screencast-session", "screenshot", "screencast", "remote-desktop-session")
CONTROL_COUNT = len(DENIAL_CONTROLS)
CONNECTION_LIMIT = 32
# Its other cases: the D-Bus error each must end in, or None for a display
# that must complete wl_display.sync.
BOUNDARY_CASES = {"typed-0": "InvalidArgs", "typed-4": "InvalidArgs", "tag-1025": "InvalidArgs",
                  "tag-1024": None, "tag-wrong-type": None, "connection-bound": "LimitsExceeded",
                  "slot-release": None}
FORGED_NAMES = ("org.freedesktop.impl.portal.desktop.gnome", "org.gnome.Settings.GlobalShortcutsProvider",
                "org.gnome.Nautilus")


# V-INTROSPECT-TRANSIENT: tuna-vm-app-integration's introspect_refusals calls,
# and GetAppState's error once Introspect refuses the portal backend.
INTROSPECT_CALLS = tuple(f"{dest} {method}" for dest in ("org.gnome.Shell", "org.gnome.Shell.Introspect")
                         for method in ("GetRunningApplications", "GetWindows"))
PORTAL_REFUSED = "org.freedesktop.portal.Error.Failed"


def refusal_problems(where, answer):
    """Introspect denied the ordinary caller every list, and the portal
    backend its own only while locked."""
    problems = [f"{where}: ordinary caller's {call} was not denied: {answer['direct'].get(call, 'not run')}"
                for call in INTROSPECT_CALLS if answer["direct"].get(call) != DBUS_ERROR + "AccessDenied"]
    expected = PORTAL_REFUSED if where == "locked" else None
    if answer["portal"] != expected:
        problems.append(f"Background.GetAppState while {where} ended in {answer['portal']}, not {expected}")
    return problems


def control_problems(where, rows):
    """All denial controls ran exactly once and each got AccessDenied."""
    rows = rows or []
    problems = []
    if sorted(str(row.get("name")) for row in rows) != sorted(DENIAL_CONTROLS):
        missing = sorted(set(DENIAL_CONTROLS) - {row.get("name") for row in rows})
        problems.append(f"{where}: {len(rows)} of {CONTROL_COUNT} denial controls ran, missing {missing}")
    problems.extend(f"{where}: {row.get('name')} was not denied ({row.get('status')}): {row.get('reason')}"
                    for row in rows if not row.get("denied") or row.get("status") != "passed"
                    or row.get("error_name") != DBUS_ERROR + "AccessDenied")
    return problems


def case_problem(row):
    """Why one of BOUNDARY_CASES did not pass, or None."""
    name, reason = row.get("name"), row.get("reason")
    if row.get("status") != "passed":
        return f"{name} {row.get('status')}: {reason}"
    expected = BOUNDARY_CASES[name]
    if expected and row.get("error_name") != DBUS_ERROR + expected:
        return f"{name} ended in {row.get('error_name')}, not {expected}: {reason}"
    if not expected and row.get("completed") != 1:
        return f"{name} did not complete wl_display.sync: {reason}"
    if name == "connection-bound" and not 1 <= (row.get("opened") or 0) <= CONNECTION_LIMIT:
        return f"{name}: {row.get('opened')} connections opened, not 1 to {CONNECTION_LIMIT}"
    return None


def boundary_problems(report, locked):
    """Failures in one tuna-vm-service-boundary run: its unlocked report, and
    its denial controls inside a session lock. A forged name that the bus
    refused or that was already owned never ran its controls; it must say so
    (unmeasured), and is not a pass for that name's acquired case."""
    problems = []
    inside = locked.get("report") or {}
    if not report.get("uid") or not inside.get("uid"):
        problems.append("the boundary client ran as root or not at all")
    problems.extend(control_problems("baseline", report.get("baseline")))
    if not (report.get("ordinary") or {}).get("ok"):
        problems.append(f"two ordinary tagged displays did not complete wl_display.sync: {report.get('ordinary')}")
    cases = report.get("cases") or []
    names = sorted(str(row.get("name")) for row in cases)
    if names != sorted(BOUNDARY_CASES):
        problems.append(f"boundary cases {names} are not exactly {sorted(BOUNDARY_CASES)}")
    problems.extend(filter(None, (case_problem(row) for row in cases if row.get("name") in BOUNDARY_CASES)))
    forged = {row.get("name"): row for row in report.get("forged") or []}
    if set(forged) != set(FORGED_NAMES):
        problems.append(f"forged-name cases {sorted(map(str, forged))} are not exactly {sorted(FORGED_NAMES)}")
    for name, row in forged.items():
        if "outcome" not in row or type(row.get("acquired")) is not bool:
            problems.append(f"{name}: no recorded acquisition outcome")
        if row.get("acquired"):
            problems.extend(control_problems(f"holding {name}", row.get("controls_while_owned")))
        if row.get("status") != ("passed" if row.get("acquired") else "unmeasured"):
            problems.append(f"{name}: acquired={row.get('acquired')} but its held-name controls are "
                            f"recorded as {row.get('status')}: {row.get('reason')}")
    if locked.get("locked_before") is not True or locked.get("locked_after") is not True:
        problems.append("the session was not locked before and after the locked controls")
    problems.extend(control_problems("locked", inside.get("controls")))
    return problems


def boundary_detail(report):
    """V-SERVICE-BOUNDARY's passing record, with what was not measured."""
    forged = report["forged"]
    outcomes = ", ".join(f"{row['name']}={row['outcome']}" for row in forged)
    held = [row["name"] for row in forged if row["acquired"]]
    unmeasured = [row["name"] for row in forged if not row["acquired"]]
    opened = next(row["opened"] for row in report["cases"] if row["name"] == "connection-bound")
    return (f"the session user's ordinary app is denied all {CONTROL_COUNT} controls (typed bootstrap roles 1-3, "
            "Introspect, ScreenCast, Screenshot, Screencast, RemoteDesktop), unlocked and in a locked session; "
            "types 0 and 4 and a 1025-byte tag are InvalidArgs; ordinary, 1024-byte and wrong-type tags complete "
            f"wl_display.sync; LimitsExceeded after {opened} connections and a closed slot is reusable; "
            f"forged names: {outcomes}; controls denied while holding {held or 'none'}; "
            f"unmeasured (not acquired): {unmeasured or 'none'} (app-integration/service-boundary*.json)")


def run(qmp, connect, out, record, display_bus):
    lane = Lane(qmp, connect, out, record, display_bus)
    try:
        lane.save("env.json", lane.app("app-env"))
        # First: no X11 client may have run before it.
        xwayland = lane.run_xwayland()
        record("V-XWAYLAND", not xwayland,
               "; ".join(xwayland)[:900] if xwayland else
               "no Xwayland before the first X11 client; a GDK_BACKEND=x11 GTK app starts it on demand, the "
               "session publishes the reserved DISPLAY, and its X11 window maps, takes focus and receives a key "
               "and a click (app-integration/xwayland.json)")
        for gate, problems in lane.run_x11_apps().items():
            record(gate, not problems, "; ".join(problems)[:900] if problems else X11_APP_GATES[gate])
        failures = []
        for role in ("x11", "wayland"):
            try:
                failures.extend(lane.run_picker(role))
            except AppError as error:
                failures.append(f"{role}: {error}")
        record("V-PICKER", not failures,
               "; ".join(failures)[:900] if failures else
               "X11 and native Wayland GTK callers: 1100x700 allocation, Nautilus OpenFile/SaveFile "
               "cancel/accept centred modal children, exposed-parent clicks blocked, focus and input "
               "returned to the caller, bystander untouched (app-integration/picker-*.json)")
        locked = []
        for role in ("x11", "wayland"):
            for method in ("OpenFile", "SaveFile"):
                try:
                    locked.extend(f"{method} {f}" for f in lane.run_picker_locked(role, method))
                except AppError as error:
                    locked.append(f"{method} {role}: {error}")
        record("V-PICKER-LOCKED", not locked,
               "; ".join(locked)[:900] if locked else
               "X11 and native Wayland callers with an open Nautilus OpenFile or SaveFile dialog: after loginctl "
               "lock-session real pointer and key input reaches neither the caller nor answers the picker, the "
               "screen shows none of the caller and Alt+Print saves nothing; after unlock-session "
               "the dialog is still the focused modal child, Escape answers 1 and input returns "
               "(app-integration/picker-locked-*.json)")
        multi = []
        size = lane.run_screen_size(multi)
        sandbox = lane.run_sandbox()
        transient = lane.run_transient()
        pick = lane.run_pick()
        x11_sandbox = lane.run_introspect_x11()
        record("V-INTROSPECT-SCREEN", not size,
               "; ".join(size)[:900] if size else
               "Introspect ScreenSize equals the union of Mutter logical monitors and notifies once per "
               "change across virtio-gpu hotplug, rotation and unplug (app-integration/introspect-screen-size.json)")
        record("V-MULTI-OUTPUT", not multi,
               "; ".join(multi)[:900] if multi else
               "virtio-gpu hotplug: GNOME's one top bar stays across the primary output and none on the new one; "
               "a GTK window fullscreened on the new output fills it and survives its unplug on the remaining "
               "output, where the top bar hides while it is fullscreen (app-integration/multi-output.json)")
        record("V-INTROSPECT-SANDBOX", not sandbox,
               "; ".join(sandbox)[:900] if sandbox else
               "xdg-desktop-portal-gnome Background.GetAppState reports the Flatpak-sandboxed app, not an "
               "unsandboxed client claiming its app ID, and drops it on exit (app-integration/introspect-sandbox.json)")
        record("V-INTROSPECT-TRANSIENT", not transient,
               "; ".join(transient)[:900] if transient else
               "Background.GetAppState omits a Flatpak app whose only window is a dialog on another app's window, "
               "reports it once it has a standalone window or its dialog loses the parent, and fails while the "
               "session is locked; Introspect denies the user's ordinary caller GetWindows and "
               "GetRunningApplications under both names, unlocked and locked (app-integration/introspect-transient.json)")
        record("V-INTROSPECT-PICK", not pick,
               "; ".join(pick)[:900] if pick else
               "the installed ScreenCast portal's GNOME share dialog offers an ordinary window, a Flatpak app's window "
               "and the transient dialog on it; Escape grants nothing; the dialog window picked with real keys and "
               "Share gives one window stream of exactly its size; once closed it is no longer offered while the "
               "other two are (app-integration/introspect-pick.json, introspect-pick-*.png)")
        record("V-INTROSPECT-X11", not x11_sandbox,
               "; ".join(x11_sandbox)[:900] if x11_sandbox else
               "Background.GetAppState reports a Flatpak app whose only window is an X11 one under an unrelated "
               "WM_CLASS, not an unsandboxed X11 client with that app's ID as its WM_CLASS, and drops the app on exit "
               "(app-integration/introspect-x11.json)")
        boundary, report = lane.run_service_boundary()
        record("V-SERVICE-BOUNDARY", not boundary,
               "; ".join(boundary)[:900] if boundary else boundary_detail(report))
        # These after V-SERVICE-BOUNDARY, whose forged provider names are free
        # only until the real providers run.
        flatpak = lane.run_picker_flatpak()
        record("V-PICKER-FLATPAK", not flatpak,
               "; ".join(flatpak)[:900] if flatpak else
               "a Flatpak caller without filesystem permission gets Nautilus OpenFile/SaveFile as focused, centred "
               "children of its window; cancel answers 1 and grants nothing; accept grants that app alone the chosen "
               "document, through which it reads or writes the exact content, while an ungranted sibling stays "
               "unreadable; focus returns to the caller (app-integration/picker-flatpak.json)")
        teardown = lane.run_picker_teardown()
        record("V-PICKER-TEARDOWN", not teardown,
               "; ".join(teardown)[:900] if teardown else
               "X11 and native Wayland callers with an open Nautilus OpenFile dialog: when Nautilus is killed the dialog "
               "goes, the caller gets one refusal without a URI, focus and input; the next request starts a new Nautilus "
               "process of the same package, whose dialog Escape cancels; when the caller is killed its window and "
               "dialog go, the bystander takes input under the same compositor process, and a new caller opens and "
               "cancels a picker (app-integration/picker-teardown.json)")
        capture = lane.run_capture_lock()
        record("V-CAPTURE-LOCK", not capture,
               "; ".join(capture)[:900] if capture else
               "a window cast granted with real keys in the GNOME share dialog delivers frames; loginctl lock-session "
               "closes the caller's portal session and removes its PipeWire node, and no frame arrives while locked; "
               "after unlock-session neither node nor frames return, the old session opens no PipeWire remote and a new "
               "request shows the share dialog again (app-integration/capture-lock.json)")
        cast = lane.run_capture_cast_pixels()
        record("V-CAPTURE-CAST-PIXELS", not cast,
               "; ".join(cast)[:900] if cast else
               "a window cast granted with real keys in the GNOME share dialog gives a decoded PipeWire frame of the "
               "window's size with the window's colour throughout (app-integration/capture-cast-pixels.json)")
        monitor = lane.run_capture_cast_monitor()
        record("V-CAPTURE-CAST-MONITOR", not monitor,
               "; ".join(monitor)[:900] if monitor else
               "a monitor cast granted with real keys in the GNOME share dialog gives a decoded PipeWire frame of the "
               "primary output's mode size with a two-colour window where it is on screen; loginctl lock-session "
               "closes the caller's portal session and removes its PipeWire node, and neither node nor frames return "
               "after unlock-session (app-integration/capture-cast-monitor.json)")
        screenshot = lane.run_capture_screenshot()
        record("V-CAPTURE-SCREENSHOT", not screenshot,
               "; ".join(screenshot)[:900] if screenshot else
               "an ordinary app's interactive Screenshot request through the installed portal opens the shell's "
               "screenshot UI: real Escape returns no URI and saves nothing; Screen mode and Return give a PNG of "
               "the output's pixel size that is not one flat colour; a real pointer drag and Return give a PNG of the "
               "dragged area's pixel size with the screen's pixels there; Window mode, a real click on the unfocused "
               "window and Return give that window's picture at its own size; loginctl lock-session closes the open "
               "UI without a picture, and a request while locked shows no UI and returns nothing "
               "(app-integration/capture-screenshot.json)")
        screenshot_multi = lane.run_capture_screenshot_multi()
        record("V-CAPTURE-SCREENSHOT-MULTI", not screenshot_multi,
               "; ".join(screenshot_multi)[:900] if screenshot_multi else
               "with a hotplugged 125% second output beside the 100% primary one, Window mode shows each window's "
               "selector on its own output with the focused primary window checked first; real Right and Left arrows "
               "move the check across outputs and Return captures the second output's window at its 125% pixel size "
               "with both its colours (app-integration/capture-screenshot-multi.json)")
        screenshot_pointer = lane.run_capture_screenshot_pointer()
        record("V-CAPTURE-SCREENSHOT-POINTER", not screenshot_pointer,
               "; ".join(screenshot_pointer)[:900] if screenshot_pointer else
               "in Selection mode across a two-colour window with the pointer over its solid left half before the UI "
               "opens, Show Pointer starts unchecked, P toggles it on then off on a second pass, the captured PNGs "
               "match the left half at the pointer box only when off and match the right half away from the pointer "
               "in both (app-integration/capture-screenshot-pointer.json)")
        screencast = lane.run_capture_screencast()
        record("V-CAPTURE-SCREENCAST", not screencast,
               "; ".join(screencast)[:900] if screencast else
               "Record Screen toggled on with V in the shell's screenshot UI records a real dragged Selection area "
               "across a two-colour window; Return starts the WebM, Stop Screencast in the panel stops it after "
               "2 s, and the decoded movie has the scaled area's size, frames, and both window halves, with no WebM "
               "left behind (app-integration/capture-screencast.json)")
        pick_color = lane.run_capture_pick_color()
        record("V-CAPTURE-PICK-COLOR", not pick_color,
               "; ".join(pick_color)[:900] if pick_color else
               "an ordinary app's PickColor request through the installed portal opens the shell's color picker: "
               "nothing is answered before a real click, which at two differing points returns the color the screen "
               "had there before the picker opened; real Escape answers 1 without a color; loginctl lock-session "
               "closes the open picker without one, and a request while locked shows none and returns nothing; no "
               "picture of the screen is left behind (app-integration/capture-pick-color.json)")
        remote = lane.run_remote_lock()
        record("V-REMOTE-LOCK", not remote,
               "; ".join(remote)[:900] if remote else
               "two RemoteDesktop grants of keyboard and pointer, each given with real keys in the GNOME consent "
               "dialog, reach a test window, one through Notify* and one through EIS; loginctl lock-session ends both "
               "(portal Closed to each, EIS disconnect), and while locked and after unlock-session the portal refuses "
               "every Notify* call and the EIS socket is hung up; after the unlock neither route reaches the window, "
               "while real input does; with both callers ended, a new request shows the dialog again and Escape "
               "grants nothing "
               "(app-integration/remote-lock.json)")
        keysym = lane.run_remote_keysym()
        record("V-REMOTE-KEYSYM", not keysym,
               "; ".join(keysym)[:900] if keysym else
               "a RemoteDesktop keyboard given with real keys in the GNOME consent dialog types \"a\" and \"!\" by "
               "NotifyKeyboardKeysym into a test window, \"!\" with Shift held and no modifier left after it; once "
               "the session is closed the portal refuses every call and the window receives nothing, while a real key "
               "still reaches it (app-integration/remote-keysym.json)")
        touched = lane.run_remote_touch()
        record("V-REMOTE-TOUCH", not touched,
               "; ".join(touched)[:900] if touched else
               "a RemoteDesktop touchscreen and monitor given with real keys in the GNOME consent dialog put one "
               "contact down, move it and lift it by NotifyTouch* on a test window, at the asked window positions "
               "and nothing else; once the session is closed the portal refuses every call and the window receives "
               "nothing, while a real click still reaches it (app-integration/remote-touch.json)")
        clipboard = lane.run_remote_clipboard()
        record("V-REMOTE-CLIPBOARD", not clipboard,
               "; ".join(clipboard)[:900] if clipboard else
               "a RemoteDesktop session that asked for the clipboard before Start and was given it with real keys in "
               "the GNOME consent dialog offers text by SetSelection, which a real key pastes in a GTK 4 Wayland "
               "window through SelectionTransfer, SelectionWrite and SelectionWriteDone; text the window copies with "
               "a real key reaches the session as SelectionOwnerChanged (another owner) and SelectionRead returns "
               "it exactly; once the session is closed the portal refuses every clipboard call and the window "
               "still pastes its own text (app-integration/remote-clipboard.json)")
        shortcuts = lane.run_shortcuts()
        record("V-GLOBAL-SHORTCUTS", not shortcuts,
               "; ".join(shortcuts)[:900] if shortcuts else
               "GlobalShortcuts through the real portal: a host process without an app ID is refused; a native and a "
               "Flatpak app each get GNOME Settings' dialog, Escape binds and saves nothing, Add saves the binding "
               "under that app's ID and the real chord delivers Activated then Deactivated; ConfigureShortcuts rebinds "
               "it to a chord typed in GNOME's editor and the old one goes dead; the rebound chord returns unasked "
               "after the app, then the portal, backend and provider restart (app-integration/global-shortcuts.json)")
        switch = lane.run_switch_monitor()
        record("V-SWITCH-MONITOR", not switch,
               "; ".join(switch)[:900] if switch else
               "with a hotplugged second head, real Super+P opens the shell's switch-monitor popup; P pressed "
               "until Mirror is selected and Super released applies Mirror (GetCurrentState: one logical "
               "monitor, both heads at the largest common mode), then Super+P applies Join Displays (side by "
               "side at their preferred modes), with no confirmation asked (app-integration/switch-monitor.json)")
        scale_mixed = lane.run_scale_mixed()
        record("V-SCALE-MIXED", not scale_mixed,
               "; ".join(scale_mixed)[:900] if scale_mixed else
               "installed mixed DPI (100/125/150/200%): unsupported scales and stale serials refused, "
               "Revert Settings discards without saving, persistent 125% and 150%+200% save to tuna/monitors.xml; "
               "GTK 4 Wayland client switches wp_fractional_scale across the 150%/200% boundary (both ways) with "
               "matching logical pointer events and physical pixels on both virtio-gpu heads; X11 client paints and "
               "takes clicks at 150%; unplug/replug restores saved per-topology scales (app-integration/scale-mixed.json)")
        backgrounds = lane.run_background_outputs()
        record("V-BACKGROUND-OUTPUTS", not backgrounds,
               "; ".join(backgrounds)[:900] if backgrounds else
               "installed backgrounds on both virtio-gpu heads, 150% beside 200%, in physical pixels: a PNG zoomed "
               "whole on each output, centered at its own size over primary-color and spanned as one picture across "
               "the two, and an SVG zoomed on each; an XML slideshow zoomed on both shows its day picture in a day "
               "hold and its night one in a night hold by the guest's clock; with the second head unplugged the "
               "primary repaints spanned for itself alone "
               "(app-integration/background-outputs.json, background-outputs-*.ppm)")
        stock = lane.run_background_stock()
        record("V-BACKGROUND-STOCK", not stock,
               "; ".join(stock)[:900] if stock else
               "the installed gnome-backgrounds package's own light/dark pair, zoomed on the primary head: its "
               "physical pixels are the light picture under color-scheme default and the dark one under prefer-dark, "
               "as GNOME's loader Glycin decodes them, over a magenta primary-color that never shows "
               "(app-integration/background-stock.json, background-stock-*.ppm)")
        outputs = lane.run_picker_outputs()
        record("V-PICKER-OUTPUTS", not outputs,
               "; ".join(outputs)[:900] if outputs else
               "X11 and native Wayland callers on a hotplugged 125% output beside the 100% primary one: Nautilus "
               "OpenFile/SaveFile cancel/accept dialogs open on the caller's output, centred and stacked above it; "
               "exposed-parent clicks blocked, focus and input returned (app-integration/picker-outputs.json)")
        workspaces = lane.run_workspaces_settings()
        record(SETTINGS_GATE, not workspaces,
               "; ".join(workspaces)[:900] if workspaces else
               "keys in stock GNOME Settings' Multitasking page, with a window on each of two outputs: with workspaces "
               "on all displays Super+Page Down clears both outputs, with workspaces on the primary display only the "
               "second output keeps its window, in its own pixels; Fixed Number of Workspaces steps to "
               f"{WORKSPACES_MOST} and down to {WORKSPACES_LEAST}, each step moving the window on the removed workspace "
               "to the new last one; Dynamic Workspaces compacts to its workspace and one empty; the settings are "
               "restored (app-integration/workspaces-settings.json)")
        apps_edges = lane.run_apps_edges_settings()
        record(APPS_EDGES_GATE, not apps_edges,
               "; ".join(apps_edges)[:900] if apps_edges else
               "keys in stock GNOME Settings' Multitasking page: with another app on the second workspace Super+Tab "
               "lists it for apps from all workspaces and not for the current one only; a title bar dragged to the "
               "left edge with Window Resize off shows no preview and drops floating, with it on tiles on the left "
               "half; the settings are restored (app-integration/multitasking-apps-edges.json)")
        settings_apps = lane.run_settings_apps()
        record(SETTINGS_APPS_GATE, not settings_apps,
               "; ".join(settings_apps)[:900] if settings_apps else
               f"stock GNOME Settings' Apps page with {SETTINGS_APPS_ID} installed from tuna-vm: lists both native "
               "apps and the Flatpak app with neither No Apps Found nor Unable to List Apps, opens the Flatpak app's "
               "Permissions page without App is not sandboxed, and toggles, verifies against PermissionStore, and "
               "restores both Run in Background and Notifications; a RequestBackground call from inside that app's "
               "sandbox is refused with its background entry at no and granted at yes "
               "(app-integration/settings-apps.json, settings-apps*.png)")
        default_handlers = lane.run_default_handlers()
        record(DEFAULT_HANDLERS_GATE, not default_handlers,
               "; ".join(default_handlers)[:900] if default_handlers else
               "two proof-only desktop apps claim image/jpeg and image/png: GNOME Settings' Default Apps page, opened "
               "from the Apps panel, starts on the first, and a real click and real keys on its Photos row switch it "
               "to the second, so that xdg-mime and mimeapps.list name it for both types, a GIO open of a fixture "
               "PNG starts it once and the row still shows it in a new Settings; setting the first back outside "
               "Settings starts the first again, and the proof apps and mimeapps.list are put back "
               "(app-integration/default-handlers.json, default-handlers*.png)")
        from vm_removable_media import PASSED as media_passed, run as run_removable_media
        media = run_removable_media(lane)
        record("V-REMOVABLE-MEDIA", not media, "; ".join(media)[:900] if media else media_passed)
        from vm_mount_handler import PASSED as mounts_passed, run as run_mount_handler
        mounts = run_mount_handler(lane)
        record("V-MOUNT-HANDLER", not mounts, "; ".join(mounts)[:900] if mounts else mounts_passed)
        from vm_encrypted_media import PASSED as encrypted_passed, run as run_encrypted_media
        encrypted = run_encrypted_media(lane)
        record("V-ENCRYPTED-MEDIA", not encrypted, "; ".join(encrypted)[:900] if encrypted else encrypted_passed)
        clouddrive = lane.run_clouddrive_mount()
        record("V-CLOUDDRIVE-MOUNT", not clouddrive,
               "; ".join(clouddrive)[:900] if clouddrive else
               "tuna-clouddrive.service is inactive by default with hardened unit and example placeholders.conf; "
               "with the copied drop-in and GOA/WebDAV stand-in ~/Nextcloud mounts via fusermount3 with zero GETs on "
               "mount, real Nautilus browsing/search runs without downloading any online-only file, and "
               "explicitly opening unread.txt downloads and reads its expected content "
               "(app-integration/clouddrive-mount.json, clouddrive-nautilus*.png)")
        # After the GTK input gates: it changes the session's global IBus
        # engine for its duration.
        ime = lane.run_ime()
        record("V-IME", not ime,
               "; ".join(ime)[:900] if ime else
               "the installed ibus-daemon and tuna-ibus-bridge with a proof engine: real keys in a GTK 4 entry wait "
               "as preedit and Space commits 你好; the engine reads the surrounding text in characters and deletes "
               "before the cursor; IBus's global text cursor is in the field's window and follows a real drag; the "
               "shell's popup shows 你 尼 泥 under it and a real click commits 尼 without taking the focus "
               "(app-integration/ime.json, ime-preedit.png, ime-candidates.png)")
        inhibit = lane.run_shortcut_inhibit()
        record("V-SHORTCUT-INHIBIT", not inhibit,
               "; ".join(inhibit)[:900] if inhibit else
               "a Wayland client's keyboard-shortcuts-inhibit request on the installed session stays inactive until the "
               "shell's question, which names the app, is answered with real keys: Allow gives the client a real Super "
               "tap, Super+Escape gives Super back to the shell; Deny never activates and Super opens the overview; a "
               "second client of either app gets the remembered answer unasked, which the real PermissionStore holds as "
               "GRANTED and DENIED (app-integration/shortcut-inhibit.json, shortcut-inhibit-*-question.png)")
        viewport = lane.run_viewporter()
        record("V-VIEWPORTER", not viewport,
               "; ".join(viewport)[:900] if viewport else
               "protocol-probe on the installed session (virtual GPU): wp_viewporter's three errors are raised, and a "
               "160x200 source of a 320x200 buffer fills a 480x300 window with that half's green alone in the "
               "scanned-out frame; the window goes with its client (app-integration/viewporter.json, viewporter.ppm)")
        # Last: its activation probe leaves a notification.
        clients = lane.run_protocol_clients()
        # After every gate that hotplugs, rotates or locks an output, so the
        # journal it reads covers them. Empty without the flag.
        clients = [*clients, *lane.run_hw_cursor()]
        record("V-PROTOCOL-CLIENTS", not clients,
               "; ".join(clients)[:900] if clients else
               "protocol-probe, run as the session user on the installed login compositor (virtual GPU): xdg-foreign "
               "handles parent another client's window until revoked; wp_fifo_v1 updates are each presented in turn by "
               "wp_presentation; an idle inhibitor holds only while its window is shown; a modal xdg-dialog dims its "
               "parent and keeps its focus; an xdg-activation token focuses another client's window once, and only "
               "with a serial and focus (app-integration/protocol-clients.json)")
    finally:
        lane.close()
