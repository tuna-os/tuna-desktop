"""Installed shell gates on the marlin-vm lifecycle boot.

The installed-image proof of rows the nested session already passes, each
checking the same user-visible claim on the real Marlin session:

  V-OVERVIEW-PICKER   P-OV-02    the overview's window picker previews the
                                 workspace's windows, three workspaces show
                                 GNOME 51's thumbnail strip (43x26 at 1280x800,
                                 an accent ring on the active one), a thumbnail
                                 click switches, and a window preview dragged
                                 onto a thumbnail moves the window there
  V-APP-GRID          P-OV-05    Show Apps opens the app grid, thirty more apps
                                 make it page, Next Page turns it, and a click
                                 on an app launches it and closes the overview
  V-OVERVIEW-FOCUS    P-OV-06    Escape out of the overview returns keyboard
                                 focus to the window that had it, at its
                                 rectangle, for two different windows
  V-NOTIFY            P-NT-01    notify-send shows a top-centre banner, the
                                 pointer on it shows its action and holds it,
                                 one banner at a time, an action press
                                 reaches the app, Delete dismisses (reason 2),
                                 Escape expires (reason 1), low urgency never
                                 banners
  V-NOTIFY-DND        P-NT-02    the date menu lists held notifications grouped
                                 per app (collapsed, expand, collapse, Clear);
                                 Do Not Disturb from quick settings holds banners
                                 back but not critical ones; turning it off
                                 restores them
  V-CAPTIVE-PORTAL    P-ST-12    NetworkManager pointed at a local redirecting
                                 HTTP server reaches PORTAL, the shell posts
                                 "Sign in to Network", activating it opens
                                 org.gnome.Shell.PortalHelper and loads the
                                 redirected page, and FULL connectivity closes it
  V-SOUND-FEEDBACK    P-SN-01    a GTK3 client's message dialog plays its
                                 theme sound through the image's own
                                 libcanberra GTK3 module, heard on the monitor
                                 of the real HDA sink; the same client with the
                                 module masked shows the dialog in silence. The
                                 lane manifest's --meta carries the base image
                                 digest, test image ID and package name; the
                                 evidence adds package versions and the
                                 module's sha256
  V-SOUND-PROFILE     P-SN-01    with a multichannel USB card
                                 plugged into the VM, real keys on stock
                                 Settings' Configuration row change the card's
                                 active PipeWire profile, the default output
                                 moves to the new profile's node and the
                                 shell's output list shows it. The lane's own
                                 HDA card has one output profile, for which
                                 Settings hides that row. A profile that did
                                 not change is diagnosed: the keys sent and
                                 the item focused after each, what the row
                                 showed,
                                 Settings' and the audio services' logs, and
                                 the same profile set directly
  V-SOUND-BALANCE     P-SN-01    on the lane's own HDA card, before
                                 V-SOUND-PROFILE plugs in its USB card, a
                                 balance set with real keys in stock Settings
                                 stays when real keys move the shell's
                                 quick-settings volume slider, on the device's
                                 active Route and on the sink node
  V-SOUND-PROFILE-RESTART P-SN-01 after the guest has rebooted and logged in
                                 again, the same card comes back
                                 with the profile chosen in Settings. The
                                 evidence has the stored profile before the
                                 reboot, after the login and with the card
                                 back, and the audio services' journal
  V-SETTINGS-USERS    P-ST-10    a new Full Name typed into
                                 stock Settings' Users panel reaches
                                 AccountsService and the shell's Log Out dialog,
                                 which is cancelled
  V-SETTINGS-REGION   P-ST-10    another format picked in stock
                                 Settings' Formats chooser is stored in
                                 org.gnome.system.locale region, then restored.
                                 It applies at the next login and the shell
                                 does not read it (app-owned)
  V-SETTINGS-PRINTER-ADD P-ST-10 stock Settings' Printers panel
                                 is unlocked through the shell's polkit dialog;
                                 its Add Printer dialog is given the address of
                                 a print server on the guest's loopback and adds
                                 that queue. CUPS has it, the shell's Printers
                                 tile names it, and it is removed
  V-SETTINGS-UPDATES  P-ST-10    stock Settings opened on system
                                 shows no Software Updates row, and neither
                                 org.freedesktop.PackageKit nor
                                 org.gnome.Software is owned or activatable on
                                 the system or session bus (app-owned)
  V-SETTINGS-SHARING  P-ST-10    gsettings list-schemas has no
                                 org.gnome.desktop.file-sharing, command -v
                                 rygel fails, and stock Settings opened on
                                 sharing shows no Sharing panel or sidebar row
                                 (app-owned)
  V-SETTINGS-ONLINE-ACCOUNTS P-ST-10 stock Settings opened on
                                 online-accounts settles showing
                                 "Connect an Account" and no "Your
                                 Accounts", and org.gnome.OnlineAccounts (if
                                 owned on the session bus) exposes zero
                                 account objects (app-owned)
  V-SETTINGS-BLUETOOTH P-ST-10   (report-only) with an emulated adapter on
                                 /dev/vhci (no physical radio), real clicks on
                                 stock Settings' Bluetooth switch turn BlueZ's
                                 Adapter1 Powered, the rfkill soft block and
                                 the shell's Bluetooth tile off and on again
                                 (mac80211_hwsim is a second rfkill switch, so
                                 off is not Airplane Mode); what the gate
                                 loaded is removed with it
  V-SETTINGS-NETWORK  P-ST-10    real clicks on the Wired switch
                                 of stock Settings' Network panel take the
                                 VM's virtio-net device down and up again:
                                 NetworkManager reports it disconnected, then
                                 activated on the connection it had, and the
                                 shell's Wired tile goes off and on with it.
                                 The last gate here, as it cuts the network
  V-TILING-KEYS       P-WM-02    Super+Up maximizes, Super+Left and Super+Right
                                 tile halves of the work area, repeats and
                                 Super+Down restore, and the client never sees
                                 the arrows
  V-WORKSPACE-KEYS    P-WM-03    Super+Page Down/Up switch workspace over
                                 GNOME's 250 ms slide (times the session's
                                 slow-down factor) with the switcher popup;
                                 with Shift they move the window and follow it
  V-TOUCHPAD-SWIPE    P-IN-02    three fingers on an emulated clickpad: up holds
                                 the overview part way and opens it, down closes
                                 it, a slow swipe short of half way settles back,
                                 left and right slide to the next workspace and
                                 back
  V-WINDOW-MOVE-RESIZE P-WM-04   real pointer drags through QMP: the header bar
                                 moves a window, its invisible shadow border
                                 resizes it from the right, bottom-right and
                                 left edges, Super+drag moves it without the
                                 client, and the screen edges show GNOME's tile
                                 preview and tile or maximize on drop
  V-ACCENT-COLOR      P-ST-11    accent-color blue, red and blue again recolours
                                 the tile preview a held left-edge drag shows,
                                 live, and leaves the desktop beside it alone;
                                 the accent and the window are put back
  V-A11Y-TREE         P-A11Y-01  the shell's AT-SPI tree at the panel, the
                                 overview and quick settings has the nested
                                 goldens' (tests/a11y/*.txt) frames, controls
                                 and order, minus the hardware-dependent tiles
  V-PANEL-LAYOUT      P-PN-01    before the tour starts on the clean desktop,
                                 the top bar's accessible tree and QMP hover
                                 pills at 100% and 125% fractional scale put
                                 Activities within 3 logical px of the left
                                 edge, the clock centred to 1 physical px and
                                 System within 3 logical px of the right edge
  V-PANEL-STATUS-CLICK P-PN-01   after the tour, once the media-key OSD has
                                 gone, a tablet click at (1240, 12), at points
                                 around it and at System's centre each opens
                                 Quick Settings (#1994)

Every key, click and drag is a QMP input event on the VM's own tablet and
keyboard, except V-TOUCHPAD-SWIPE's swipes: QEMU has no multitouch touchpad, so
the guest makes a uinput clickpad for them. The guest probe (packaging/marlin/vm-lane/tuna-vm-desktop-gates)
only launches fixtures, runs the session user's notify-send, writes the app
grid's desktop entries and reads the shell's AT-SPI tree, the compositor's
state snapshot and the notification bus. Observations are pure functions,
tested against real session data in scripts/tests/test_vm_shell_gates.py.
"""
import importlib.util
import json
import re
import time
import uuid
from pathlib import Path

from vm_desktop_gates import (GateError, Gates, HEIGHT, REPAINT_SECONDS, WIDTH, clear_point, contains, fixture_window,
                              inside, near_color, primary_output, top_bar, widget_point, work_area)
from vm_strip_acceptance import exposed_point

GATES = ("V-OVERVIEW-PICKER", "V-APP-GRID", "V-OVERVIEW-FOCUS", "V-NOTIFY", "V-NOTIFY-DND",
         "V-CAPTIVE-PORTAL", "V-SOUND-FEEDBACK", "V-TILING-KEYS", "V-WORKSPACE-KEYS", "V-TOUCHPAD-SWIPE",
         "V-WINDOW-MOVE-RESIZE", "V-ACCENT-COLOR", "V-A11Y-TREE", "V-SOUND-BALANCE", "V-SOUND-PROFILE",
         "V-SOUND-PROFILE-RESTART", "V-SETTINGS-USERS", "V-SETTINGS-REGION",
         "V-SETTINGS-PRINTER-ADD", "V-SETTINGS-UPDATES", "V-SETTINGS-SHARING", "V-SETTINGS-ONLINE-ACCOUNTS",
         "V-SETTINGS-NETWORK")
# Judged after the guest's reboot by run_sound_profile_restart, not by run().
# The lane fails it if that is never reached.
RESTART_GATE = "V-SOUND-PROFILE-RESTART"

# Report-only gates run and report in the job log and in
# shell-gates/<name>-result.json, but never call record(), so they cannot fail
# the lane. A gate moves into GATES only after a marlin-vm run shows it passing.
REPORT_ONLY_GATES = ("V-SETTINGS-BLUETOOTH",)
# Their verdicts, gate -> (passed, detail), for the lane's last lines.
VERDICTS = {}
# QEMU's USB sound card with its 5.1 and 7.1 alternate settings, present only
# while V-SOUND-PROFILE runs. libgnome-volume-control lists one Configuration
# per canonical profile of a port, and Settings hides the row below two: the
# lane's stereo hda-duplex has only output:analog-stereo. The guest names the
# card after its USB port, so both halves plug it into the same one (QEMU would
# pick the first free port); usb-tablet and usb-kbd hold the first two.
PROFILE_CARD = {"driver": "usb-audio", "id": "tuna-vm-surround", "audiodev": "tuna-audio", "multi": True,
                "port": "4"}
PROFILE_CARD_LABEL = "USB Audio"
# The Configuration to choose when the list offers it: the card has a native
# six-channel setting. The evidence, which repeats the card's profiles and two
# journals, is kept small enough to read whole.
PREFERRED_PROFILE, PROFILE_EVIDENCE_BYTES = "output:analog-surround-51", 8000
SETTINGS_APP_ID = "org.gnome.Settings"
SOUND_MENU_BUTTON = "Open sound output menu"
VOLUME_SLIDER = "Volume"
# V-SOUND-BALANCE, on the cubic scale of the sliders and wpctl. The quieter
# channel must be at most this share of the louder one to count as unbalanced;
# the share may then change by no more than the tolerance (the codec's volume
# steps are coarse), while ten key steps must lower the level by at least MOVED.
UNBALANCED_SHARE, SHARE_TOLERANCE, SHELL_STEPS, MOVED = 0.8, 0.02, 10, 0.05
# V-SETTINGS-NETWORK: the name Settings' group and the shell's tile share, the
# NMDeviceState values the gate waits for, and the kernel driver of the lane's
# one network card (tuna-vm-lane's -nic user,model=virtio-net-pci).
WIRED, NM_DISCONNECTED, NM_ACTIVATED, NETWORK_DRIVER = "Wired", 30, 100, "virtio_net"
NETWORK_EVIDENCE_BYTES = 6000
# V-SETTINGS-USERS: the Full Name typed into Settings' Name row, the shell's
# power menu button and row, the text only its end-session dialog has, and the
# title of its polkit dialog.
NEW_NAME, POWER_BUTTON, LOG_OUT_ROW = "Tuna Renamed", "Power Off Menu", "Log Out\u2026"
END_SESSION_TEXT, AUTHENTICATION = "automatically in", "Authentication Required"
USERS_EVIDENCE_BYTES = 6000
# V-SETTINGS-REGION and V-SETTINGS-PRINTER-ADD, by the names the settings probe
# recorded (ci run 51728625142). The format is one of the chooser's Common
# Formats; the password is the lane's tuna-test account's (Containerfile).
FORMAT_LABEL, FORMAT_REGION, FORMAT_CLICKS = "Germany (German)", "de_DE.UTF-8", 3
UNLOCK_BUTTON, ADD_PRINTER_BUTTON, ADMIN_PASSWORD = "Unlock\u2026", "Add Printer\u2026", "tuna"
# The dialog's frame and empty page as ci run 51782434998 dumped them. The
# searching page's title is pp-new-printer-dialog.ui's: it was not recorded.
# Settings' window is called this on every panel (ci run 52530605926), so a
# panel is told by its content.
SETTINGS_FRAME = "Settings"
ADD_DIALOG, NO_PRINTERS, SEARCHING = "Add Printer", "No Printers Found", "Searching for Printers"
# The dialog's Wayland app_id in the compositor's scene, ci run 51920681093.
ADD_DIALOG_APP_ID = "gnome-control-center"
# How far into that page the first row of the device list is: GtkTreeView rows
# are not in the accessibility tree.
FIRST_ROW_Y = 24
QMP_KEYS = {".": ("dot",), ":": ("shift", "semicolon")}
PANEL_EVIDENCE_BYTES = 6000
UPDATES_SERVICES = ("org.freedesktop.PackageKit", "org.gnome.Software")
FILE_SHARING_SCHEMA = "org.gnome.desktop.file-sharing"
GOA_SERVICE, GOA_PATH, GOA_ACCOUNT_IFACE = (
    "org.gnome.OnlineAccounts", "/org/gnome/OnlineAccounts", "org.gnome.OnlineAccounts.Account"
)
BLUEZ_SERVICE, BLUEZ_PATH = "org.bluez", "/"
# Settings' pages that disable the panel's Enable switch.
BLUETOOTH_AIRPLANE_PAGES = ("Airplane Mode is On", "Hardware Airplane Mode is On")
# Settings' pages without a working adapter that is on.
BLUETOOTH_EMPTY_PAGES = ("No Bluetooth Found", "Bluetooth Turned Off", *BLUETOOTH_AIRPLANE_PAGES)
SETTINGS_SIDEBAR = frozenset((
    "Network", "Bluetooth", "Displays", "Sound", "Power", "Multitasking", "Appearance", "Notifications",
    "Search", "Online Accounts", "Keyboard", "Printers", "Accessibility", "System"))
# Signed 16-bit PCM levels of the sink's monitor. The lane's sink is digital
# (QEMU's `none` audio backend), so silence is zeros but for rounding; a theme
# sound at full sink volume peaks in the thousands. A capture between the two
# bounds is neither, and fails both cases.
SILENT_PEAK, AUDIBLE_PEAK, AUDIBLE_RMS = 16, 500, 5
PORTAL_APP_ID = "org.gnome.Shell.PortalHelper"
CONNECTIVITY_PORTAL = 2
CONNECTIVITY_FULL = 4
PANEL_LAYOUT_GATE = "V-PANEL-LAYOUT"
STATUS_CLICK_GATE = "V-PANEL-STATUS-CLICK"
# The point the tour clicked and scripts/tuna-baseline clicks (#1994), then its neighbours.
STATUS_POINT = (WIDTH - 40, 12)
STATUS_OFFSETS = (-16, -8, 8, 16)
OSD_NAMESPACE = "tuna-osd"
GOLDEN = Path(__file__).resolve().parents[2] / "tests" / "a11y"
# The compositor snapshot's layer namespace of each AT-SPI top-level frame
# the lane clicks in (overview.rs, notify.rs, the panel).
FRAME_LAYERS = {"Top Bar": "tuna-panel", "Search": "tuna-shell-overview", "Dash": "tuna-shell-dash",
                "App Grid": "tuna-shell-appgrid", "Notifications": "tuna-shell-banners",
                "Volume is busy": "tuna-mount-operation", "Authentication Required": "tuna-mount-operation"}
# GNOME Shell 51 at 1280x800 (overview.rs thumbnails_strip_matches_gnome_51).
THUMBNAIL, CARD, STRIP_Y, CARD_Y, PITCH = (43, 26), (849, 509), 102, 152, 49
# GNOME Shell 51 workspacesView.js WORKSPACE_ANIMATION_TIME.
SLIDE_MS = 250
# V-TOUCHPAD-SWIPE's steps, in order (tuna-vm-desktop-gates TOUCHPAD_STEPS).
TOUCHPAD_STEPS = ("overview-open", "overview-close", "overview-cancel", "workspace-next", "workspace-previous")
SNAP_EDGE_PX = 2
TOP_EDGE_Y = 33
# What a screen-reader user reaches in the nested goldens, minus what depends on the
# hardware and services of the machine (the comparison.md "Intended
# differences"): these tiles show only when their service is on the bus.
OPTIONAL_GROUPS = (
    ("push button: Mute", "slider: Volume"),
    # The output menu button shows only with more than one output device
    # (gnome-shell 51 volume.js:173 `menuEnabled`, quickSettings.js:353).
    ("toggle button: Open sound output menu",),
    ("slider: Brightness",),
    ("toggle button: Wi-Fi", "toggle button: Wi-Fi Menu"),
    ("toggle button: Wired", "toggle button: Wired Menu"),
    ("toggle button: Bluetooth", "toggle button: Bluetooth Menu"),
    ("toggle button: Printers", "toggle button: Printers Menu"),
    ("toggle button: Mobile Network", "toggle button: Mobile Network Menu"),
    ("toggle button: Power Mode", "toggle button: Power Mode Menu"),
)
# Per stage: the golden file, and per frame the roles whose names depend on
# what is installed or open (the dash's app buttons, a hovered preview's Close).
STAGES = {
    "panel": ("panel.txt", {}),
    "overview": ("overview.txt", {"Dash": ("push button",), "Window Previews": ("push button",)}),
    "quick-settings": ("quick-settings.txt", {}),
}
DAY = re.compile(r"^\d{1,2}$")
DATE = re.compile(r"^(Monday|Tuesday|Wednesday|Thursday|Friday|Saturday|Sunday) [A-Z][a-z]+ \d{1,2} \d{4}$")


# ---- observations (scripts/tests/test_vm_shell_gates.py) -------------------

def slowdown_ms(scene, base):
    """GNOME's adjustAnimationTime: `base` ms times the session's
    GNOME_SHELL_SLOWDOWN_FACTOR, which the compositor reports as
    `animation_slowdown` (TunaOS images set 0.8)."""
    factor = scene.get("animation_slowdown")
    if not isinstance(factor, (int, float)) or factor <= 0:
        factor = 1.0
    return round(base * factor)


def canonical_role(role):
    """Newer AT-SPI reports GNOME's `button` where the goldens say `push button`."""
    return "push button" if role == "button" else role


def stable(name):
    """scripts/tuna-a11y-golden: names that change with the date read the same."""
    if DAY.match(name):
        return "#"
    if DATE.match(name):
        return "<date>"
    return name


def observed_groups(nodes):
    """The showing, named, non-label nodes as `role: name` lines in tree order,
    grouped by AT-SPI top-level frame. GTK's outer and inner exposure of one
    control (the same line twice in a row) counts once."""
    groups = {}
    for node in nodes:
        if not node.get("name") or node.get("role") == "label" or node.get("showing") is False:
            continue
        lines = groups.setdefault(node.get("toplevel"), [])
        line = f"{canonical_role(node['role'])}: {stable(node['name'])}"
        if not lines or lines[-1] != line:
            lines.append(line)
    return groups


def golden_groups(text):
    """A golden's lines grouped by the `frame:` line that opens each top level."""
    groups = []
    for line in text.splitlines():
        if line.startswith("frame: "):
            groups.append((line[len("frame: "):], []))
        if groups:
            groups[-1][1].append(line)
    return groups


def optional_group(line):
    return next((group for group in OPTIONAL_GROUPS if line in group), None)


def a11y_problems(stage, nodes, golden=None):
    """The shell's tree against the nested golden of the same stage: every
    frame shows, every control of the golden is there in the golden's order,
    except what the machine's hardware decides (OPTIONAL_GROUPS: all of a
    group or none) and the names that depend on what is installed or open."""
    name, dynamic = STAGES[stage]
    text = golden if golden is not None else (GOLDEN / name).read_text()
    seen = observed_groups(nodes)
    problems = []
    for frame, want in golden_groups(text):
        got = seen.get(frame)
        if got is None:
            problems.append(f"{stage}: frame {frame!r} is not showing")
            continue
        present = set(got)
        required = []
        for line in want:
            role = line.split(": ", 1)[0]
            if role in dynamic.get(frame, ()):
                continue
            group = optional_group(line)
            if group is not None and not present & set(group):
                continue
            required.append(line)
        missing = [line for line in required if line not in present]
        if missing:
            problems.append(f"{stage}: {frame!r} lacks {missing}")
        found = [line for line in required if line in present]
        order = list(dict.fromkeys(line for line in got if line in set(found)))
        if order != found:
            problems.append(f"{stage}: {frame!r} lists {order}, the golden's order is {found}")
    return problems


def find_nodes(nodes, name, toplevel=None, roles=None):
    return [n for n in nodes if n.get("name") == name and (toplevel is None or n.get("toplevel") == toplevel)
            and (roles is None or canonical_role(n.get("role")) in roles)]


def has(nodes, name, toplevel=None):
    return bool(find_nodes(nodes, name, toplevel))


def layer_rect(scene, namespace):
    rects = [layer["rect"] for layer in scene.get("layers") or [] if layer.get("namespace") == namespace]
    if len(rects) != 1:
        raise GateError(f"{len(rects)} {namespace} layers in the compositor snapshot, not one")
    return rects[0]


def node_point(nodes, name, scene, toplevel, roles=None):
    """The control's centre on screen: its top-level frame's layer origin plus
    its window-relative AT-SPI extents (Wayland exposes no global ones). GTK
    exposes some controls twice, nested, under one name; those count as one,
    clicked at the innermost. Anything else ambiguous is refused."""
    found = [n for n in find_nodes(nodes, name, toplevel, roles) if len(n.get("extents") or ()) == 4]
    if not found:
        raise GateError(f"no {name!r} control showing in {toplevel!r}")
    inner = min(found, key=lambda n: n["extents"][2] * n["extents"][3])
    if not all(contains(n["extents"], inner["extents"]) for n in found):
        raise GateError(f"{len(found)} un-nested {name!r} controls in {toplevel!r}")
    namespace = FRAME_LAYERS.get(toplevel)
    if namespace is None:
        raise GateError(f"no layer known for frame {toplevel!r}")
    layer = layer_rect(scene, namespace)
    x, y, w, h = inner["extents"]
    point = (layer[0] + x + w // 2, layer[1] + y + h // 2)
    if w <= 0 or h <= 0 or not inside(point, layer) or not inside(point, (0, 0, WIDTH, HEIGHT)):
        raise GateError(f"{name!r} centre {point} is outside its layer {layer} or the output")
    return point


def on_screen(nodes, name, scene, toplevel):
    """node_point, or None while the control is off its layer (another page)."""
    try:
        return node_point(nodes, name, scene, toplevel)
    except GateError:
        return None


def focused_node(nodes, matches):
    return any(n.get("focused") and matches(n) for n in nodes)


def window_of(scene, ident):
    rows = [w for w in scene.get("windows") or [] if w.get("id") == ident]
    return rows[0] if len(rows) == 1 else None


def focused_settings_window(scene, toplevel=None):
    """The focused window when it is Settings', else None. The Add Printer
    dialog (`toplevel`) is a window of its own, named for the process rather
    than the application (ci run 51920681093), that belongs to Settings'."""
    window = window_of(scene, scene["focused"])
    if window is None:
        return None
    if toplevel != ADD_DIALOG:
        return window if window.get("app_id") == SETTINGS_APP_ID else None
    owner = window_of(scene, window.get("application_window_id"))
    ours = window.get("app_id") == ADD_DIALOG_APP_ID and owner is not None and owner.get("app_id") == SETTINGS_APP_ID
    return window if ours else None


def half_rects(area):
    """Mutter's half tiles of a work area (windows.rs tile_area)."""
    x, y, w, h = area
    half = w // 2
    return [x, y, half, h], [x + w - half, y, half, h]


def vivid(pixel):
    """The overview's active-workspace ring follows the session accent: a vivid
    colour rather than one hue (tuna-gtk-shell-proof G-WS-THUMBS)."""
    high, low = max(pixel), min(pixel)
    return high - low > 100 and high > 150


def pixel_at(image, x, y):
    width = image[0]
    offset = (y * width + x) * 3
    return tuple(image[2][offset:offset + 3])


def strip_problems(scene, occupied):
    """Three workspaces put GNOME 51's thumbnail strip in the overview: one
    43x26 thumbnail per workspace in a row 6 px apart, centred at y 102, the
    active one marked, an empty trailing workspace, and the active card
    shrunk to 849x509 at y 152. `occupied` is the set of workspaces with windows."""
    problems = []
    thumbs = scene.get("thumbnails") or []
    order = sorted(thumbs, key=lambda t: t["workspace"])
    if len(thumbs) < 3:
        return [f"{len(thumbs)} thumbnails, not the strip of three or more"]
    if [t["workspace"] for t in order] != list(range(order[0]["workspace"], order[0]["workspace"] + len(order))):
        problems.append(f"thumbnail workspaces {[t['workspace'] for t in order]} are not consecutive")
    if not set(occupied) <= {t["workspace"] for t in order} or order[-1]["workspace"] in occupied:
        problems.append(f"thumbnails {[t['workspace'] for t in order]} do not end with one empty workspace "
                        f"after {sorted(occupied)}")
    if any(tuple(t["rect"][2:]) != THUMBNAIL for t in order):
        problems.append(f"thumbnail sizes {sorted({tuple(t['rect'][2:]) for t in order})}, not {THUMBNAIL}")
    if any(abs(t["rect"][1] - STRIP_Y) > 1 for t in order):
        problems.append(f"thumbnail rows {sorted({t['rect'][1] for t in order})}, not {STRIP_Y}")
    left = (WIDTH - (len(order) * THUMBNAIL[0] + (len(order) - 1) * (PITCH - THUMBNAIL[0]))) / 2
    if any(abs(t["rect"][0] - (left + PITCH * i)) > 2 for i, t in enumerate(order)):
        problems.append(f"thumbnail columns {[t['rect'][0] for t in order]}, not {PITCH} px apart from {left:.0f}")
    active = [t for t in order if t.get("active")]
    if len(active) != 1 or active[0]["workspace"] != scene.get("active_workspace"):
        problems.append(f"active thumbnails {[t['workspace'] for t in active]} for workspace "
                        f"{scene.get('active_workspace')}")
    cards = [c for c in scene.get("workspace_cards") or [] if c.get("active")]
    if len(cards) != 1 or (cards[0]["rect"][2], cards[0]["rect"][3]) != CARD or abs(cards[0]["rect"][1] - CARD_Y) > 1:
        problems.append(f"active card {[c['rect'] for c in cards]}, not {CARD[0]}x{CARD[1]} at y {CARD_Y}")
    return problems


def picker_problems(scene, workspace):
    """The window picker previews every shown window of the workspace, each
    scaled down inside the output."""
    problems = []
    minimized = set(scene.get("minimized") or [])
    wanted = {w["id"]: w for w in scene.get("windows") or []
              if w.get("workspace") == workspace and w["id"] not in minimized}
    previews = {p["id"]: p for p in scene.get("previews") or []}
    if set(previews) != set(wanted):
        problems.append(f"previews of windows {sorted(previews)}, the workspace shows {sorted(wanted)}")
    output = primary_output(scene)["rect"]
    for ident, preview in previews.items():
        rect, window = preview["rect"], wanted.get(ident)
        if not contains(output, rect) or rect[2] <= 0 or rect[3] <= 0:
            problems.append(f"preview {ident} at {rect} is not inside the output")
        elif window is not None and (rect[2] >= window["rect"][2] or rect[3] >= window["rect"][3]):
            problems.append(f"preview {ident} {rect[2:]} is not scaled down from its window {window['rect'][2:]}")
    return problems


def slide_record(history, scene):
    """The workspace switch that finished since `history` was read, if any."""
    now = (scene.get("workspace_slide") or {}).get("history") or []
    return now[-1] if now and now != history else None


def slide_problems(record, source, target, scene):
    """GNOME's key switch: both workspaces slide over 250 ms times the
    session's slow-down factor, drawn over more than one frame."""
    if record is None:
        return [f"no workspace switch {source} -> {target} was recorded"]
    problems = []
    if record.get("motion") != "slide" or (record.get("from"), record.get("to")) != (source, target):
        problems.append(f"switch recorded {record.get('motion')} {record.get('from')} -> {record.get('to')}, "
                        f"not a slide {source} -> {target}")
    expected = slowdown_ms(scene, SLIDE_MS)
    if record.get("duration_ms") != expected:
        problems.append(f"the slide lasted {record.get('duration_ms')} ms, not {expected}")
    if not isinstance(record.get("frames"), int) or record["frames"] < 2:
        problems.append(f"the slide drew {record.get('frames')} frame(s), not at least two")
    return problems


def touchpad_problems(records, home):
    """tuna-drm-smoke's D-TOUCHPAD-SWIPE rules on gates-touchpad's records:
    the overview follows held fingers and lands where the release projects,
    a sideways swipe is one finished gesture slide, nothing is left behind."""
    problems = [f"{step}: not run" for step in TOUCHPAD_STEPS if step not in records]
    # Per step: the overview and the workspace it must settle on.
    ends = {"overview-open": (1, home), "overview-close": (0, home), "overview-cancel": (0, home),
            "workspace-next": (0, home + 1), "workspace-previous": (0, home)}
    for step in (s for s in TOUCHPAD_STEPS if s in records):
        record, found = records[step], []
        before, after, held = record["before"], record["after"], record["held"]
        overview, workspace = ends[step]
        axis = "vertical" if step.startswith("overview-") else "horizontal"
        if record["device"].get("kind") != "touchpad" or record["device"].get("natural_scroll") is not True:
            found.append(f"{record['device']} is not a touchpad with GNOME's default natural scrolling")
        swipes = [sample["swipe"] or {} for sample in held]
        if not swipes or any((s.get("active"), s.get("fingers"), s.get("orientation")) != (True, 3, axis)
                             for s in swipes):
            found.append(f"the held fingers were {swipes}, not a three-finger {axis} swipe")
        progress = [sample["progress"] for sample in held]
        if step in ("overview-open", "overview-cancel"):
            if not all(0 < p < 1 for p in progress):
                found.append(f"the overview did not follow the held fingers: progress {progress}")
            elif any(b <= a for a, b in zip(progress, progress[1:])):
                found.append(f"the overview stopped following the held fingers: progress {progress}")
            if any(sample["open"] for sample in held):
                found.append("the overview was open before the release")
        if (after["progress"], after["open"]) != (overview, overview == 1):
            found.append(f"the release left the overview at {after['progress']}, open {after['open']}, not {overview}")
        if after["workspace"] != workspace:
            found.append(f"workspace {after['workspace']} is active, not {workspace}")
        if axis == "vertical":
            release = after["release"]
            if release is None or release == before["release"]:
                found.append("no release was recorded")
            elif release["target"] != overview:
                found.append(f"the release eased toward {release['target']}, not {overview}")
            elif step == "overview-cancel" and not (0 < release["from"] < 0.5 and release["velocity"] == 0):
                found.append(f"the slow swipe was released from {release['from']} at velocity {release['velocity']}, "
                             "not short of half way at rest")
        else:
            slide, source = after["slide"], home if step == "workspace-next" else home + 1
            if slide is None or slide == before["slide"] or after["sliding"]:
                found.append("no finished workspace slide was recorded")
            elif (slide.get("gesture"), slide.get("from"), slide.get("to")) != (True, source, workspace):
                found.append(f"the slide was {slide}, not a gesture slide {source} -> {workspace}")
        if record["device_gone"] is not True:
            found.append("the compositor still lists the emulated clickpad")
        problems += [f"{step}: {p}" for p in found]
    if TOUCHPAD_STEPS[-1] in records:
        end = records[TOUCHPAD_STEPS[-1]]["end"]
        if (end["swipe"] or {}).get("active") is not False:
            problems.append("at the end a swipe is still active")
        if end["open"] or end["progress"] != 0 or end["workspace"] != home:
            problems.append(f"at the end the overview is at {end['progress']} and workspace {end['workspace']} is "
                            f"active, not the desktop of workspace {home}")
    return problems


def popup_problems(watch):
    """The workspace switcher popup showed during the switch, inside the output,
    and went again."""
    samples = watch.get("samples") or []
    if not samples:
        return ["the workspace switcher popup never appeared"]
    problems = []
    if any(not contains((0, 0, WIDTH, HEIGHT), s["rect"]) or s["rect"][2] <= 0 for s in samples):
        problems.append(f"the popup at {[s['rect'] for s in samples][:2]} is not inside the output")
    if watch.get("gone") is not True:
        problems.append("the workspace switcher popup never went away")
    return problems


def banner_problems(rect, output):
    """GNOME's banner: top centre, just under the top bar."""
    problems = []
    if not contains(output["rect"], rect) or rect[2] <= 0 or rect[3] <= 0:
        problems.append(f"banner {rect} is not inside the output")
    elif abs(rect[0] + rect[2] / 2 - (output["rect"][0] + output["rect"][2] / 2)) > 3:
        problems.append(f"banner {rect} is not centred on the output")
    if rect[1] > 80:
        problems.append(f"banner {rect} is not at the top of the output")
    return problems


def events_for(events, signal, ident):
    return [e for e in events if e.get("signal") == signal and e.get("args") and e["args"][0] == ident]


def closed_reason(events, ident):
    """NotificationClosed's reason for one notification: 1 expired, 2 dismissed."""
    rows = events_for(events, "NotificationClosed", ident)
    return rows[-1]["args"][1] if rows else None


def action_invoked(events, ident):
    rows = events_for(events, "ActionInvoked", ident)
    return rows[-1]["args"][1] if rows else None


def group_node(nodes, app):
    """The date menu's collapsed notification group for an app."""
    return next((n for n in nodes if n.get("name") == app
                 and (n.get("description") or "").endswith("notifications, collapsed")), None)


def near(point, target, tolerance=2):
    return point is not None and all(abs(a - b) <= tolerance for a, b in zip(point, target))


def move_problems(before, after, delta, size):
    """The header-bar drag moved the window by the drag distance (the nested
    G-APP-DRAG bound: at least half of it, at most all, on each axis) and left
    its size alone."""
    problems = []
    for axis, name in ((0, "x"), (1, "y")):
        moved = after[axis] - before[axis]
        low, high = sorted((delta[axis] / 2, delta[axis] + (2 if delta[axis] >= 0 else -2)))
        if not low <= moved <= high:
            problems.append(f"the window moved {moved} px in {name} for a {delta[axis]} px drag")
    if list(after[2:]) != list(size):
        problems.append(f"the window's size changed from {size} to {after[2:]}")
    return problems


def resize_problems(before, after, grow, origin_shift=(0, 0)):
    """An edge drag changed the size by exactly the drag (within 2 px) and moved
    the origin only for a left or top edge."""
    problems = []
    for axis, name in ((0, "width"), (1, "height")):
        got = after[2 + axis] - before[2 + axis]
        if abs(got - grow[axis]) > 2:
            problems.append(f"{name} changed by {got}, not {grow[axis]}")
    for axis, name in ((0, "x"), (1, "y")):
        got = after[axis] - before[axis]
        if abs(got - origin_shift[axis]) > 2:
            problems.append(f"{name} moved {got}, not {origin_shift[axis]}")
    return problems


def accent_preview_problems(name, blue, seen):
    """The tile preview under accent `name`, against its first, blue frame. It
    draws the accent at half opacity, so red #e62d42 for blue #3584e4 is +88
    red and -81 blue whatever is under it (the nested G-ACCENT-COLOR)."""
    if name == "red":
        good = seen[0] - blue[0] >= 60 and blue[2] - seen[2] >= 60
    else:
        good = near_color(seen, blue, 6)
    return [] if good else [f"accent-color {name} left the held tile preview at {seen}; its blue frame was {blue}"]


def accent_desktop_problems(first, seen):
    return [] if near_color(seen, first, 6) else [f"the desktop beside the preview went from {first} to {seen}"]


def accent_points(scene, preview):
    """A point of the tile preview clear of the dragged window, and a desktop
    point outside it."""
    x, y, w, h = preview
    rows = range(y + h - 20, y + 20, -10)
    return {"preview": clear_point(scene, range(x + w - 40, x + 40, -20), rows),
            "desktop": clear_point(scene, range(WIDTH - 20, x + w + 40, -20), rows)}


def shadow_problems(surface, rect):
    """GTK draws its resize handles in the invisible border outside the window
    geometry: the surface must be larger than the geometry on both axes, by
    more than the 4 px the lane grabs from."""
    extra = [surface[0] - rect[2], surface[1] - rect[3]]
    if min(extra) < 12:
        return [f"GTK's surface {surface} leaves no invisible border around the geometry {rect[2:]}"]
    return []


def queue_problems(samples, first, second):
    """GNOME's message tray shows one banner at a time: never both, the first
    alone, and the second only once the first is gone."""
    problems = []
    if any(first in s and second in s for s in samples):
        problems.append("two banners showed at once")
    if not any(first in s and second not in s for s in samples):
        problems.append("the first banner was never seen alone")
    return problems


def portal_window(scene):
    """The captive-portal login window in the compositor snapshot, if one."""
    rows = [w for w in scene.get("windows") or [] if w.get("app_id") == PORTAL_APP_ID]
    return rows[0] if len(rows) == 1 else None


def portal_requests_ok(requests):
    """Both NetworkManager's redirected connectivity probe (/nm-check -> 302)
    and the portal helper's follow of that redirect (/portal -> 200) must
    have reached the local HTTP server."""
    nm_redirect = any(
        r.get("method") == "GET" and r.get("path") == "/nm-check" and r.get("status") == 302
        for r in requests
    )
    login_loaded = any(
        r.get("method") == "GET" and r.get("path") == "/portal" and r.get("status") == 200
        for r in requests
    )
    return nm_redirect, login_loaded


def captive_portal_problems(started, shown, window, requests, online, output):
    """Check the captive-portal flow end to end: PORTAL reached, banner shown
    with the connection name, login window opened and redirected page loaded,
    and FULL connectivity restored."""
    problems = []
    if not isinstance(started, dict) or started.get("connectivity") != CONNECTIVITY_PORTAL:
        got = started.get("connectivity") if isinstance(started, dict) else None
        problems.append(f"NetworkManager reached connectivity {got}, not PORTAL ({CONNECTIVITY_PORTAL})")
    conn_id = started.get("connection_id") if isinstance(started, dict) else None
    if conn_id and not has(shown.get("nodes") or [], conn_id, "Notifications"):
        problems.append(f"the 'Sign in to Network' banner did not name connection {conn_id!r}")
    if window is None:
        problems.append(f"no {PORTAL_APP_ID} window mapped")
    else:
        rect = window.get("rect") or [0, 0, 0, 0]
        if rect[2] <= 0 or rect[3] <= 0 or not contains(output["rect"], rect):
            problems.append(f"{PORTAL_APP_ID} window rect {rect} is not inside output {output['rect']}")
    nm_redirect, login_loaded = portal_requests_ok(requests or [])
    if not nm_redirect:
        problems.append("the local HTTP server recorded no 302 redirect on /nm-check")
    if not login_loaded:
        problems.append("the portal helper never followed the redirect to /portal")
    if not isinstance(online, dict) or online.get("connectivity") != CONNECTIVITY_FULL:
        got = online.get("connectivity") if isinstance(online, dict) else None
        problems.append(f"NetworkManager reached connectivity {got}, not FULL ({CONNECTIVITY_FULL}) after sign-in")
    if problems:
        paths = [f"{r.get('method')} {r.get('path')} {r.get('status')}" for r in requests or []][:12]
        seen = started.get("connectivity") if isinstance(started, dict) else None
        problems.append(f"observed: PORTAL-wait connectivity={seen}, requests={paths}")
    return problems


def sound_audible(case):
    return case["pcm"]["peak"] >= AUDIBLE_PEAK and case["pcm"]["rms"] >= AUDIBLE_RMS


def sound_identity_problems(identity):
    """The image itself ships the module, and one real HDA device is the default sink."""
    problems = [f"{name} is not installed" for name, version in identity["packages"].items() if not version]
    if identity["libcanberra_shipped"] is not True:
        problems.append("libcanberra is not among the image's shipped packages (shipped-packages.txt)")
    return problems + hda_sink_problems(identity["sink"])


def hda_sink_problems(sink):
    defaults, sinks, problems = sink["defaults"], sink["sinks"], []
    if len(defaults) != 1 or len(sinks) != 1:
        problems.append(f"{len(defaults)} default sink entries naming {len(sinks)} Audio/Sink nodes, not one default")
    elif not str(sinks[0].get("factory.name")).startswith("api.alsa") \
            or sinks[0].get("kernel_driver") != "snd_hda_intel":
        problems.append(f"the default sink {sinks[0]} is not the ALSA HDA device")
    return problems


def capture_problems(name, case, defaults):
    """A monitor capture of the default sink, over its whole window."""
    problems, pcm = [], case["pcm"]
    if [case["sink"]] != defaults:
        problems.append(f"{name}: captured {case['sink']}, not the default sink {defaults}")
    if pcm["bytes"] < pcm["expected_bytes"] * 0.9:
        problems.append(f"{name}: the capture is too short, {pcm['bytes']} of {pcm['expected_bytes']} bytes")
    return problems


def sound_feedback_problems(identity, positive, control):
    """The dialog sounds with the module and not without it, on the same real
    sink, backend and capture window."""
    problems = sound_identity_problems(identity)
    for name, case in (("positive", positive), ("control", control)):
        if case["shown"] is not True:
            problems.append(f"{name}: the dialog was not shown")
        problems += capture_problems(name, case, identity["sink"]["defaults"])
    if positive["backend"] != control["backend"]:
        problems.append(f"the cases' backends differ: {positive['backend']} and {control['backend']}")
    if identity["module"]["realpath"] not in positive["module_maps"]:
        problems.append(f"positive: the client did not map {identity['module']['realpath']} "
                        f"({positive['module_maps']})")
    if control["module_maps"]:
        problems.append(f"control: the client still mapped {control['module_maps']}")
    if not sound_audible(positive):
        problems.append(f"with the module, the sink's monitor peaked at {positive['pcm']['peak']} "
                        f"(RMS {positive['pcm']['rms']}), not a sound "
                        f"(client settings {positive.get('settings')}, "
                        f"{len(positive.get('streams') or [])} output streams seen)")
    if control["pcm"]["peak"] > SILENT_PEAK:
        problems.append(f"without the module, the sink's monitor peaked at {control['pcm']['peak']}, not silence")
    return problems


def labels_under(nodes, index):
    """The label texts inside nodes[index], in a preorder dump with depths."""
    labels = []
    for node in nodes[index + 1:]:
        if node["depth"] <= nodes[index]["depth"]:
            break
        if node["role"] == "label" and node["name"]:
            labels.append(node["name"])
    return labels


def settings_row(nodes, name):
    """The index of the Sound panel's one combo row called `name`, or None."""
    found = [i for i, node in enumerate(nodes) if node["role"] == "combo box" and node["name"] == name]
    if len(found) > 1:
        raise GateError(f"{len(found)} rows are called {name!r}")
    return found[0] if found else None


def configuration_items(nodes, descriptions):
    """The open Configuration list: its profile names, and the focused one.
    The panel's sidebar has list items too; those name no profile."""
    items, focused = [], None
    for index, node in enumerate(nodes):
        if node["role"] != "list item":
            continue
        names = [name for name in labels_under(nodes, index) if name in descriptions]
        if len(names) == 1:
            items.append(names[0])
            if node["focused"]:
                focused = names[0]
    return items, focused


def profile_problems(start, now, chosen):
    """The card runs the profile chosen in Settings, WirePlumber kept it, and
    the default output is the node that profile made."""
    card = now["card"]
    if card is None:
        return ["the card is gone"]
    active = card["active"] or {}
    problems = []
    if active.get("description") != chosen or active.get("name") == start["card"]["active"]["name"]:
        problems.append(f"the card's active profile is {active.get('name')} ({active.get('description')}), "
                        f"not the chosen {chosen!r}")
    if now["default_device"] != card["id"]:
        problems.append(f"the default output {now['default']} is not on the card")
    if now["outputs"] == start["outputs"]:
        problems.append("PipeWire's outputs did not change with the profile")
    if now["stored"] != active.get("name"):
        problems.append(f"WirePlumber stored {now['stored']}, not the active profile")
    return problems


def configuration_target(card, items):
    """The profile to choose: PREFERRED_PROFILE if the list offers it, else the
    first one offered that is not active."""
    others = [name for name in items if name != card["active"]["description"]]
    if not others:
        raise GateError(f"the Configuration list offers no other profile: {items}")
    offered = [profile for profile in card["profiles"] if profile["description"] in others]
    return next((profile for profile in offered if profile["name"] == PREFERRED_PROFILE), None) \
        or next(profile for profile in offered if profile["description"] == others[0])


def configuration_state(nodes, descriptions):
    """Whether the Configuration list has closed, and the profile its row shows."""
    row = settings_row(nodes, "Configuration")
    labels = labels_under(nodes, row) if row is not None else []
    return {"closed": configuration_items(nodes, descriptions)[1] is None,
            "row": next((label for label in labels if label in descriptions), None)}


def profile_conclusion(shown, control, target):
    """One sentence that tells whether Settings never sent the choice or
    PipeWire did not take it, from the row after Return (None if it was not
    pressed) and the direct control."""
    if shown is None:
        row = "Return was not pressed"
    elif "row" in shown:
        row = f"after Return the Configuration row showed {shown['row']!r}" \
            + ("" if shown["closed"] else " with its list still open")
    else:
        row = "the Configuration row could not be read after Return"
    if "active" not in control:
        return f"{row}, and the direct control gave no answer"
    result = f"(active {control['active']}, stored {control.get('stored')}"
    result += f", wpctl: {str(control['error'])[:80]})" if control.get("error") else ")"
    if control.get("before") == target["name"]:
        return f"{row}, and the profile had changed late, before the direct control {result}"
    verb = "accepted" if control["active"] == target["name"] else "did not take"
    return f"{row}, and PipeWire {verb} the same profile set directly {result}"


def bounded_profile_evidence(evidence):
    """A copy within PROFILE_EVIDENCE_BYTES: later readings do not repeat the
    card's profile list, then the logs lose their oldest lines."""
    value = json.loads(json.dumps(evidence))
    ((value.get("changed") or {}).get("card") or {}).pop("profiles", None)
    return cut_logs(value, PROFILE_EVIDENCE_BYTES)


def cut_logs(evidence, limit):
    """A copy whose diagnosis logs lose their oldest lines until it fits `limit`."""
    value = json.loads(json.dumps(evidence))
    logs = [log["lines"] for log in (value.get("diagnosis") or {}).values()
            if isinstance(log, dict) and isinstance(log.get("lines"), list)]
    while len(json.dumps(value, indent=2)) > limit and any(logs):
        max(logs, key=lambda lines: len(json.dumps(lines))).pop(0)
    return value


def shell_output_problems(nodes, before, now):
    """The shell's open output menu shows every current output and none that
    the profile change removed."""
    shown = {node["name"] for node in nodes if node["role"] == "button"}
    problems = [f"the shell's output list lacks {name!r}" for name in now if name not in shown]
    return problems + [f"the shell's output list still shows {name!r}" for name in before
                       if name not in now and name in shown]


def balance_sink_problems(reading):
    """The default sink is the HDA card's, in stereo, with an active Route."""
    problems = hda_sink_problems(reading["sink"])
    if reading["route"] is None:
        problems.append("the default sink's device has no active output Route")
    elif len(reading["route"]["volumes"]) != 2 or len(reading["node"]) != 2:
        problems.append(f"the sink has not two channels: Route {reading['route']['volumes']}, node {reading['node']}")
    return problems


def channel_levels(volumes):
    """PipeWire's linear channel volumes on the sliders' cubic scale."""
    return [volume ** (1 / 3) for volume in volumes]


def unbalanced(reading):
    """Both channels sound, one of them clearly quieter."""
    levels = channel_levels(reading["route"]["volumes"])
    return 0 < min(levels) <= UNBALANCED_SHARE * max(levels)


def balance_problems(before, after):
    """The shell's slider lowered the loudest channel of the device's Route,
    kept the left/right ratio, and the sink node agrees with the Route."""
    problems = balance_sink_problems(after)
    if problems:
        return problems
    old, new = channel_levels(before["route"]["volumes"]), channel_levels(after["route"]["volumes"])
    if max(old) - max(new) < MOVED:
        problems.append(f"the Route's loudest channel did not follow the shell's slider down: {old} to {new}")
    # Each channel's share of the loudest, so that swapped channels differ too.
    if any(abs(a / max(old) - b / (max(new) or 1)) > SHARE_TOLERANCE for a, b in zip(old, new)):
        problems.append(f"the channels' ratio changed: Route levels {old} to {new}")
    node = channel_levels(after["node"])
    if any(abs(a - b) > SHARE_TOLERANCE for a, b in zip(node, new)):
        problems.append(f"the sink node's levels {node} disagree with the Route's {new}")
    return problems


def name_entry(nodes):
    """The text entry of Settings' Name row, as the settings probe recorded it, or None."""
    found = [node for node in nodes if (node["role"], node["name"]) == ("text", "Name")]
    if len(found) > 1:
        raise GateError(f"{len(found)} Name entries in Settings' Users panel, not one")
    return found[0] if found else None


def users_conclusion(diagnosis):
    """Why AccountsService kept the old name."""
    if diagnosis["authentication"]:
        return f"the Name row could not be edited without authentication: the shell showed {AUTHENTICATION}"
    lines = (diagnosis.get("journal") or {}).get("lines") or []
    refusal = next((line for line in reversed(lines) if re.search(r"not authorized|not permitted", line, re.I)), None)
    if refusal is not None:
        return f"the Name row could not be edited, refused: {refusal[-160:]}"
    now = (diagnosis.get("reading") or {}).get("real_name")
    return f"AccountsService RealName stayed {now!r} after Return in the Name row"


def named_node(nodes, role, name):
    """The first node of that role and name in a preorder dump, or None."""
    return next((n for n in nodes if (canonical_role(n["role"]), n["name"]) == (canonical_role(role), name)), None)


# ---- the gates on a live guest ---------------------------------------------

def wired_switch(nodes):
    """The switch in the Network panel's Wired group, or None. Found by its
    group, as its own name is the row's title, which tells the device's state."""
    found, group = [], None
    for node in nodes:
        if group is not None and node["depth"] <= group:
            group = None
        if group is None and (node["role"], node["name"]) == ("grouping", WIRED):
            group = node["depth"]
        elif group is not None and node["role"] == "switch":
            found.append(node)
    if len(found) > 1:
        raise GateError(f"{len(found)} switches in Settings' Wired group, not one")
    return found[0] if found else None


def bluetooth_tile(nodes):
    """Whether quick settings' Bluetooth tile is on, or None when it is not showing."""
    tiles = find_nodes(nodes, "Bluetooth", "Top Bar", ("toggle button",))
    return any(tile["checked"] for tile in tiles) if tiles else None


def wired_tile(nodes):
    """Whether quick settings' Wired tile is on, or None when it is not showing.
    GTK may expose it twice; either one checked is on."""
    tiles = find_nodes(nodes, WIRED, "Top Bar", ("toggle button",))
    return any(tile["checked"] for tile in tiles) if tiles else None


def network_problems(start, now, up):
    """NetworkManager has the lane's wired device activated on the connection
    it had at the start (`up`), or disconnected."""
    problems = []
    if now["driver"] != NETWORK_DRIVER:
        problems.append(f"the wired device's driver is {now['driver']}, not the lane's virtio-net card")
    if now["device"] != start["device"]:
        problems.append(f"the wired device was {start['device']} and is now {now['device']}")
    want, word = (NM_ACTIVATED, "activated") if up else (NM_DISCONNECTED, "disconnected")
    if now["state"] != want:
        problems.append(f"NetworkManager reports {now['interface']} in state {now['state']}, not {word} ({want})")
    active, saved = now["connection"], start["connection"]
    if up and (active or {}).get("uuid") != saved["uuid"]:
        problems.append(f"the active connection is {active and active['id']!r}, not the saved {saved['id']!r}")
    if not up and active:
        problems.append(f"the device still names the connection {active['id']!r}")
    return problems


def network_conclusion(diagnosis, up):
    """The decisive fact about a device that did not follow the switch."""
    lines = (diagnosis.get("journal") or {}).get("lines") or []
    refusal = next((line for line in reversed(lines) if re.search(r'result="fail"|not authorized', line, re.I)), None)
    switch, want, other = diagnosis["switch"], *(("on", "off") if up else ("off", "on"))
    if refusal is not None:
        reason = re.search(r'reason="([^"]+)"', refusal)
        fact = f"refused: {(reason[1] if reason else refusal[-160:])[:160]}"
    elif "error" in switch:
        fact = "the switch could not be read after the click"
    elif switch["checked"] is None:
        fact = "the switch is gone after the click"
    elif switch["checked"] is up:
        fact = f"the switch reads {want}, but the device did not follow"
    elif (diagnosis.get("pressed") or {}).get("checked") is up:
        fact = f"the switch read {want} after the click and then went back to {other}"
    else:
        fact = f"the switch still reads {other}, with the focus on {switch['focus'] or 'nothing'}"
    return f"{fact}; NetworkManager polls saw the states {', '.join(map(str, diagnosis['states'])) or 'none'}"


class ShellGates(Gates):
    def __init__(self, qmp, agent, out, record, read_ppm):
        super().__init__(qmp, agent, out, record, read_ppm, name="shell-gates")
        self.tag = self.key[:8]
        self.home = None

    def gate(self, name, body, *args):
        """Any failure of a gate's own steps is that gate's recorded failure;
        the desktop is put back to rest for the next one."""
        try:
            detail = body(*args)
        except Exception as error:  # noqa: BLE001 - the lane records it; cleanup still runs
            self.record(name, False, f"{type(error).__name__}: {error}"[:900])
            self.recorded.add(name)
            self.rest()
            return False
        self.record(name, True, detail)
        self.recorded.add(name)
        return True

    def rest(self):
        """Best effort after a failure: no held keys or buttons, no menu or
        overview, the main window and the session on their workspace, banners on."""
        for step in (lambda: self.button(False), lambda: self.hold("meta_l", False), lambda: self.qmp.keys("esc"),
                     self.idle_desktop, lambda: self.put_back(self.main(self.state())[1]["id"], self.home),
                     lambda: self.guest("gates-banners", "set", "true")):
            try:
                step()
            except Exception:  # noqa: BLE001 - the failed gate's own message is the record
                continue

    # Input the base lane helpers lack: held buttons and keys.
    def button(self, down, name="left"):
        self.qmp.cmd("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": name}}])
        time.sleep(0.1)

    def hold(self, qcode, down):
        self.qmp.cmd("input-send-event", events=[
            {"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": qcode}}}])
        time.sleep(0.1)

    def drag(self, start, end, during=None, steps=12, keys=()):
        """Press at `start`, walk to `end`, run `during` with the button held,
        release. Super and friends in `keys` are held across the whole drag."""
        for qcode in keys:
            self.hold(qcode, True)
        try:
            self.move(*start)
            self.button(True)
            for step in range(1, steps + 1):
                self.move(start[0] + (end[0] - start[0]) * step / steps, start[1] + (end[1] - start[1]) * step / steps)
            time.sleep(0.3)
            if during is not None:
                during()
        finally:
            self.button(False)
            for qcode in reversed(keys):
                self.hold(qcode, False)
        time.sleep(0.4)

    def armed(self, action, args, act, seconds=6):
        """Arm a guest watcher, then send `act`'s real input (Gates.watched for
        the guest's other watchers)."""
        import threading
        box = {}

        def watch():
            try:
                box["value"] = self.guest(action, *args, seconds, timeout=seconds + 20)
            except Exception as error:  # noqa: BLE001 - re-raised on the lane's thread below
                box["error"] = error
        thread = threading.Thread(target=watch, daemon=True)
        thread.start()
        time.sleep(1.0)
        act()
        thread.join(seconds + 25)
        if thread.is_alive() or "error" in box:
            raise GateError(f"{action} watch failed: {box.get('error', 'still running')}")
        return box["value"]

    # The shell's accessibility tree.
    def dump(self, *frames):
        return self.guest("gates-a11y", *frames, timeout=60)

    def see(self, predicate, message, *frames, timeout=20, interval=0.4):
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            last = self.dump(*frames)
            if predicate(last["nodes"]):
                return last
            time.sleep(interval)
        self.save(f"a11y-timeout-{len(self.log):03d}.json", last)
        raise GateError(message)

    def settled_absence(self, name, message, *frames, samples=3, interval=0.8):
        """`name` shows in none of several consecutive trees."""
        for _ in range(samples):
            last = self.dump(*frames)
            if has(last["nodes"], name):
                self.save(f"a11y-present-{len(self.log):03d}.json", last)
                raise GateError(message)
            time.sleep(interval)

    def focus_node(self, matches, schedule, message):
        """Walk the keyboard focus onto the control `matches` accepts: each
        (keys, count) step sends its keys up to `count` times, reading the
        shell's focus after each."""
        last = None
        for keys, count in schedule:
            for _ in range(count):
                self.qmp.keys(*keys)
                time.sleep(0.3)
                last = self.dump()
                if focused_node(last["nodes"], matches):
                    return last
        self.save(f"focus-timeout-{len(self.log):03d}.json", last)
        raise GateError(message)

    # Desktop states.
    def idle_desktop(self):
        value = self.state()
        scene = value["scene"]
        if scene.get("session_mode") != "gnome":
            raise GateError(f"the session is in {scene.get('session_mode')!r} mode, not the floating desktop")
        if scene["overview_open"]:
            self.qmp.keys("esc")
            value = self.wait(lambda v: not v["scene"]["overview_open"], 10, "Escape did not close the overview")
        return value

    def open_overview(self):
        self.qmp.keys("meta_l")
        return self.wait(lambda v: v["scene"]["overview_open"] and (v["scene"].get("overview_progress") or 0) >= 1,
                         15, "Super did not open the settled overview")

    def close_overview(self):
        self.qmp.keys("esc")
        return self.wait(lambda v: not v["scene"]["overview_open"], 10, "Escape did not close the overview")

    def banners_state(self):
        return self.guest("gates-banners", "get")["show-banners"].strip()

    def events(self):
        return self.guest("gates-notify", "monitor-read", self.key)["events"]

    def send(self, title, urgency="normal", action=None):
        args = [title, "Sent with notify-send by the lane", urgency] + ([action] if action else [])
        return self.guest("gates-notify", "send", self.key, *args, timeout=40)

    def title(self, word):
        return f"Tuna VM Gates {word} {self.tag}"

    # ---- V-A11Y-TREE ------------------------------------------------------
    def a11y_tree(self):
        self.idle_desktop()
        counts, problems = {}, []

        def stage(name, dump):
            self.save(f"a11y-{name}.json", dump["nodes"])
            counts[name] = len(observed_groups(dump["nodes"]).get("Top Bar", [])) + sum(
                len(lines) for frame, lines in observed_groups(dump["nodes"]).items() if frame != "Top Bar")
            problems.extend(a11y_problems(name, dump["nodes"]))

        stage("panel", self.see(lambda n: has(n, "Activities", "Top Bar") and has(n, "System", "Top Bar"),
                                "the top bar never showed its controls"))
        # The golden was taken with a window preview hovered: its chrome is a frame of its own.
        previews = self.open_overview()["scene"].get("previews") or []
        if not previews:
            raise GateError("the overview shows no window preview to hover")
        hovered = previews[0]["rect"]
        self.move(hovered[0] + hovered[2] // 2, hovered[1] + hovered[3] // 2)
        stage("overview", self.see(lambda n: has(n, "Show Apps", "Dash") and has(n, "Search", "Search")
                                   and has(n, "Window Previews"),
                                   "the overview never showed its dash, search and a hovered preview's chrome"))
        self.close_overview()
        self.qmp.keys("meta_l", "s")
        stage("quick-settings", self.see(lambda n: has(n, "Do Not Disturb") and has(n, "Take Screenshot"),
                                         "Super+S never showed quick settings"))
        self.qmp.keys("esc")
        self.see(lambda n: not has(n, "Do Not Disturb"), "Escape did not close quick settings")
        if problems:
            raise GateError("; ".join(problems))
        return (f"the shell's AT-SPI tree matches the nested goldens (tests/a11y/*.txt) at the panel "
                f"({counts['panel']} named nodes), the overview ({counts['overview']}) and quick settings "
                f"({counts['quick-settings']}): every frame shows, every control in the golden's order, "
                "hardware-dependent tiles whole or absent (shell-gates/a11y-*.json)")

    # ---- V-NOTIFY ---------------------------------------------------------
    def notify(self):
        self.idle_desktop()
        if self.banners_state() != "true":
            raise GateError("show-banners is off before the gate starts")
        self.guest("gates-notify", "monitor-start", self.key)
        output = primary_output(self.state()["scene"])
        first, second, third, quiet = (self.title(w) for w in ("first banner", "queued", "keyboard", "low"))
        one = self.send(first, action="open=Open Probe")
        shown = self.see(lambda n: has(n, first), "no banner for notify-send", "Notifications")
        banner = layer_rect(shown["scene"], "tuna-shell-banners")
        placement = banner_problems(banner, output)
        self.frame("notify-banner")
        # GNOME 51's banner shows its action buttons only expanded (messageList.js:628-649), which the
        # pointer coming onto it does, holding it there too (messageTray.js:977-997, :1105-1108).
        self.move(banner[0] + banner[2] // 2, min(HEIGHT - 1, banner[1] + banner[3] + 120))
        time.sleep(0.3)
        self.move(*node_point(shown["nodes"], first, shown["scene"], "Notifications"))
        self.see(lambda n: has(n, "Open Probe", "Notifications"), "the pointer on the banner never showed its action",
                 "Notifications")
        two = self.send(second)
        time.sleep(1.5)
        together = self.dump("Notifications")
        samples = [{first, second} & {n["name"] for n in shown["nodes"]},
                   {first, second} & {n["name"] for n in together["nodes"]}]
        problems = placement + queue_problems(samples, first, second)
        self.save("notify-queue.json", {"shown": shown["nodes"], "together": together["nodes"]})
        press = node_point(together["nodes"], "Open Probe", together["scene"], "Notifications")
        self.qmp.click(*press)
        self.see(lambda n: not has(n, first) and has(n, second), "the action press did not advance the banner queue",
                 "Notifications")
        events = self.wait_events(lambda e: action_invoked(e, one["id"]) is not None, "the action never reached the app")
        if action_invoked(events, one["id"]) != "open":
            problems.append(f"the banner's action reached the app as {action_invoked(events, one['id'])!r}")
        # Keyboard: Super+N focuses the banner, Delete dismisses it, Escape expires one.
        self.qmp.keys("meta_l", "n")
        self.see(lambda n: focused_node(n, lambda x: x.get("name") == second), "Super+N did not focus the banner",
                 "Notifications")
        self.qmp.keys("delete")
        self.see(lambda n: not has(n, second), "Delete did not close the focused banner", "Notifications")
        three_sent = self.send(third)
        self.see(lambda n: has(n, third), "no banner for the third notification", "Notifications")
        self.qmp.keys("meta_l", "n")
        self.see(lambda n: focused_node(n, lambda x: x.get("name") == third), "Super+N did not focus the second banner",
                 "Notifications")
        self.qmp.keys("esc")
        self.see(lambda n: not has(n, third), "Escape did not expire the focused banner", "Notifications")
        events = self.wait_events(lambda e: closed_reason(e, three_sent["id"]) is not None,
                                  "the banner's expiry never reached the app")
        if closed_reason(events, two["id"]) != 2:
            problems.append(f"Delete closed the banner with reason {closed_reason(events, two['id'])}, not 2 (dismissed)")
        if closed_reason(events, three_sent["id"]) != 1:
            problems.append(f"Escape closed the banner with reason {closed_reason(events, three_sent['id'])}, not 1 (expired)")
        # Low urgency is for the list only.
        self.send(quiet, "low")
        self.settled_absence(quiet, "a low-urgency notification showed a banner", "Notifications")
        self.save("notify-events.json", events)
        if problems:
            raise GateError("; ".join(problems))
        return ("notify-send's banner shows top centre under the bar, the pointer on it shows its action, the next "
                "waits for it "
                "(one banner at a time) and shows when the action press reaches the app; Super+N then Delete "
                "dismisses (reason 2), Escape expires (reason 1); low urgency never banners "
                "(shell-gates/notify-*.json)")

    def wait_events(self, predicate, message, timeout=15):
        deadline = time.monotonic() + timeout
        events = []
        while time.monotonic() < deadline:
            events = self.events()
            if predicate(events):
                return events
            time.sleep(0.4)
        self.save(f"events-timeout-{len(self.log):03d}.json", events)
        raise GateError(message)

    # ---- V-NOTIFY-DND -----------------------------------------------------
    def toggle_dnd(self, want):
        """Do Not Disturb from the quick-settings tile, by keys: Shift+Tab wraps
        to the last stop, the tile."""
        self.idle_desktop()
        self.qmp.keys("meta_l", "s")
        self.see(lambda n: has(n, "Do Not Disturb"), "Super+S never showed quick settings")
        self.focus_node(lambda n: n.get("name") == "Do Not Disturb", [(("shift", "tab"), 40), (("tab",), 40)],
                        "the keyboard never reached the Do Not Disturb tile")
        self.qmp.keys("ret")
        seen = self.see(lambda n: any(x["name"] == "Do Not Disturb" and x["checked"] == want for x in n),
                        f"the Do Not Disturb tile never read {'on' if want else 'off'}")
        shown = self.banners_state()
        self.qmp.keys("esc")
        self.see(lambda n: not has(n, "Do Not Disturb"), "Escape did not close quick settings")
        if shown != ("false" if want else "true"):
            raise GateError(f"show-banners is {shown} with the tile {'on' if want else 'off'}")
        return seen

    def open_list(self):
        self.qmp.keys("meta_l", "v")
        return self.see(lambda n: has(n, "Previous month"), "Super+V never opened the date menu")

    def dnd(self):
        self.idle_desktop()
        if self.banners_state() != "true":
            raise GateError("show-banners is off before the gate starts")
        app, held_one, held_two, critical, after = "Tuna VM Gates", self.title("held one"), self.title("held two"), \
            self.title("critical"), self.title("after")
        self.toggle_dnd(True)
        self.send(held_one)
        self.send(held_two)
        self.settled_absence(held_one, "a banner showed with Do Not Disturb on", "Notifications")
        self.settled_absence(held_two, "a banner showed with Do Not Disturb on", "Notifications")
        # The held notifications are in the date menu, grouped per app: collapsed the newest card shows
        # alone, a press (Enter) expands the group under a Collapse button, Escape collapses it again
        # before the menu closes.
        listed = self.open_list()
        problems = []
        group = group_node(listed["nodes"], app)
        if group is None:
            problems.append(f"no collapsed {app!r} group in the date menu")
        if not has(listed["nodes"], held_two) or has(listed["nodes"], held_one):
            problems.append("the collapsed group does not show only its newest card")
        if has(listed["nodes"], "No Notifications"):
            problems.append("the empty state shows next to notifications")
        self.focus_node(lambda n: n.get("name") == app and (n.get("description") or "").endswith("notifications, collapsed"),
                        [(("shift", "tab"), 12), (("tab",), 80)], "the keyboard never reached the collapsed group")
        self.qmp.keys("ret")
        expanded = self.see(lambda n: has(n, "Collapse") and has(n, held_one) and has(n, held_two),
                            "Enter did not expand the group")
        self.qmp.keys("esc")
        collapsed = self.see(lambda n: not has(n, "Collapse") and has(n, "Previous month"),
                             "Escape did not collapse the group inside the open date menu")
        if has(collapsed["nodes"], held_one):
            problems.append("the older card still shows after collapsing")
        self.save("dnd-list.json", {"collapsed": listed["nodes"], "expanded": expanded["nodes"]})
        self.focus_node(lambda n: n.get("name") == "Clear all notifications",
                        [(("shift", "tab"), 12), (("tab",), 80)], "the keyboard never reached Clear")
        self.qmp.keys("ret")
        self.see(lambda n: has(n, "No Notifications"), "Clear did not empty the list")
        self.qmp.keys("esc")
        self.see(lambda n: not has(n, "Previous month"), "Escape did not close the date menu")
        # Critical notifications are not held.
        self.send(critical, "critical")
        self.see(lambda n: has(n, critical), "Do Not Disturb held a critical banner", "Notifications")
        self.qmp.keys("meta_l", "n")
        self.see(lambda n: focused_node(n, lambda x: x.get("name") == critical),
                 "Super+N did not focus the critical banner", "Notifications")
        self.qmp.keys("delete")
        self.see(lambda n: not has(n, critical), "Delete did not close the critical banner", "Notifications")
        # And off again: banners come back.
        self.toggle_dnd(False)
        self.send(after)
        self.see(lambda n: has(n, after), "no banner after turning Do Not Disturb off", "Notifications")
        self.qmp.keys("meta_l", "n")
        self.see(lambda n: focused_node(n, lambda x: x.get("name") == after), "Super+N did not focus the banner",
                 "Notifications")
        self.qmp.keys("delete")
        self.see(lambda n: not has(n, after), "Delete did not close the banner", "Notifications")
        if problems:
            raise GateError("; ".join(problems))
        return ("Do Not Disturb from quick settings (tile on, show-banners false) holds two notify-send banners back "
                "but lists them in the date menu as one collapsed per-app group that expands, collapses and clears; "
                "a critical one still banners; off restores banners (shell-gates/dnd-list.json)")

    # ---- V-CAPTIVE-PORTAL -------------------------------------------------
    def captive_portal(self):
        self.idle_desktop()
        if self.banners_state() != "true":
            raise GateError("show-banners is off before the gate starts")
        output = primary_output(self.state()["scene"])
        if portal_window(self.state()["scene"]) is not None:
            raise GateError(f"{PORTAL_APP_ID} window already open before the gate")
        self.move(WIDTH // 2, HEIGHT // 2)
        try:
            started = self.guest("gates-portal", "start", self.key, timeout=40)
            shown = self.see(
                lambda n: has(n, "Sign in to Network", "Notifications"),
                "NetworkManager reached PORTAL, but the shell never posted 'Sign in to Network'",
                "Notifications",
                timeout=20,
                interval=0.15,
            )
            banner = layer_rect(shown["scene"], "tuna-shell-banners")
            problems = banner_problems(banner, output)
            # The banner itself, not its title: they share the name, and while the
            # banner slides in the title, read later, can stick out of it by a pixel.
            point = node_point(shown["nodes"], "Sign in to Network", shown["scene"], "Notifications",
                               roles=("alert",))
            self.qmp.click(*point)
            self.see(
                lambda n: not has(n, "Sign in to Network", "Notifications"),
                "activating 'Sign in to Network' did not dismiss its banner",
                "Notifications",
                timeout=10,
            )
            opened = self.wait(
                lambda v: portal_window(v["scene"]) is not None,
                25,
                f"activating 'Sign in to Network' did not open {PORTAL_APP_ID}",
            )
            window = portal_window(opened["scene"])
            status = self.guest("gates-portal", "status", self.key, timeout=20)
            deadline = time.monotonic() + 20
            while not portal_requests_ok(status.get("requests") or [])[1] and time.monotonic() < deadline:
                time.sleep(0.3)
                status = self.guest("gates-portal", "status", self.key, timeout=20)
            self.frame("captive-portal")
            online = self.guest("gates-portal", "online", self.key, timeout=30)
            self.wait(
                lambda v: portal_window(v["scene"]) is None,
                20,
                f"returning to FULL connectivity did not close {PORTAL_APP_ID}",
            )
            self.save("captive-portal.json", {
                "started": started,
                "banner": banner,
                "window": window,
                "status": status,
                "online": online,
            })
            problems += captive_portal_problems(started, shown, window, status.get("requests"), online, output)
            if problems:
                raise GateError("; ".join(problems))
            return (
                f"NetworkManager pointed at the local redirecting HTTP server reached PORTAL (2) on "
                f"{started.get('connection_id')!r}, the shell posted 'Sign in to Network', clicking it opened "
                f"{PORTAL_APP_ID} at {window['rect']} and loaded the redirected /portal page, and FULL (4) "
                "closed it (shell-gates/captive-portal.json, captive-portal.png)"
            )
        finally:
            self.guest("gates-portal", "stop", self.key, timeout=40)

    # ---- V-SOUND-FEEDBACK -------------------------------------------------
    def sound_feedback(self):
        self.idle_desktop()
        evidence = {"attempts": []}

        def play(module, backend):
            # The probe ends itself within 100 s: a host timeout would cost
            # the gates after this one their guest agent.
            case = self.guest("gates-sound", "play", self.key, module, backend, timeout=150)
            evidence["attempts"].append(case)
            return case
        try:
            identity = evidence["identity"] = self.guest("gates-sound", "identity", self.key, timeout=60)
            problems = sound_identity_problems(identity)
            if problems:
                raise GateError("; ".join(problems))
            positive = play("present", "wayland")
            # A loaded module that stays silent on GTK's native backend may
            # still answer an X11 client; both cases then use Xwayland.
            if positive["shown"] and positive["module_maps"] and not sound_audible(positive):
                positive = play("present", "x11")
            control = play("absent", positive["backend"])
            problems = sound_feedback_problems(identity, positive, control)
            if problems:
                raise GateError("; ".join(problems))
            return (f"libcanberra {identity['packages']['libcanberra']}'s GTK3 module ({identity['module']['path']}, "
                    f"sha256 {identity['module']['sha256']}) played a message dialog's sound on {positive['sink']} "
                    f"({positive['backend']} client): monitor peak {positive['pcm']['peak']}, "
                    f"RMS {positive['pcm']['rms']}; with the module masked the dialog showed and the peak was "
                    f"{control['pcm']['peak']} (shell-gates/sound-feedback.json)")
        finally:
            try:
                evidence["stopped"] = self.guest("gates-sound", "stop", self.key, timeout=60)
            finally:
                self.save("sound-feedback.json", evidence)

    # ---- V-SOUND-PROFILE --------------------------------------------------
    def settings_tree(self, timeout=20):
        """Settings' accessibility nodes. Settings has its window before it is on
        the accessibility bus, so a read that finds no root yet is retried for
        `timeout` seconds."""
        deadline = time.monotonic() + timeout
        while True:
            try:
                return self.guest("gates-profile", "tree", self.key, timeout=60)["nodes"]
            except GateError as error:
                if "accessibility root is not unique" not in str(error) or time.monotonic() > deadline:
                    raise
            time.sleep(0.5)

    def choose_configuration(self, card, evidence):
        """Pick another profile in Settings by keys alone; returns it. What the
        list offered and what it did after the choice go into `evidence`."""
        descriptions = {profile["description"] for profile in card["profiles"]}
        deadline = time.monotonic() + 30
        while True:
            nodes = self.settings_tree()
            device = settings_row(nodes, "Output Device")
            labels = labels_under(nodes, device) if device is not None else []
            if any(PROFILE_CARD_LABEL in label for label in labels):
                break
            if time.monotonic() > deadline:
                raise GateError(f"Settings' Output Device never showed the USB card: {labels}")
            time.sleep(0.5)
        if settings_row(nodes, "Configuration") is None:
            raise GateError(f"Settings shows no Configuration row for the card's profiles {sorted(descriptions)}")
        for _ in range(60):
            nodes = self.settings_tree()
            row = settings_row(nodes, "Configuration")
            if row is not None and nodes[row]["focused"]:
                break
            self.qmp.keys("tab")
            time.sleep(0.2)
        else:
            raise GateError("Tab never focused Settings' Configuration row")
        self.qmp.keys("ret")
        deadline = time.monotonic() + 10
        while True:
            items, focused = configuration_items(self.settings_tree(), descriptions)
            if focused is not None:
                break
            if time.monotonic() > deadline:
                raise GateError(f"the Configuration list never opened: {items}")
            time.sleep(0.3)
        choice = evidence["choice"] = {"offered": items, "focused": focused}
        profile = choice["target"] = configuration_target(card, items)
        target = profile["description"]
        reached, visited = self.walk_configuration(target, choice, descriptions)
        if not reached:
            self.attempt(lambda: self.frame("sound-profile-list"))
            # The control comes before the long list: annotations cut a detail at its end.
            raise GateError(f"the arrow keys never focused {target!r}: the last focused item is {visited[-1]!r}; "
                            f"{self.diagnose_profile(evidence, profile)}; visited {visited}")
        self.frame("sound-profile-list")
        self.qmp.keys("ret")
        choice["after_return"] = self.attempt(lambda: self.after_return(target, descriptions))
        return profile

    def walk_configuration(self, target, choice, descriptions):
        """Move the open list's focus to `target` one arrow key at a time, Down
        and then Up. Only the focus read after each key steers, never the
        tree's order. Returns whether the last reading has `target` focused,
        and the names focused, in order. choice["walk"] records each key and
        the focus after it."""
        visited, walk = [choice["focused"]], choice.setdefault("walk", [])
        sent, unanswered = 0, False
        limit = 2 * len(choice["offered"]) + 4

        def read_focus(step):
            """The focused name, or None; a new one is added to `visited`."""
            focused = self.next_focus(visited[-1], descriptions)
            walk.append(f"{step}: {focused or '(no focused item)'}")
            if focused not in (None, visited[-1]):
                visited.append(focused)
            return focused
        if visited[-1] == target:
            return True, visited
        for key in ("down", "up"):
            still = 0
            while still < 2 and sent < limit:  # a second key tells a lost one from the list's end
                self.qmp.keys(key)
                sent, before = sent + 1, visited[-1]
                focused = read_focus(key)
                still = still + 1 if focused in (None, before) else 0
                unanswered = unanswered or still > 0
                # A key that seemed lost may still move the focus on from the target.
                if focused == target and (not unanswered or read_focus("wait") == target):
                    return True, visited
        return False, visited

    def next_focus(self, before, descriptions):
        """The list's focused item once it is no longer `before`, or as it is
        after 2 s. A reading without a focused item is not a move."""
        deadline = time.monotonic() + 2
        while True:
            time.sleep(0.2)
            _, focused = configuration_items(self.settings_tree(), descriptions)
            if focused not in (None, before) or time.monotonic() > deadline:
                return focused

    @staticmethod
    def attempt(step):
        """A diagnostic step's answer or its error: it never fails the gate."""
        try:
            value = step()
            return value if isinstance(value, dict) else {"error": f"malformed answer {value!r}"[:200]}
        except Exception as error:  # noqa: BLE001 - only the evidence depends on it
            return {"error": f"{type(error).__name__}: {error}"[:200]}

    def after_return(self, target, descriptions):
        """The row once the list has closed on the choice, or as it is after 5 s."""
        deadline = time.monotonic() + 5
        while True:
            state = configuration_state(self.settings_tree(), descriptions)
            if state == {"closed": True, "row": target} or time.monotonic() > deadline:
                break
            time.sleep(0.3)
        self.attempt(lambda: self.frame("sound-profile-chosen"))
        return state

    def diagnose_profile(self, evidence, target):
        """Why the profile did not change, in one sentence, also when Return
        was never pressed (no "after_return"). The control comes
        last, after the logs, and never sets evidence["chosen"]."""
        diagnosis = evidence["diagnosis"] = {}
        for name, args in (("settings_log", ("settings-log", self.key)), ("journal", ("journal", self.key)),
                           ("control", ("control", self.key, target["name"]))):
            diagnosis[name] = self.attempt(lambda args=args: self.guest("gates-profile", *args, timeout=60))
        return profile_conclusion(evidence["choice"].get("after_return"), diagnosis["control"], target)

    def shell_outputs_follow(self, before, now):
        """The quick-settings output menu, opened by keys, against PipeWire."""
        self.qmp.keys("meta_l", "s")
        try:
            self.see(lambda n: has(n, SOUND_MENU_BUTTON), "quick settings showed no sound output menu button")
            self.focus_node(lambda n: n.get("name") == SOUND_MENU_BUTTON, [(("tab",), 40), (("shift", "tab"), 40)],
                            "the keyboard never reached the sound output menu button")
            self.qmp.keys("ret")
            self.see(lambda n: not shell_output_problems(n, before, now),
                     f"the shell's output list did not follow the profile to {now}")
            self.frame("sound-profile-shell")
        finally:
            self.close_quick_settings(SOUND_MENU_BUTTON)

    def close_quick_settings(self, control):
        for _ in range(3):  # an open menu, then quick settings
            if not has(self.dump()["nodes"], control):
                break
            self.qmp.keys("esc")
            time.sleep(0.6)

    def open_sound_settings(self):
        self.guest("gates-profile", "settings", self.key, timeout=60)
        self.settings_focused()

    def settings_focused(self, toplevel=None):
        self.wait(lambda v: focused_settings_window(v["scene"], toplevel), 30, "Settings never took the focus")

    def sound_profile(self):
        self.idle_desktop()
        evidence, plugged = {}, False
        try:
            evidence["before"] = self.guest("gates-profile", "read", self.key, timeout=60)
            if evidence["before"]["card"] is not None:
                raise GateError("a USB sound card is already present")
            self.qmp.cmd("device_add", **PROFILE_CARD)
            plugged = True
            start = evidence["start"] = self.guest("gates-profile", "attach", self.key, timeout=90)
            self.open_sound_settings()
            target = self.choose_configuration(start["card"], evidence)
            deadline = time.monotonic() + 20
            while True:
                now = evidence["changed"] = self.guest("gates-profile", "read", self.key, timeout=60)
                problems = profile_problems(start, now, target["description"])
                if not problems:
                    break
                if time.monotonic() > deadline:
                    if ((now["card"] or {}).get("active") or {}).get("name") != target["name"]:
                        # First, because annotations cut a long detail at its end.
                        problems.insert(0, self.diagnose_profile(evidence, target))
                    raise GateError("; ".join(problems))
                time.sleep(0.5)
            # What V-SOUND-PROFILE-RESTART expects after the reboot.
            evidence["chosen"] = now["card"]["active"]["name"]
            self.shell_outputs_follow(start["outputs"], now["outputs"])
            return (f"stock Settings' Configuration row moved {now['card']['name']} from "
                    f"{start['card']['active']['name']} to {evidence['chosen']}; the default output is now "
                    f"{now['default']}, and the shell's output list shows {now['outputs']} "
                    "(shell-gates/sound-profile.json)")
        finally:
            try:
                if plugged:
                    self.qmp.cmd("device_del", id=PROFILE_CARD["id"])
                evidence["released"] = self.guest("gates-profile", "release", self.key, timeout=60)
            finally:
                self.save("sound-profile.json", bounded_profile_evidence(evidence))

    # ---- V-SOUND-BALANCE --------------------------------------------------
    def balance(self, action):
        return self.guest("gates-balance", action, self.key, timeout=60)

    def balance_when(self, problems_of, timeout):
        """The first reading without problems, or a failure naming them."""
        deadline = time.monotonic() + timeout
        while True:
            now = self.balance("read")
            problems = problems_of(now)
            if not problems:
                return now
            if time.monotonic() > deadline:
                raise GateError("; ".join(problems))
            time.sleep(0.5)

    def set_settings_balance(self):
        """Move stock Settings' Balance slider off centre by keys alone."""
        for _ in range(60):
            if any(n["role"] == "slider" and n["name"] == "Balance" and n["focused"] for n in self.settings_tree()):
                break
            self.qmp.keys("tab")
            time.sleep(0.2)
        else:
            raise GateError("Tab never focused Settings' Balance slider")
        for _ in range(40):
            self.qmp.keys("right")
            time.sleep(0.5)
            now = self.balance("read")
            if not balance_sink_problems(now) and unbalanced(now):
                break
        else:
            raise GateError(f"Settings' Balance slider never unbalanced the card's Route: {now['route']}")
        self.frame("sound-balance-settings")

    def sound_balance(self):
        evidence = {}
        try:
            return self.balance_kept(evidence)
        except Exception as error:
            evidence["failure"] = f"{type(error).__name__}: {error}"  # even if the cleanup fails too
            raise
        finally:
            try:
                self.close_quick_settings(VOLUME_SLIDER)
            finally:
                try:
                    evidence["released"] = self.balance("release")
                finally:
                    self.save("sound-balance.json", evidence)

    def balance_kept(self, evidence):
        self.idle_desktop()
        evidence["initial"] = self.balance_when(balance_sink_problems, 15)
        evidence["start"] = self.balance("start")
        self.open_sound_settings()
        self.set_settings_balance()
        evidence["settings_closed"] = self.balance("close")
        self.wait(lambda v: not any(w.get("app_id") == SETTINGS_APP_ID for w in v["scene"]["windows"]), 15,
                  "Settings' window stayed after it exited")
        before = evidence["balanced"] = self.balance("read")
        if balance_sink_problems(before) or not unbalanced(before):
            raise GateError(f"the balance set in Settings did not stay: {before['route']}")

        def volume(node):
            return node.get("role") == "slider" and node.get("name") == VOLUME_SLIDER
        self.qmp.keys("meta_l", "s")
        self.see(lambda n: any(map(volume, n)), "quick settings showed no volume slider")
        self.focus_node(volume, [(("tab",), 40), (("shift", "tab"), 40)],
                        "the keyboard never reached the shell's volume slider")
        for _ in range(SHELL_STEPS):
            self.qmp.keys("left")
            time.sleep(0.2)
        evidence["moved"] = self.balance_when(lambda now: balance_problems(before, now), 15)
        self.frame("sound-balance-shell")
        self.close_quick_settings(VOLUME_SLIDER)
        # Again once the last key's write has landed.
        after = evidence["final"] = self.balance("read")
        problems = balance_problems(before, after)
        if problems:
            raise GateError("; ".join(problems))
        return (f"with the balance set by keys in stock Settings, the shell's volume slider moved "
                f"{after['sink']['defaults'][0]}'s Route {after['route']['index']} from "
                f"{before['route']['volumes']} to {after['route']['volumes']}: the ratio held within "
                f"{SHARE_TOLERANCE} and the sink node agrees (shell-gates/sound-balance.json)")

    # ---- V-SETTINGS-NETWORK -----------------------------------------------
    def network(self, action):
        return self.guest("gates-network", action, self.key, timeout=60)

    def network_when(self, start, up, timeout, states):
        """The first reading with the device up (or down), or a failure naming
        what differs. Each NetworkManager state seen goes into `states` once."""
        deadline = time.monotonic() + timeout
        while True:
            now = self.network("read")
            if now["state"] not in states:
                states.append(now["state"])
            problems = network_problems(start, now, up)
            if not problems:
                return now
            if time.monotonic() > deadline:
                raise GateError("; ".join(problems))
            time.sleep(0.5)

    def network_follows(self, evidence, up, timeout):
        """network_when after a click on the switch. A failure starts with
        why, and leaves its diagnosis in the evidence while Settings is open."""
        states = []
        try:
            return self.network_when(evidence["start"], up, timeout, states)
        except GateError as error:
            def conclude():
                diagnosis = self.diagnose_network(evidence, wanted="on" if up else "off", states=states)
                return {"is": network_conclusion({**diagnosis, "pressed": evidence["presses"][-1]["after"]}, up)}
            fact = self.attempt(conclude).get("is")
            raise GateError(f"{fact}; {error}" if fact else str(error)) from error

    def diagnose_network(self, evidence, **known):
        """What the lane and the guest can tell of a failed step, into the evidence."""
        diagnosis = evidence["diagnosis"] = known
        diagnosis["switch"] = self.attempt(lambda: self.wired_switch_state(self.settings_tree()))
        diagnosis["reading"] = self.attempt(lambda: self.network("read"))
        self.attempt(lambda: self.frame("settings-network-failed"))
        for name, action in (("settings_log", "settings-log"), ("journal", "journal"), ("session", "session")):
            diagnosis[name] = self.attempt(lambda action=action: self.network(action))
        # Now too, in case the release never returns.
        self.attempt(lambda: self.save("settings-network.json", cut_logs(evidence, NETWORK_EVIDENCE_BYTES)))
        return diagnosis

    @staticmethod
    def wired_switch_state(nodes):
        """The Wired switch, `checked` None without one, and the focused node."""
        switch = wired_switch(nodes) or {"checked": None, "name": None, "focused": False}
        focus = next((f"{node['role']} {node['name'][:80]!r}" for node in nodes if node["focused"]), None)
        return {"checked": switch["checked"], "name": switch["name"], "focused": switch["focused"], "focus": focus}

    def shell_wired(self, want, frame=None):
        """Quick settings, opened by keys, shows the Wired tile on (or off)."""
        self.qmp.keys("meta_l", "s")
        try:
            self.see(lambda n: wired_tile(n) is not None, "quick settings showed no Wired tile")
            self.see(lambda n: wired_tile(n) is want,
                     f"the shell's Wired tile did not turn {'on' if want else 'off'} with the device")
            if frame:
                self.frame(frame)
        finally:
            self.close_quick_settings(WIRED)

    def click_wired_switch(self, evidence, reads):
        """Click Settings' Wired switch with the pointer, once it `reads` on or
        off and two reads in a row have it at the same place. Not by keys: in
        ci run 51577526825 AT-SPI had the switch focused, yet Space left it on
        and Settings' search took the focus. The evidence keeps where each
        click went, and the switch as it was before it and right after it."""
        self.settings_focused()
        deadline, extents = time.monotonic() + 20, None
        while True:
            nodes, before = self.settings_tree(), extents
            switch = wired_switch(nodes)
            extents = switch["extents"] if switch is not None and switch["checked"] is reads else None
            if extents is not None and extents == before:
                break
            if time.monotonic() > deadline:
                raise GateError("Settings' Network panel has no switch in its Wired group" if switch is None else
                                f"Settings' Wired switch never settled {'on' if reads else 'off'}")
            time.sleep(0.5)
        scene = self.state()["scene"]
        window = window_of(scene, scene["focused"])
        if window is None or window.get("app_id") != SETTINGS_APP_ID:
            raise GateError("Settings lost the focus before the click on its Wired switch")
        point = widget_point(window["rect"], extents)
        press = {"wanted": "off" if reads else "on", "point": list(point), "window": window["rect"],
                 "extents": extents, "before": self.wired_switch_state(nodes)}
        evidence.setdefault("presses", []).append(press)
        self.qmp.click(*point)
        press["after"] = self.attempt(lambda: self.wired_switch_state(self.settings_tree()))

    def settings_network(self):
        evidence = {}
        try:
            return self.network_followed(evidence)
        except Exception as error:
            evidence["failure"] = f"{type(error).__name__}: {error}"  # even if the cleanup fails too
            if "start" in evidence and "diagnosis" not in evidence:  # a step other than network_follows
                self.attempt(lambda: self.diagnose_network(evidence))
            raise
        finally:
            try:
                self.close_quick_settings(WIRED)
            finally:
                try:
                    evidence["released"] = self.network("release")
                    restored = evidence["released"]["restored"]
                    problems = network_problems(evidence["start"], restored, True) if restored else []
                    if problems:
                        raise GateError("the saved connection was not restored: " + "; ".join(problems))
                finally:
                    self.save("settings-network.json", cut_logs(evidence, NETWORK_EVIDENCE_BYTES))

    def network_followed(self, evidence):
        def step(name):
            evidence["step"] = name  # the last one reached stays in the evidence
        step("start")
        self.idle_desktop()
        start = evidence["start"] = self.network("start")
        problems = network_problems(start, start, True)
        if problems:
            raise GateError("; ".join(problems))
        step("the shell's tile is on")
        self.shell_wired(True)
        step("open Settings")
        self.network("settings")
        step("click the switch off")
        self.click_wired_switch(evidence, True)
        step("NetworkManager follows off")
        evidence["off"] = self.network_follows(evidence, False, 20)
        step("the shell's tile follows off")
        self.shell_wired(False, "settings-network-off")
        step("click the switch on")
        self.click_wired_switch(evidence, False)
        step("NetworkManager follows on")
        evidence["on"] = self.network_follows(evidence, True, 45)  # DHCP included
        step("the shell's tile follows on")
        self.shell_wired(True, "settings-network-on")
        return (f"the Wired switch of stock Settings' Network panel, clicked with the pointer, took "
                f"{start['interface']} down and up again on {start['connection']['id']!r} in NetworkManager, and the "
                "shell's Wired tile went off and on with it (shell-gates/settings-network.json)")

    # ---- V-SETTINGS-USERS -------------------------------------------------
    def users(self, action):
        return self.guest("gates-users", action, self.key, timeout=60)

    def click_name_entry(self, evidence):
        """Click the Name row's entry with the pointer, once two reads in a row
        have it at the same place, and require it to take the keyboard focus."""
        self.settings_focused()
        deadline, extents = time.monotonic() + 20, None
        while True:
            entry, before = name_entry(self.settings_tree()), extents
            extents = entry["extents"] if entry else None
            if extents is not None and extents == before:
                break
            if time.monotonic() > deadline:
                raise GateError("Settings' Users panel has no Name entry" if entry is None else
                                "Settings' Name entry never settled")
            time.sleep(0.5)
        scene = self.state()["scene"]
        window = window_of(scene, scene["focused"])
        if window is None or window.get("app_id") != SETTINGS_APP_ID:
            raise GateError("Settings lost the focus before the click on its Name row")
        point = widget_point(window["rect"], extents)
        evidence["press"] = {"point": list(point), "window": window["rect"], "extents": extents}
        self.qmp.click(*point)
        deadline = time.monotonic() + 10
        while not (name_entry(self.settings_tree()) or {}).get("focused"):
            if time.monotonic() > deadline:
                raise GateError("Settings' Name row did not take the keyboard focus after a click, "
                                "so it was not edited")
            time.sleep(0.5)

    def type_name(self, name):
        self.qmp.keys("ctrl", "a")
        for char in name:
            if char == " ":
                self.qmp.keys("spc")
            elif char.isupper():
                self.qmp.keys("shift", char.lower())
            else:
                self.qmp.keys(char)
        self.qmp.keys("ret")

    def await_new_name(self, evidence):
        deadline = time.monotonic() + 15
        while True:
            now = self.users("read")
            if now["real_name"] == NEW_NAME:
                return now
            authentication = has(self.dump()["nodes"], AUTHENTICATION)
            if authentication or time.monotonic() > deadline:
                break
            time.sleep(0.5)
        diagnosis = evidence["diagnosis"] = {"authentication": authentication, "reading": now}
        self.attempt(lambda: self.frame("settings-users-failed"))
        for name, action in (("journal", "journal"), ("settings_log", "settings-log")):
            diagnosis[name] = self.attempt(lambda action=action: self.users(action))
        raise GateError(users_conclusion(diagnosis))

    def cancel_end_session(self):
        """Escape, which cancels the end-session dialog, until none shows: it
        must never count down to a Log Out."""
        for _ in range(5):
            self.qmp.keys("esc")
            time.sleep(0.5)
            if not any(END_SESSION_TEXT in node["name"] for node in self.dump()["nodes"]):
                return
        raise GateError("the Log Out dialog is still counting down")

    def log_out_dialog_names(self, evidence, name):
        """Open the shell's Log Out dialog from its power menu by keys, require
        it to name the user `name`, and cancel it."""
        self.qmp.keys("meta_l", "s")
        self.see(lambda n: has(n, POWER_BUTTON, "Top Bar"), "Super+S did not show quick settings")
        self.focus_node(lambda n: n.get("name") == POWER_BUTTON, [(("tab",), 40)],
                        "Tab never focused the Power Off Menu button")
        self.qmp.keys("ret")
        self.see(lambda n: has(n, LOG_OUT_ROW, "Top Bar"), "Power Off Menu did not open")
        self.focus_node(lambda n: n.get("name") == LOG_OUT_ROW, [(("tab",), 40)], "Tab never focused Log Out\u2026")
        titles = []

        def named(nodes):
            titles[:] = [node["name"] for node in nodes if node["name"].startswith("Log Out ")]
            return f"Log Out {name}" in titles
        try:
            self.qmp.keys("ret")
            try:
                self.see(named, "", timeout=15)
            except GateError as error:
                raise GateError(f"the shell's Log Out dialog did not name {name!r}; it shows {titles}") from error
            evidence["dialog"] = f"Log Out {name}"
            self.frame("settings-users-log-out")
        finally:
            self.cancel_end_session()

    def settings_users(self):
        evidence = {}
        try:
            return self.user_renamed(evidence)
        except Exception as error:
            evidence["failure"] = f"{type(error).__name__}: {error}"  # even if the cleanup fails too
            if "diagnosis" not in evidence:
                self.attempt(lambda: self.frame("settings-users-failed"))
            raise
        finally:
            try:
                self.cancel_authentication()
                self.close_quick_settings(POWER_BUTTON)
            finally:
                try:
                    evidence["released"] = self.users("release")
                    restored = evidence["released"]["restored"]
                    if restored and restored["real_name"] != evidence["start"]["real_name"]:
                        raise GateError(f"the original name was not restored: AccountsService RealName is "
                                        f"{restored['real_name']!r}")
                finally:
                    self.save("settings-users.json", cut_logs(evidence, USERS_EVIDENCE_BYTES))

    def user_renamed(self, evidence):
        self.idle_desktop()
        start = evidence["start"] = self.users("start")
        if start["real_name"] == NEW_NAME:
            raise GateError(f"the user is already called {NEW_NAME!r}")
        self.users("settings")
        self.click_name_entry(evidence)
        self.type_name(NEW_NAME)
        evidence["renamed"] = self.await_new_name(evidence)
        self.log_out_dialog_names(evidence, NEW_NAME)
        return (f"the Name row of stock Settings' Users panel, edited by pointer and keys without unlocking, set "
                f"{start['user_name']}'s AccountsService RealName to {NEW_NAME!r}, and the shell's Log Out dialog "
                "named the user by it; the dialog was cancelled (shell-gates/settings-users.json)")

    def cancel_authentication(self):
        for _ in range(3):  # a polkit prompt would hold the keyboard from every later gate
            if not has(self.dump()["nodes"], AUTHENTICATION):
                break
            self.qmp.keys("esc")
            time.sleep(0.6)

    # ---- V-SETTINGS-REGION and V-SETTINGS-PRINTER-ADD ---------------------
    def settled_settings_node(self, role, name, timeout=20, toplevel=None):
        """Settings' `role` called `name`, once two reads in a row have it at the same place."""
        deadline, extents = time.monotonic() + timeout, None
        while True:
            nodes = self.settings_tree()
            if toplevel:
                nodes = [n for n in nodes if n.get("toplevel") == toplevel]
            found, before = named_node(nodes, role, name), extents
            extents = found["extents"] if found else None
            if extents is not None and extents == before:
                return found
            if time.monotonic() > deadline:
                raise GateError(f"Settings never showed a settled {role} {name!r}")
            time.sleep(0.5)

    def click_settings(self, role, name, toplevel=None):
        self.settings_focused(toplevel)
        self.click_extents(self.settled_settings_node(role, name, toplevel=toplevel)["extents"], name or role,
                           toplevel=toplevel)

    def click_extents(self, extents, name, toplevel=None):
        """Click the middle of `extents` in Settings' focused window."""
        window = focused_settings_window(self.state()["scene"], toplevel)
        if window is None:
            raise GateError(f"Settings lost the focus before the click on {name!r}")
        self.qmp.click(*widget_point(window["rect"], extents))

    def settings_until(self, predicate, message, timeout=15):
        deadline = time.monotonic() + timeout
        while True:
            nodes = self.settings_tree()
            if predicate(nodes):
                return nodes
            if time.monotonic() > deadline:
                raise GateError(message)
            time.sleep(0.5)

    def dump_panel(self, report, evidence):
        """Settings' and the shell's accessibility trees as they are, for names not yet recorded."""
        trees = {"settings": self.attempt(lambda: {"nodes": self.settings_tree()}),
                 "shell": self.attempt(self.dump)}
        lines = [f"{n['role']} {n['name']}" for n in trees["settings"].get("nodes", []) if n["name"]]
        evidence.setdefault("diagnosis", {})["tree"] = {"lines": lines}
        self.attempt(lambda: self.save(f"{report}-tree.json", trees))
        self.attempt(lambda: self.frame(f"{report}-failed"))

    def panel_gate(self, report, body, release):
        """`body(evidence)`, with both trees dumped on a failure; then any
        polkit prompt is cancelled and `release(evidence)` cleans up."""
        evidence = {}
        try:
            return body(evidence)
        except Exception as error:
            evidence["failure"] = f"{type(error).__name__}: {error}"  # even if the cleanup fails too
            self.dump_panel(report, evidence)
            raise
        finally:
            try:
                self.cancel_authentication()
            finally:
                try:
                    release(evidence)
                finally:
                    self.save(f"{report}.json", cut_logs(evidence, PANEL_EVIDENCE_BYTES))

    def region(self, action):
        return self.guest("gates-region", action, self.key, timeout=60)

    def settings_region(self):
        def release(evidence):
            evidence["released"] = self.region("release")
            restored = evidence["released"]["restored"]
            if restored and restored["region"] != evidence["start"]["region"]:
                raise GateError(f"the original format was not restored: region is {restored['region']!r}")
        return self.panel_gate("settings-region", self.format_chosen, release)

    def format_chosen(self, evidence):
        self.idle_desktop()
        start = evidence["start"] = self.region("start")
        if start["region"] == FORMAT_REGION:
            raise GateError(f"the region is already {FORMAT_REGION}")
        self.region("settings")
        # The probe saw one click on this row change nothing, so it is retried.
        for click in range(1, FORMAT_CLICKS + 1):
            self.click_settings("button", "Formats")
            evidence["formats_clicks"] = click
            try:
                self.settings_until(lambda n: named_node(n, "dialog", "Formats"), "", timeout=8)
                break
            except GateError as error:
                if click == FORMAT_CLICKS:
                    raise GateError(f"the Formats chooser never opened after {click} clicks") from error
        self.click_settings("label", FORMAT_LABEL)
        self.click_settings("button", "Select")
        self.settings_until(lambda n: not named_node(n, "dialog", "Formats"), "Select left the Formats chooser open")
        deadline = time.monotonic() + 15
        while True:
            now = evidence["chosen"] = self.region("read")
            if now["region"] == FORMAT_REGION:
                break
            if time.monotonic() > deadline:
                raise GateError(f"org.gnome.system.locale region stayed {now['region']!r}, not {FORMAT_REGION!r}")
            time.sleep(0.5)
        nodes = self.settings_tree()
        row = named_node(nodes, "button", "Formats")
        evidence["page"] = labels_under(nodes, nodes.index(row)) if row else []
        self.frame("settings-region")
        return (f"{FORMAT_LABEL!r} picked in stock Settings' Formats chooser set org.gnome.system.locale region to "
                f"{FORMAT_REGION} (from {start['region']!r}), and it was restored. App-owned: the page applies it "
                "at the next login and the shell does not read it (shell-gates/settings-region.json)")

    def printers(self, action):
        return self.guest("gates-printers", action, self.key, timeout=60)

    def settings_printer_add(self):
        def release(evidence):
            evidence["released"] = self.printers("release")
            if evidence["released"]["queues_left"]:
                raise GateError(f"the queue was not removed: {evidence['released']['queues_left']}")
        return self.panel_gate("settings-printer-add", self.printer_added, release)

    def authenticate(self, prompt):
        """The shell's polkit dialog, raised by `prompt`, answered with the password."""
        self.see(lambda n: has(n, AUTHENTICATION), f"{prompt}: the shell showed no {AUTHENTICATION} dialog")
        self.frame("settings-printer-add-polkit")
        self.see(lambda n: has(n, "Password"), "the polkit dialog showed no Password entry")
        time.sleep(1.0)  # the entry takes keys once polkit's helper has asked
        self.type_name(ADMIN_PASSWORD)
        self.see(lambda n: not has(n, AUTHENTICATION), "the polkit dialog stayed up after the password")

    def find_printer(self, address):
        """Give the Add Printer dialog a print server's address and add the
        one queue it then lists."""
        self.settings_until(lambda n: any(node.get("toplevel") == ADD_DIALOG for node in n),
                            "Add Printer opened no dialog")
        page = self.settled_settings_node("grouping", NO_PRINTERS, toplevel=ADD_DIALOG)["extents"]
        self.click_settings("entry", "", toplevel=ADD_DIALOG)
        for char in address:  # no Return: the entry searches as it changes
            self.qmp.keys(*QMP_KEYS.get(char, (char,)))
        self.settings_until(lambda n: not any(node["name"] in (NO_PRINTERS, SEARCHING) for node in n),
                            f"the Add Printer dialog showed no printer at {address}", timeout=30)
        time.sleep(2.0)  # the other searches of that address may still add rows
        x, y, width, _ = page
        self.click_extents([x, y, width, 2 * FIRST_ROW_Y], "the first printer", toplevel=ADD_DIALOG)
        self.frame("settings-printer-add-found")
        self.click_settings("button", "Add", toplevel=ADD_DIALOG)

    def await_queue(self, evidence):
        """CUPS' new queue, by name; polkit may ask once more on the way."""
        deadline, asked = time.monotonic() + 30, False
        while True:
            queues = evidence["added"] = self.printers("queue")["queues"]
            if queues:
                return next(iter(queues))
            if not asked and has(self.dump()["nodes"], AUTHENTICATION):
                asked = evidence["asked_again"] = True
                self.authenticate("Add")
            if time.monotonic() > deadline:
                raise GateError("Settings' Add Printer dialog added it, but CUPS has no queue for it")
            time.sleep(0.5)

    def printer_added(self, evidence):
        self.idle_desktop()
        address = self.printers("start")["address"]
        try:
            self.printers("settings")
            self.click_settings("button", UNLOCK_BUTTON)
            self.authenticate("Unlock")
            self.settings_until(lambda n: not named_node(n, "button", UNLOCK_BUTTON),
                                "Settings stayed locked after the authentication")
            evidence["unlocked"] = True
            self.click_settings("button", ADD_PRINTER_BUTTON)
            self.find_printer(address)
            queue = self.await_queue(evidence)
            self.qmp.keys("meta_l", "s")
            try:
                self.see(lambda n: has(n, queue), f"the shell's Printers tile never named {queue}")
                self.frame("settings-printer-add-shell")
            finally:
                self.close_quick_settings("Do Not Disturb")
        except GateError:
            evidence["journal"] = self.attempt(lambda: self.printers("journal"))
            raise
        return (f"stock Settings' Add Printer dialog, unlocked through the shell's polkit dialog, added the queue "
                f"{queue} from a print server on the guest's loopback; CUPS had it, the shell's Printers tile named "
                "it, and it was removed (shell-gates/settings-printer-add.json)")

    # ---- V-SETTINGS-UPDATES and V-SETTINGS-SHARING -----------------------
    def updates(self, action):
        return self.guest("gates-updates", action, self.key, timeout=60)

    def sharing(self, action):
        return self.guest("gates-sharing", action, self.key, timeout=60)

    def settled_settings_tree(self, predicate, message, timeout=20):
        """Settings' accessibility tree once `predicate` holds and two reads in
        a row match, reusing settings_tree()'s late-bus retry."""
        deadline, before = time.monotonic() + timeout, None
        while True:
            nodes = self.settings_tree()
            matched = predicate(nodes)
            if matched and nodes == before:
                return nodes
            before = nodes if matched else None
            if time.monotonic() > deadline:
                raise GateError(message)
            time.sleep(0.5)

    def settled_or_current_settings_tree(self, predicate, message, timeout=20):
        """Return settled Settings nodes, or `(current_nodes, message)` if the
        predicate never settled before `timeout` so callers can diagnose."""
        try:
            return self.settled_settings_tree(predicate, message, timeout=timeout), None
        except GateError as error:
            if str(error) != message:
                raise
            return self.settings_tree(), str(error)

    def settings_updates(self):
        def release(evidence):
            evidence["released"] = self.updates("release")
        return self.panel_gate("settings-updates", self.updates_absent, release)

    def updates_absent(self, evidence):
        evidence["disposition"] = "app-owned: no setting to change on this image"
        self.idle_desktop()
        self.updates("settings")
        self.settings_focused()
        nodes = self.settled_settings_tree(
            lambda n: has(n, "About") and has(n, "Users"),
            "Settings never showed a settled System panel",
        )
        evidence["system_rows"] = [
            n["name"] for n in nodes if n.get("name") and n.get("role") in ("button", "list item")
        ]
        buses = evidence["buses"] = self.updates("read")
        problems = []
        if has(nodes, "Software Updates"):
            problems.append("Settings' System panel showed a Software Updates row")
        for bus_name in ("system", "session"):
            bus = buses.get(bus_name)
            if (not isinstance(bus, dict) or not isinstance(bus.get("owners"), dict)
                    or not isinstance(bus.get("activatable"), list)):
                problems.append(f"the {bus_name} bus reading is missing owners or activatable names")
                continue
            owners, activatable = bus["owners"], set(bus["activatable"])
            for service in UPDATES_SERVICES:
                if service not in owners:
                    problems.append(f"the {bus_name} bus reading omitted {service}")
                elif owners[service] is not None:
                    problems.append(f"{service} is owned on the {bus_name} bus ({owners[service]})")
                if service in activatable:
                    problems.append(f"{service} is activatable on the {bus_name} bus")
        if problems:
            raise GateError("; ".join(problems))
        self.frame("settings-updates")
        return ("stock Settings opened on system with no Software Updates row, and neither "
                f"{UPDATES_SERVICES[0]} nor {UPDATES_SERVICES[1]} is owned or activatable on the system or "
                "session bus; app-owned with no setting to change on this image (shell-gates/settings-updates.json)")

    def settings_sharing(self):
        def release(evidence):
            evidence["released"] = self.sharing("release")
        return self.panel_gate("settings-sharing", self.sharing_hidden, release)

    def sharing_hidden(self, evidence):
        evidence["disposition"] = "app-owned: no setting to change on this image"
        self.idle_desktop()
        prereqs = evidence["prerequisites"] = self.sharing("read")
        problems = []
        if prereqs.get("file_sharing_schema") is not False:
            problems.append(f"gsettings list-schemas includes {FILE_SHARING_SCHEMA}"
                            if prereqs.get("file_sharing_schema") else "gsettings list-schemas check was missing")
        if prereqs.get("rygel_found") is not False:
            problems.append(f"command -v rygel succeeded ({prereqs.get('rygel_path')})"
                            if prereqs.get("rygel_found") else "command -v rygel check was missing")
        if problems:
            raise GateError("; ".join(problems))
        self.sharing("settings")
        self.settings_focused()
        nodes = self.settled_settings_tree(
            lambda n: any(node.get("toplevel") == "Sharing" or node.get("name") == "Sharing" for node in n)
            or len({node["name"] for node in n if node.get("name")} & SETTINGS_SIDEBAR) >= 6,
            "Settings never showed a settled sidebar",
        )
        toplevels = list(dict.fromkeys(n["toplevel"] for n in nodes if n.get("toplevel")))
        shown_panel = toplevels[0] if toplevels else None
        evidence["shown_panel"] = shown_panel
        evidence["toplevels"] = toplevels
        if shown_panel is None:
            problems.append("Settings showed no panel frame")
        if any(n.get("toplevel") == "Sharing" or n.get("name") == "Sharing" for n in nodes):
            problems.append("Settings showed a Sharing panel or Sharing sidebar row")
        if any(n.get("name") in ("File Sharing", "Media Sharing") for n in nodes):
            problems.append("Settings showed Sharing controls")
        if problems:
            raise GateError("; ".join(problems))
        self.frame("settings-sharing")
        return (f"gsettings list-schemas has no {FILE_SHARING_SCHEMA} and command -v rygel failed; "
                f"gnome-control-center sharing showed {shown_panel!r} with no Sharing panel or Sharing sidebar row; "
                "app-owned with no setting to change on this image (shell-gates/settings-sharing.json)")

    # ---- V-SETTINGS-ONLINE-ACCOUNTS and V-SETTINGS-BLUETOOTH ---------------
    def online_accounts(self, action):
        return self.guest("gates-online-accounts", action, self.key, timeout=60)

    def bluetooth(self, action):
        return self.guest("gates-bluetooth", action, self.key, timeout=120)  # several waits in turn

    @staticmethod
    def managed_objects_problems(bus, expected_bus, service, unexpected_iface, label):
        """Validate a `--managed-objects` guest reading and forbid `unexpected_iface`."""
        if not isinstance(bus, dict) or bus.get("bus") != expected_bus or bus.get("service") != service:
            return [f"the {expected_bus} bus reading for {service} is missing or malformed"]
        owned = bus.get("owned")
        if owned is False:
            return []
        if owned is not True:
            return [f"the {service} reading is missing owned state"]
        if bus.get("error"):
            return [f"{service} GetManagedObjects failed: {bus['error']}"]
        objects = bus.get("objects")
        if not isinstance(objects, dict):
            return [f"{service} managed objects reading is missing objects"]
        problems = []
        if bus.get("truncated"):
            problems.append(f"{service} managed objects exceeded the 64-object bound")
        found = [path for path, ifaces in objects.items()
                 if isinstance(ifaces, list) and unexpected_iface in ifaces]
        if found:
            problems.append(f"{service} has {label}(s): {found}")
        return problems

    def settings_online_accounts(self):
        def release(evidence):
            evidence["released"] = self.online_accounts("release")
        return self.panel_gate("settings-online-accounts", self.online_accounts_ready, release)

    def online_accounts_ready(self, evidence):
        evidence["disposition"] = "app-owned: no account configured; adding one is GNOME Online Accounts' own flow"
        self.idle_desktop()
        self.online_accounts("settings")
        self.settings_focused()
        nodes, settle_problem = self.settled_or_current_settings_tree(
            lambda n: has(n, "Connect an Account", toplevel=SETTINGS_FRAME),
            "Settings never showed a settled Online Accounts panel",
        )
        toplevels = list(dict.fromkeys(n["toplevel"] for n in nodes if n.get("toplevel")))
        evidence["toplevels"] = toplevels
        evidence["offline_banner"] = has(nodes, "Offline \u2014 unable to connect accounts", toplevel=SETTINGS_FRAME)
        evidence["controls"] = [
            n["name"] for n in nodes if n.get("toplevel") == SETTINGS_FRAME and n.get("name")
        ][:40]
        problems = []
        if not toplevels:
            problems.append("Settings showed no panel frame")
        elif SETTINGS_FRAME not in toplevels:
            problems.append(f"Settings showed no {SETTINGS_FRAME!r} frame, only {toplevels}")
        if not has(nodes, "Connect an Account", toplevel=SETTINGS_FRAME):
            problems.append("Settings' Online Accounts panel lacked 'Connect an Account'")
        if has(nodes, "Your Accounts", toplevel=SETTINGS_FRAME):
            problems.append("Settings' Online Accounts panel showed 'Your Accounts'")
        bus = evidence["goa_bus"] = self.online_accounts("read")
        problems.extend(self.managed_objects_problems(
            bus, "session", GOA_SERVICE, GOA_ACCOUNT_IFACE, "configured account object"
        ))
        if not problems and settle_problem:
            problems.append(settle_problem)
        if problems:
            raise GateError("; ".join(problems))
        self.frame("settings-online-accounts")
        offline = "with" if evidence["offline_banner"] else "without"
        owned = "owned (0 account objects)" if bus.get("owned") else "unowned"
        return (f"stock Settings opened on online-accounts settled showing 'Connect an Account' and "
                f"no 'Your Accounts' ({offline} 'Offline \u2014 unable to connect accounts'), and {GOA_SERVICE} on the "
                f"session bus is {owned}; app-owned disposition (shell-gates/settings-online-accounts.json)")

    def settings_bluetooth(self):
        def release(evidence):
            released = evidence["released"] = self.bluetooth("release")
            problems = [f"the emulated adapter was not removed: {released}"] if released["adapters_left"] else []
            if released["errors"]:
                problems.append(f"cleanup failed: {'; '.join(released['errors'])}")
            if problems:  # raised from a `finally`: name the gate's own failure too
                earlier = [evidence["failure"]] if "failure" in evidence else []
                raise GateError("; ".join(earlier + problems))
        return self.panel_gate("settings-bluetooth", self.bluetooth_toggled, release)

    def bluetooth_when(self, powered, timeout=15):
        """The first reading with the one adapter Powered (or not) and its
        rfkill switch unblocked (or soft blocked), or a failure naming what differs."""
        deadline = time.monotonic() + timeout
        while True:
            now = self.bluetooth("read")
            problems = []
            if list(now["adapters"].values()) != [powered]:
                problems.append(f"org.bluez Adapter1 Powered stayed {list(now['adapters'].values())}, not {powered}")
            blocked = [switch["soft"] for switch in now["rfkill"]]
            if blocked != [not powered]:
                problems.append(f"the Bluetooth rfkill soft block reads {blocked}, not {[not powered]}")
            if not problems:
                return now
            if time.monotonic() > deadline:
                raise GateError("; ".join(problems))
            time.sleep(0.5)

    def bluetooth_panel(self, evidence, name, on):
        """Settle Settings on the adapter's content, its switch `on` or off, and
        record the tree it showed: the control names no run has recorded yet.
        A page that disables the switch fails here, before the next click."""
        def pages_shown(nodes, pages):
            return [page for page in pages if has(nodes, page, toplevel=SETTINGS_FRAME)]

        def adapter_shown(nodes):
            switch = named_node([n for n in nodes if n.get("toplevel") == SETTINGS_FRAME], "switch", "Enable")
            refused = BLUETOOTH_EMPTY_PAGES if on else ("No Bluetooth Found", *BLUETOOTH_AIRPLANE_PAGES)
            return switch is not None and switch["checked"] is on and not pages_shown(nodes, refused)
        nodes, problem = self.settled_or_current_settings_tree(
            adapter_shown, f"Settings' Bluetooth panel never showed the adapter's switch {'on' if on else 'off'}")
        evidence.setdefault("tree", {})[name] = [
            f"{n['role']} {n['name']!r}"
            + ((" checked" if n.get("checked") else " unchecked") if n["role"] == "switch" else "")
            for n in nodes if n.get("name")
        ][:60]
        if problem:
            airplane = pages_shown(nodes, BLUETOOTH_AIRPLANE_PAGES)
            if airplane:
                problem = f"Settings showed {airplane[0]!r}, which disables the Enable switch"
            raise GateError(problem)

    def shell_bluetooth(self, want, frame=None):
        """Quick settings, opened by keys, shows the Bluetooth tile on (or off)."""
        self.qmp.keys("meta_l", "s")
        try:
            self.see(lambda n: bluetooth_tile(n) is not None, "quick settings showed no Bluetooth tile")
            self.see(lambda n: bluetooth_tile(n) is want,
                     f"the shell's Bluetooth tile did not turn {'on' if want else 'off'} with the adapter")
            if frame:
                self.frame(frame)
        finally:
            self.close_quick_settings("Bluetooth")

    def bluetooth_toggled(self, evidence):
        evidence["disposition"] = "emulated adapter (hci_vhci); physical radio hardware is not covered"
        self.idle_desktop()
        start = evidence["start"] = self.bluetooth("start")
        if start.get("ok") is not True:
            raise GateError(f"no emulated Bluetooth adapter: {start.get('error')}")
        self.shell_bluetooth(True)
        self.bluetooth("settings")
        self.settings_focused()
        self.bluetooth_panel(evidence, "open", True)
        self.frame("settings-bluetooth")
        for powered, word in ((False, "off"), (True, "on")):
            self.settings_focused()
            self.click_settings("switch", "Enable")
            evidence[word] = self.bluetooth_when(powered)
            self.bluetooth_panel(evidence, word, powered)
            self.shell_bluetooth(powered, f"settings-bluetooth-{word}")
        return ("on an emulated adapter (hci_vhci), stock Settings' Bluetooth switch powered it off and on: BlueZ's "
                "Adapter1 Powered, the rfkill soft block and the shell's Bluetooth tile followed each time "
                "(shell-gates/settings-bluetooth.json)")

    # ---- V-TILING-KEYS ----------------------------------------------------
    def tiling(self):
        value = self.focus_main()
        fixture, window = self.main(value)
        original, ident, nav = window["rect"], window["id"], fixture["nav_keys"]
        area = work_area(value["scene"])
        left, right = half_rects(area)
        steps = (("Super+Up", ("meta_l", "up"), area), ("Super+Left", ("meta_l", "left"), left),
                 ("Super+Left again", ("meta_l", "left"), original), ("Super+Right", ("meta_l", "right"), right),
                 ("Super+Down", ("meta_l", "down"), original))
        reached = []
        try:
            for label, keys, expect in steps:
                self.qmp.keys(*keys)
                state = self.wait(lambda v: self.main(v)[1]["rect"] == expect
                                  and v["fixtures"]["main"]["size"] == expect[2:], 10,
                                  f"{label} did not put the window at {expect}")
                reached.append({"keys": label, "rect": expect, "maximized": state["fixtures"]["main"]["maximized"],
                                "tiled": state["fixtures"]["main"]["tiled"]})
        finally:
            self.save("tiling.json", reached)
            self.restore_floating(ident, original)
        problems = []
        if reached[0]["maximized"] is not True:
            problems.append("GTK never reported the window maximized after Super+Up")
        if any(step["maximized"] for step in reached[1:]):
            problems.append("GTK still reports the window maximized after tiling or restoring")
        leaked = self.state()["fixtures"]["main"]["nav_keys"] - nav
        if leaked:
            problems.append(f"{leaked} arrow press(es) reached the client")
        if problems:
            raise GateError("; ".join(problems))
        return (f"Super+Up fills the work area {area}, Super+Left tiles {left}, again returns {original}, "
                f"Super+Right tiles {right}, Super+Down restores; no arrow reaches the client (shell-gates/tiling.json)")

    def restore_floating(self, ident, original):
        """Best effort after a failed tiling step: the next gates need the
        window floating where it was."""
        for _ in range(2):
            current = window_of(self.state()["scene"], ident)
            if current is None or current["rect"] == original:
                return
            self.qmp.keys("meta_l", "down")
            time.sleep(1.0)

    # ---- V-WORKSPACE-KEYS -------------------------------------------------
    def workspaces(self):
        value = self.focus_main()
        fixture, window = self.main(value)
        ident, nav = window["id"], fixture["nav_keys"]
        home = value["scene"]["active_workspace"]
        if window["workspace"] != home:
            raise GateError(f"the focused window is on workspace {window['workspace']}, not the active {home}")
        original = list(value["scene"]["workspaces"] or [])
        problems, log = [], []

        def switch(label, keys, target, with_window, focused, popup=False):
            """One chord: the active workspace (and with Shift the window) reach
            `target`, focus lands on `focused` (None on an empty workspace),
            and the compositor records one finished slide."""
            before_state = self.state()["scene"]
            history = (before_state.get("workspace_slide") or {}).get("history") or []
            source = before_state["active_workspace"]

            def act():
                self.qmp.keys(*keys)
            watch = self.armed("gates-watch-layer", ["tuna-workspace-popup"], act) if popup else act()
            state = self.wait(lambda v: v["scene"]["active_workspace"] == target
                              and (window_of(v["scene"], ident) or {}).get("workspace") == (target if with_window else home)
                              and v["scene"]["focused"] == focused
                              and slide_record(history, v["scene"]) is not None, 10,
                              f"{label} did not leave workspace {target} active with focus on {focused} "
                              "after one recorded slide")
            record = slide_record(history, state["scene"])
            problems.extend(f"{label}: {p}" for p in slide_problems(record, source, target, state["scene"]))
            if popup:
                problems.extend(f"{label}: {p}" for p in popup_problems(watch))
            log.append({"keys": label, "record": record, "popup": watch})
            return state

        switch("Super+PageDown", ("meta_l", "pgdn"), home + 1, False, None, popup=True)
        switch("Super+PageUp", ("meta_l", "pgup"), home, False, ident)
        switch("Super+Shift+PageDown", ("meta_l", "shift", "pgdn"), home + 1, True, ident)
        switch("Super+Shift+PageUp", ("meta_l", "shift", "pgup"), home, True, ident)
        settled = self.wait(lambda v: list(v["scene"]["workspaces"] or []) == original, 10,
                            f"the workspaces did not settle back to {original}")
        self.save("workspaces.json", log)
        leaked = settled["fixtures"]["main"]["nav_keys"] - nav
        if leaked:
            problems.append(f"{leaked} Page key press(es) reached the client")
        if problems:
            raise GateError("; ".join(problems))
        return (f"Super+PageDown/PageUp slide workspace {home} <-> {home + 1} over "
                f"{slowdown_ms(settled['scene'], SLIDE_MS)} ms (250 ms times the slow-down factor) with the "
                "switcher popup, the empty workspace unfocused; Shift moves the focused window and follows it, then "
                f"back; workspaces end as {original}; no Page key reaches the client (shell-gates/workspaces.json)")

    # ---- V-TOUCHPAD-SWIPE -------------------------------------------------
    def touchpad(self):
        home = self.focus_main()["scene"]["active_workspace"]
        records = {}
        try:
            for step in TOUCHPAD_STEPS:
                records[step] = self.guest("gates-touchpad", step, timeout=60)
        finally:
            self.save("touchpad-swipe.json", records)
        problems = touchpad_problems(records, home)
        if problems:
            raise GateError("; ".join(problems))
        followed = [round(sample["progress"], 2) for sample in records["overview-open"]["held"]]
        slow = round(records["overview-cancel"]["after"]["release"]["from"], 2)
        return (f"on an emulated clickpad (uinput, not hardware) three fingers up hold the overview at {followed} and "
                f"open it on release, down closes it, a slow swipe released at {slow} settles back closed, left and "
                f"right slide to workspace {home + 1} and back; the clickpad is gone again "
                "(shell-gates/touchpad-swipe.json)")

    # ---- V-WINDOW-MOVE-RESIZE ---------------------------------------------
    def move_resize(self):
        value = self.focus_main()
        fixture, window = self.main(value)
        rect, area = window["rect"], work_area(value["scene"])
        problems = shadow_problems(fixture["surface"], rect)
        if problems:
            raise GateError("; ".join(problems))
        done = []

        def settle(predicate, message):
            return self.wait(lambda v: predicate(self.main(v)[1]["rect"], v), 10, message)

        # Header-bar drag: GTK sends xdg_toplevel.move after its drag threshold.
        start = (rect[0] + 30, rect[1] + 22)
        delta = (100 if rect[0] + rect[2] + 160 < WIDTH else -100, 60 if rect[1] + rect[3] + 100 < HEIGHT else -40)
        end = (start[0] + delta[0], start[1] + delta[1])
        self.drag(start, end)
        value = settle(lambda r, v: near(v["scene"]["pointer_position"], end) and r != rect,
                       "dragging the header bar did not move the window")
        after = self.main(value)[1]["rect"]
        problems += move_problems(rect, after, delta, rect[2:])
        done.append({"drag": "header", "from": rect, "to": after, "delta": delta})
        # Resizes from the invisible border, 4 px outside the geometry.
        for label, grab, grow, shift in (
                ("right edge", lambda r: (r[0] + r[2] + 4, r[1] + r[3] // 2), (60, 0), (0, 0)),
                ("bottom-right corner", lambda r: (r[0] + r[2] + 4, r[1] + r[3] + 4), (40, 40), (0, 0)),
                ("left edge", lambda r: (r[0] - 4, r[1] + r[3] // 2), (50, 0), (-50, 0))):
            self.focus_main()  # a missed border press lands on the window below and raises it
            before = self.main(self.state())[1]["rect"]
            origin = grab(before)
            target = (origin[0] + (grow[0] if shift[0] == 0 else shift[0]), origin[1] + grow[1])
            self.drag(origin, target)
            try:
                value = settle(lambda r, v: r != before and near(v["scene"]["pointer_position"], target),
                               f"dragging the invisible border at the {label} did not resize the window")
            except GateError as error:
                problems.append(str(error))
                done.append({"drag": label, "from": before, "failed": str(error)})
                continue
            now = self.main(value)[1]["rect"]
            gtk = self.main(value)[0]["size"]
            found = resize_problems(before, now, grow, shift)
            if gtk != now[2:]:
                found.append(f"GTK's size {gtk} is not the compositor's {now[2:]}")
            problems += [f"{label}: {p}" for p in found]
            done.append({"drag": label, "from": before, "to": now})
        # Super+drag moves without the client.
        value = self.focus_main()
        before = self.main(value)[1]["rect"]
        presses = value["fixtures"]["main"]["presses"]
        centre = (before[0] + before[2] // 2, before[1] + before[3] // 2 + 30)
        target = (centre[0] - 40, centre[1] + 30)
        self.drag(centre, target, keys=("meta_l",))
        value = settle(lambda r, v: r != before and near(v["scene"]["pointer_position"], target),
                       "Super+drag did not move the window")
        now = self.main(value)[1]["rect"]
        if abs(now[0] - (before[0] - 40)) > 2 or abs(now[1] - (before[1] + 30)) > 2:
            problems.append(f"Super+drag moved the window {[now[0] - before[0], now[1] - before[1]]}, not [-40, 30]")
        if value["fixtures"]["main"]["presses"] != presses:
            problems.append("the Super+drag press reached the client")
        if value["scene"]["overview_open"]:
            problems.append("Super held across a drag opened the overview")
        done.append({"drag": "Super+left", "from": before, "to": now})
        # Screen edges: GNOME's tile preview over the snap area, tile or maximize on drop.
        left, _ = half_rects(area)
        for label, edge, preview in (("left edge", lambda s: (1, s[1] + 40), left),
                                     ("top edge", lambda s: (s[0], TOP_EDGE_Y), area)):
            self.focus_main()
            before = self.main(self.state())[1]["rect"]
            origin = (before[0] + 30, before[1] + 22)
            seen = {}

            def hold_at_edge(preview=preview, seen=seen):
                try:
                    self.wait(lambda v: (v["scene"].get("tile_preview") or {}).get("rect") == preview, 5,
                              f"no tile preview {preview}")
                except GateError as error:
                    seen["error"] = str(error)
            self.drag(origin, edge(origin), during=hold_at_edge)
            if "error" in seen:
                problems.append(f"{label}: {seen['error']}")
            try:
                self.wait(lambda v: self.main(v)[1]["rect"] == preview, 10,
                          f"dropping at the {label} did not put the window at {preview}")
            except GateError as error:
                problems.append(f"{label}: {error}")
                done.append({"drag": label, "preview": preview, "landed": False})
                continue
            self.qmp.keys("meta_l", "down")
            try:
                self.wait(lambda v: self.main(v)[1]["rect"] != preview and v["scene"].get("tile_preview") is None, 10,
                          "Super+Down did not restore the window after the edge drop")
            except GateError as error:
                problems.append(f"{label}: {error}")
            done.append({"drag": label, "preview": preview, "landed": True})
        # Back off the edge: the preview goes and the drop tiles nothing.
        self.focus_main()
        before = self.main(self.state())[1]["rect"]
        origin = (before[0] + 30, before[1] + 22)
        gone = {}

        def leave_edge():
            self.move(*origin)
            time.sleep(0.5)
            gone["preview"] = self.state()["scene"].get("tile_preview")
        self.drag(origin, (1, origin[1] + 40), during=leave_edge)
        if gone.get("preview") is not None:
            problems.append("the tile preview stayed after leaving the edge")
        end_rect = self.main(self.state())[1]["rect"]
        if end_rect[2:] != before[2:]:
            problems.append(f"the window tiled after leaving the edge: {end_rect}")
        done.append({"drag": "left edge and back", "rect": end_rect})
        self.save("move-resize.json", done)
        if problems:
            raise GateError("; ".join(problems))
        return ("real QMP pointer drags: the header bar moves the window by the drag, its invisible shadow border "
                "resizes it from the right edge, bottom-right corner and left edge, Super+drag moves it without the "
                "client, the left and top screen edges show the tile preview and tile or maximize on drop, and leaving "
                "the edge cancels it (shell-gates/move-resize.json)")

    # ---- V-ACCENT-COLOR ---------------------------------------------------
    def accent_color(self):
        """The maximized bystander leaves no desktop to compare with, so the
        main window is carried to the empty workspace after it and back."""
        original = self.guest("gates-appearance", "get")["accent-color"]
        value = self.focus_main()
        _, window = self.main(value)
        ident, rect, home = window["id"], window["rect"], value["scene"]["active_workspace"]
        spaces = list(value["scene"]["workspaces"] or [])
        left, _ = half_rects(work_area(value["scene"]))
        origin = (rect[0] + 30, rect[1] + 22)
        evidence = {"original": original}

        def previewed(v):
            return (v["scene"].get("tile_preview") or {}).get("rect") == left

        def recolour(name, label, blue):
            self.set_appearance(accent_color=name)
            deadline = time.monotonic() + REPAINT_SECONDS
            while True:
                seen = evidence[label] = self.pixels(f"accent-{label}", evidence["points"])
                problems = accent_desktop_problems(blue["desktop"], seen["desktop"])
                if problems:
                    raise GateError("; ".join(problems))
                problems = accent_preview_problems(name, blue["preview"], seen["preview"])
                if not problems:
                    return
                if time.monotonic() >= deadline:
                    raise GateError("; ".join(problems))
                time.sleep(0.3)

        def held():
            try:
                self.wait(previewed, 5, f"no tile preview {left}")
                time.sleep(1)  # the preview eases in over 200 ms
                evidence["points"] = accent_points(self.state()["scene"], left)
                blue = evidence["blue"] = self.pixels("accent-blue", evidence["points"])
                recolour("red", "red", blue)
                recolour("blue", "blue-again", blue)
                if not previewed(self.state()):
                    raise GateError("the tile preview went while the accent changed")
            finally:
                # Off the edge again, so that the drop tiles nothing.
                self.move(*origin)
                time.sleep(0.5)
        try:
            self.set_appearance(accent_color="blue")
            self.qmp.keys("meta_l", "shift", "pgdn")
            self.wait(lambda v: v["scene"]["active_workspace"] == home + 1 and v["scene"]["focused"] == ident
                      and self.main(v)[1].get("workspace") == home + 1, 10,
                      f"Super+Shift+PageDown did not carry the main window to workspace {home + 1}")
            self.popup_gone()
            time.sleep(1)  # the switch's slide
            self.drag(origin, (1, origin[1] + 40), during=held)
        finally:
            self.save("accent-color.json", evidence)
            self.unwind(lambda: self.button(False), lambda: self.set_appearance(accent_color=original),
                        lambda: self.return_window(ident, rect), lambda: self.put_back(ident, home))
        self.wait(lambda v: v["scene"]["active_workspace"] == home and list(v["scene"]["workspaces"] or []) == spaces
                  and self.main(v)[1].get("workspace") == home and near(self.main(v)[1]["rect"], rect), 10,
                  f"the main window did not end at {rect} on workspace {home}")
        return ("accent-color recolours the tile preview of a held left-edge drag from blue to red and back live on "
                "the installed framebuffer; the desktop beside it does not change (shell-gates/accent-*.png, "
                "accent-color.json)")

    def return_window(self, ident, rect):
        """The focused window back at `rect`: Super+Down out of a tile, then a
        Super+drag, which moves a window by exactly the pointer's travel."""
        current = window_of(self.state()["scene"], ident)["rect"]
        if near(current, rect):
            return
        if not near(current[2:], rect[2:]):
            self.qmp.keys("meta_l", "down")
            time.sleep(1.0)
            current = window_of(self.state()["scene"], ident)["rect"]
        # A point on screen both before and after the move.
        start = [max(low + 60, min(centre, high - 60)) for centre, low, high in (
            (current[0] + current[2] // 2, max(0, current[0]), min(WIDTH, current[0] + current[2])),
            (current[1] + current[3] // 2, max(0, current[1]), min(HEIGHT, current[1] + current[3])))]
        self.drag(start, (start[0] + rect[0] - current[0], start[1] + rect[1] - current[1]), keys=("meta_l",))

    # ---- V-OVERVIEW-FOCUS -------------------------------------------------
    def overview_focus(self):
        problems = []
        for label, role, focus in (("main", "main", self.focus_main), ("bystander", "bystander", self.focus_bystander)):
            value = focus()
            ident = value["scene"]["focused"]
            window = window_of(value["scene"], ident)
            if window is None or window["app_id"] != value["fixtures"][role]["app_id"]:
                raise GateError(f"the {label} fixture does not have focus before the overview opens")
            rect, keys = window["rect"], value["fixtures"][role]["keys"]
            opened = self.open_overview()
            self.save(f"overview-focus-{label}.json", opened["scene"])
            self.close_overview()
            back = self.wait(lambda v: v["scene"]["focused"] == ident, 10,
                             f"Escape did not return focus to the {label} window {ident}")
            after = window_of(back["scene"], ident)
            if after is None or after["rect"] != rect:
                problems.append(f"the {label} window is at {after and after['rect']} after Escape, not {rect}")
            if (back["scene"]["stacking"] or [ident])[-1] != ident:
                problems.append(f"the {label} window is not on top after Escape")
            self.qmp.keys("x")
            self.wait(lambda v: v["fixtures"][role]["keys"] > keys, 10,
                      f"a key typed after Escape never reached the {label} window")
        if problems:
            raise GateError("; ".join(problems))
        return ("Escape out of the overview restores keyboard focus to the window that had it, first the main "
                "fixture then the maximized one, each at its rectangle and on top, and a key typed afterwards "
                "reaches it (shell-gates/overview-focus-*.json)")

    def focus_bystander(self):
        value = self.state()
        _, main = self.main(value)
        fixture, bystander = self.bystander(value)
        ident = bystander["id"]
        if value["scene"]["focused"] == ident:
            return value
        self.qmp.click(*exposed_point(bystander["rect"], [main["rect"]]))
        return self.wait(lambda v: v["scene"]["focused"] == ident, 10, "a click on the other client did not focus it")

    # ---- V-OVERVIEW-PICKER ------------------------------------------------
    def picker(self):
        value = self.focus_main()
        fixture, window = self.main(value)
        ident, home = window["id"], value["scene"]["active_workspace"]
        # A window one workspace over makes the strip of three (the trailing one empty).
        self.qmp.keys("meta_l", "shift", "pgdn")
        self.wait(lambda v: (window_of(v["scene"], ident) or {}).get("workspace") == home + 1
                  and v["scene"]["active_workspace"] == home + 1, 10, "Super+Shift+PageDown did not move the window")
        self.qmp.keys("meta_l", "pgup")
        self.wait(lambda v: v["scene"]["active_workspace"] == home, 10, "Super+PageUp did not return home")
        problems = []
        self.open_overview()
        time.sleep(1.0)  # the strip and cards finish their entrance
        scene = self.state()["scene"]
        occupied = {w["workspace"] for w in scene["windows"] or []}
        problems += picker_problems(scene, home) + strip_problems(scene, occupied)
        image = self.frame("overview-strip")
        ring = next((t for t in scene["thumbnails"] if t.get("active")), None)
        if ring is not None:
            at = (ring["rect"][0] - 2, ring["rect"][1] + ring["rect"][3] // 2)
            pixel = pixel_at(image, *at)
            if not vivid(pixel):
                problems.append(f"no accent ring at {at} around the active thumbnail (pixel {pixel})")
        self.save("overview-picker.json", {k: scene.get(k) for k in ("previews", "thumbnails", "workspace_cards",
                                                                       "windows", "active_workspace")})

        def thumbnail(rows, workspace):
            found = [t["rect"] for t in rows or [] if t["workspace"] == workspace]
            if len(found) != 1:
                raise GateError(f"no thumbnail of workspace {workspace} to press")
            return found[0]
        try:
            # A click on the next workspace's thumbnail switches there, the overview staying open.
            target = thumbnail(scene["thumbnails"], home + 1)
            self.qmp.click(target[0] + target[2] // 2, target[1] + target[3] // 2)
            there = self.wait(lambda v: v["scene"]["overview_open"] and v["scene"]["active_workspace"] == home + 1
                              and any(p["id"] == ident for p in v["scene"]["previews"] or []), 10,
                              "a thumbnail click did not switch workspace with the overview open")
            # Drag the window's preview onto the first workspace's thumbnail: the window moves there.
            scene = there["scene"]
            preview = next(p for p in scene["previews"] if p["id"] == ident)["rect"]
            home_thumb = thumbnail(scene["thumbnails"], home)
            start = (preview[0] + preview[2] // 2, preview[1] + preview[3] // 2)
            drop = (home_thumb[0] + home_thumb[2] // 2, home_thumb[1] + home_thumb[3] // 2)
            self.drag(start, drop, during=lambda: self.frame("overview-drag"))
            moved = self.wait(lambda v: v["scene"]["overview_open"]
                              and (window_of(v["scene"], ident) or {}).get("workspace") == home, 10,
                              "dropping the preview on a workspace thumbnail did not move the window there")
        except GateError as error:
            self.put_back(ident, home)
            raise GateError("; ".join(problems + [str(error)])) from None
        self.save("overview-drop.json", moved["scene"])
        self.close_overview()
        if self.state()["scene"]["active_workspace"] != home:
            self.qmp.keys("meta_l", "pgup")
        self.wait(lambda v: v["scene"]["active_workspace"] == home, 10, "the session did not return to its workspace")
        if problems:
            raise GateError("; ".join(problems))
        return ("the overview's window picker previews every shown window scaled down; with a window one workspace "
                f"over the strip is three 43x26 thumbnails 49 px apart at y {STRIP_Y} with an accent ring on the "
                f"active one and the card shrunk to 849x509; a click on a thumbnail switches with the overview open; "
                "a window preview dragged onto a thumbnail moves its window (shell-gates/overview-*.json)")

    def put_back(self, ident, home):
        """Best effort after a failed step: the window and the session back on
        workspace `home` for the next gates."""
        if home is None:
            return
        try:
            self.idle_desktop()
            for _ in range(4):
                scene = self.state()["scene"]
                window = window_of(scene, ident)
                if window is None or (window["workspace"] == home and scene["active_workspace"] == home):
                    return
                away = window["workspace"] != home and scene["active_workspace"] == window["workspace"]
                direction = "pgup" if scene["active_workspace"] > home else "pgdn"
                if away and scene["focused"] == ident:
                    self.qmp.keys("meta_l", "shift", direction)
                else:
                    self.qmp.keys("meta_l", direction)
                time.sleep(1.0)
        except Exception:  # noqa: BLE001 - the gate's own failure is the record
            return

    # ---- V-APP-GRID -------------------------------------------------------
    def app_grid(self):
        self.idle_desktop()
        made = self.guest("gates-apps", "start", self.key)
        name = made["launch_name"]
        self.open_overview()
        dash = self.see(lambda n: has(n, "Show Apps", "Dash"), "the dash never showed Show Apps", "Dash")
        self.qmp.click(*node_point(dash["nodes"], "Show Apps", dash["scene"], "Dash"))
        self.wait(lambda v: v["scene"]["overview_app_grid"] and v["scene"].get("overview_state") == 2
                  and any(layer["namespace"] == "tuna-shell-appgrid" for layer in v["scene"]["layers"] or []), 15,
                  "Show Apps did not open the app grid")
        grid = self.see(lambda n: has(n, "Next Page", "App Grid") and has(n, "Page 2", "App Grid"),
                        "the app grid never paged: no Next Page and Page 2 with thirty more apps", "App Grid", timeout=40)
        self.frame("app-grid")
        problems = []
        pages = len({n["name"] for n in grid["nodes"] if re.fullmatch(r"Page \d+", n["name"])})
        if has(grid["nodes"], "Previous Page", "App Grid"):
            problems.append("Previous Page shows on the first page")
        if pages < 2:
            problems.append(f"{pages} page indicator(s), not at least two")
        self.qmp.click(*node_point(grid["nodes"], "Next Page", grid["scene"], "App Grid"))
        time.sleep(0.8)
        turned = self.see(lambda n: has(n, "Previous Page", "App Grid"), "Next Page did not turn the grid", "App Grid")
        found = None
        for _ in range(2 * pages):
            current = self.dump("App Grid")
            # Tiles of other pages may still read as showing; only an on-screen tile counts.
            found = on_screen(current["nodes"], name, current["scene"], "App Grid")
            if found is not None:
                break
            direction = "Next Page" if has(current["nodes"], "Next Page", "App Grid") else "Previous Page"
            self.qmp.click(*node_point(current["nodes"], direction, current["scene"], "App Grid"))
            time.sleep(0.8)
        if found is None:
            raise GateError(f"the launch fixture {name!r} is on no page of the grid")
        self.save("app-grid.json", {"pages": pages, "grid": grid["nodes"], "turned": turned["nodes"]})
        self.qmp.click(*found)
        launched = self.wait(lambda v: not v["scene"]["overview_open"] and v["fixtures"].get("launched")
                             and fixture_window(v["scene"], v["fixtures"]["launched"]) is not None, 30,
                             "the grid tile did not launch its app and close the overview")
        window = fixture_window(launched["scene"], launched["fixtures"]["launched"])
        if launched["scene"]["focused"] != window["id"]:
            problems.append("the launched app's window is not focused")
        if problems:
            raise GateError("; ".join(problems))
        return (f"Show Apps opens the app grid; {pages} pages with thirty more apps, Next Page turns it (Previous Page "
                "appears), and a click on a tile launches its app, a mapped focused window, and closes the overview "
                "(shell-gates/app-grid.json)")


def _report(name, passed, detail, save):
    """One job-log line, the result file and VERDICTS; never a lane record."""
    detail = detail if isinstance(detail, str) else json.dumps(detail, default=str)
    detail = detail[:900]
    try:
        save({"gate": name, "report_only": True, "passed": passed, "detail": detail})
    except (OSError, ValueError, TypeError) as error:
        detail = f"{detail} (result file not written: {error})"[:900]
    VERDICTS[name] = (passed, detail)
    print(f"{name} (report-only): {'PASS' if passed else 'FAIL'} {detail}", flush=True)
    return passed


def report_only_verdicts():
    """(gate, passed, detail) of every report-only gate, one that never ran included."""
    return [(gate, *VERDICTS.get(gate, (False, "not reached"))) for gate in REPORT_ONLY_GATES]


def _report_only(self, name, filename, body):
    """Run `body` like Gates.gate, but only report: print one job-log line and
    write the result file. Never records, so it cannot fail the lane."""
    try:
        passed, detail = True, body()
    except Exception as error:
        passed, detail = False, f"{type(error).__name__}: {error}"
    finally:
        self.settle()
    return _report(name, passed, detail, lambda value: self.save(filename, value))


def restart_conclusion(facts):
    """What became of the stored choice, from the card name and the stored
    value read before the replugged card could touch it. WirePlumber is blamed
    only when the card was read running another profile."""
    before, card = facts.get("card_before_reboot"), facts.get("card")
    if card is not None and before is not None and card != before:
        return f"the card name is {card!r}, not {before!r} as before the reboot"
    if "stored_before_plug" not in facts:
        return "the stored entry could not be read before the plug"
    stored = facts["stored_before_plug"]
    if stored != facts["chosen"]:
        found = "missing" if stored is None else repr(stored)
        return f"the stored entry was already {found} before the plug"
    right = "the stored entry was right before the plug and"
    if "card" not in facts:
        return f"{right} the card could not be read"
    if card is None:
        return f"{right} the card was not in PipeWire when last read"
    if facts.get("active") is None:
        return f"{right} no active profile was read from the card"
    if facts["active"] == facts["chosen"]:
        return f"{right} the card ran the chosen profile, so the failure is something else"
    return f"{right} WirePlumber did not apply it"


def run_sound_profile_restart(qmp, agent, out, record):
    """V-SOUND-PROFILE-RESTART, in the session logged in after the guest's
    reboot: the replugged card returns to the profile chosen in Settings.
    Pass or fail, sound-profile-restart.json says whether the choice was not
    stored, was lost over the reboot or was not applied to the card.
    Records its verdict, also when it cannot run, and never raises, as the
    other blocking gates of this session must still run."""
    evidence, key, facts = Path(out, "shell-gates"), uuid.uuid4().hex, {}
    attempt = ShellGates.attempt

    def guest(action, *args):
        value = agent.run("gates-profile", action, key, *args, timeout=90)
        if "gates_error" in value:
            raise GateError(value["gates_error"])
        return value

    def short(value):
        return None if value is None else str(value)[:200]

    def note(reading):
        """The result file's facts from a reading of the card."""
        if "card" in reading:
            card = reading["card"] or {}
            facts.update(card=short(card.get("name")), active=short((card.get("active") or {}).get("name")),
                         stored=short(reading.get("stored")))

    def came_back(chosen, readings):
        deadline = time.monotonic() + 15
        while True:
            try:
                now = readings["after"] = guest("await")
            except Exception:
                # A card without an output, or none: what is there explains it.
                readings["after"] = attempt(lambda: guest("read"))
                note(readings["after"])
                raise
            note(now)
            card = now["card"]
            active = ((card or {}).get("active") or {}).get("name")
            if active == chosen:
                return f"after the reboot and a new login, {card['name']} came back with {chosen}"
            if time.monotonic() > deadline:
                raise GateError(f"after the reboot the card runs {active}, not the chosen {chosen}; WirePlumber had "
                                f"stored {readings['before_reboot']['stored']} before the reboot, "
                                f"{readings['login'].get('stored', 'an unread profile')} after the login and "
                                f"{now.get('stored')} with the card back")
            time.sleep(0.5)

    def restored():
        path = evidence / "sound-profile.json"
        before = json.loads(path.read_text()) if path.exists() else {}
        chosen = before.get("chosen")
        if chosen is None:
            raise GateError("not run: V-SOUND-PROFILE changed no profile")
        changed = before["changed"]
        name = changed["card"]["name"]
        readings = {"before_reboot": {"card": name, "chosen": chosen, "stored": changed["stored"]},
                    # Before the card is back, as WirePlumber may store another profile for it then.
                    "login": attempt(lambda: guest("stored", name))}
        login = readings["login"]
        facts.update(card_before_reboot=name, chosen=chosen)
        if "stored" in login:
            facts["stored_before_plug"] = short(login["stored"])
        else:
            facts["stored_error"] = short(login.get("error"))
        try:
            qmp.cmd("device_add", **PROFILE_CARD)
            failed = False
            try:
                return came_back(chosen, readings)
            except Exception as error:
                failed = True
                # First, because annotations cut a long detail at its end.
                raise GateError(f"{restart_conclusion(facts)}; {error}") from error
            finally:
                # Before the card is unplugged, which the services log too.
                journal = attempt(lambda: guest("boot-journal"))
                readings["diagnosis"] = {"journal": journal}
                if failed:
                    if isinstance(journal.get("lines"), list):
                        facts["journal"] = [str(line)[:200] for line in journal["lines"][-15:]]
                    else:
                        facts["journal_error"] = short(journal.get("error"))
                qmp.cmd("device_del", id=PROFILE_CARD["id"])
                readings["released"] = guest("release")
        finally:
            (evidence / "sound-profile-restart.json").write_text(
                json.dumps(bounded_profile_evidence(readings), indent=2))
    try:
        passed, detail = True, restored()
    except Exception as error:  # noqa: BLE001 - recorded: the detail says what happened
        passed, detail = False, f"{type(error).__name__}: {error}"
    detail = detail[:900]
    try:
        (evidence / "sound-profile-restart-result.json").write_text(
            json.dumps({"gate": RESTART_GATE, "passed": passed, "detail": detail, **facts}, indent=2))
    except (OSError, ValueError, TypeError) as error:
        detail = f"{detail} (result file not written: {error})"[:900]
    record(RESTART_GATE, passed, detail)
    return passed


ShellGates.report_only = _report_only


def run(qmp, agent, out, record, read_ppm):
    """Every gate; each records pass or fail on its own. Raises only when
    fixture cleanup is unconfirmed, which would leave the lifecycle's own
    window baseline changed."""
    gates = ShellGates(qmp, agent, out, record, read_ppm)
    setup_error = None
    banners = None
    try:
        banners = gates.banners_state()
        gates.guest("gates-banners", "set", "true")
        gates.guest("gates-start", "bystander", gates.key)
        gates.guest("gates-start", "main", gates.key)
        gates.home = gates.state()["scene"]["active_workspace"]
        gates.gate("V-A11Y-TREE", gates.a11y_tree)
        gates.gate("V-NOTIFY", gates.notify)
        gates.gate("V-NOTIFY-DND", gates.dnd)
        gates.gate("V-CAPTIVE-PORTAL", gates.captive_portal)
        gates.gate("V-SOUND-FEEDBACK", gates.sound_feedback)
        gates.gate("V-TILING-KEYS", gates.tiling)
        gates.gate("V-WORKSPACE-KEYS", gates.workspaces)
        gates.gate("V-TOUCHPAD-SWIPE", gates.touchpad)
        gates.gate("V-WINDOW-MOVE-RESIZE", gates.move_resize)
        gates.gate("V-ACCENT-COLOR", gates.accent_color)
        gates.gate("V-OVERVIEW-FOCUS", gates.overview_focus)
        gates.gate("V-OVERVIEW-PICKER", gates.picker)
        gates.gate("V-APP-GRID", gates.app_grid)
        # Before V-SOUND-PROFILE: it must not depend on that gate's USB card
        # being unplugged again.
        gates.gate("V-SOUND-BALANCE", gates.sound_balance)
        gates.gate("V-SOUND-PROFILE", gates.sound_profile)
        gates.gate("V-SETTINGS-USERS", gates.settings_users)
        gates.gate("V-SETTINGS-REGION", gates.settings_region)
        gates.gate("V-SETTINGS-PRINTER-ADD", gates.settings_printer_add)
        gates.gate("V-SETTINGS-UPDATES", gates.settings_updates)
        gates.gate("V-SETTINGS-SHARING", gates.settings_sharing)
        gates.gate("V-SETTINGS-ONLINE-ACCOUNTS", gates.settings_online_accounts)
        gates.report_only("V-SETTINGS-BLUETOOTH", "settings-bluetooth-result.json", gates.settings_bluetooth)
        # Last: it takes the guest's network down, which no gate above may see.
        gates.gate("V-SETTINGS-NETWORK", gates.settings_network)
    except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
        setup_error = f"{type(error).__name__}: {error}"
    finally:
        cleanup_error = None
        try:
            if banners is not None:
                gates.guest("gates-banners", "set", banners if banners in ("true", "false") else "true")
            stopped = gates.guest("gates-stop", gates.key, timeout=60)
            if stopped.get("confirmed") is not True:
                raise GateError("fixture cleanup unconfirmed")
        except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
            cleanup_error = f"{type(error).__name__}: {error}"
        gates.save("steps.json", gates.log)
    for name in GATES:
        if name not in gates.recorded and name != RESTART_GATE:
            record(name, False, f"not reached: {setup_error or cleanup_error}"[:900])
    if cleanup_error:
        raise RuntimeError(f"shell gate fixtures not retired: {cleanup_error}")


def _load_panel_check():
    """Load the nested top-bar layout checker so V-PANEL-LAYOUT shares its assertions."""
    path = Path(__file__).with_name("tuna-panel-dash-check.py")
    spec = importlib.util.spec_from_file_location("tuna_panel_dash_check", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class _PpmImage:
    """Adapt a read_ppm (width, height, rgb_bytes) tuple to PIL Image's pixel API."""

    def __init__(self, image):
        self._image = image
        self.width = image[0]

    def getpixel(self, xy):
        return pixel_at(self._image, xy[0], xy[1])


def top_bar_tree(nodes, panel_rect):
    """Adapt tuna-vm-desktop-gates' Top Bar AT-SPI dump to tuna-panel-dash-check's
    tree shape, enforcing nested containment for GTK's outer/inner exposure."""
    top = [n for n in nodes if n.get("toplevel") == "Top Bar" and n.get("showing", True)]
    button_roles = ("push button", "toggle button")
    by_name = {}
    for node in top:
        if canonical_role(node.get("role")) in button_roles and len(node.get("extents") or ()) == 4:
            by_name.setdefault(node.get("name"), []).append(node)
    outer_for = {}
    for name, group in by_name.items():
        outer = max(group, key=lambda n: n["extents"][2] * n["extents"][3])
        if not all(contains(outer["extents"], n["extents"]) for n in group):
            raise GateError(f"{len(group)} un-nested {name!r} controls in 'Top Bar'")
        outer_for[name] = outer
    tree = [{"role": "frame", "name": "Top Bar", "depth": 1, "showing": True,
             "bounds": [0, 0, panel_rect[2], panel_rect[3]]}]
    seen_outer = set()
    for node in top:
        name = node.get("name")
        if name in outer_for and canonical_role(node.get("role")) in button_roles:
            if name in seen_outer:
                continue
            seen_outer.add(name)
            node = outer_for[name]
        tree.append({"role": canonical_role(node.get("role")), "name": name or "",
                     "depth": max(2, int(node.get("depth") or 2)), "showing": True,
                     "bounds": list(node.get("extents") or [0, 0, 0, 0])})
    return tree


def panel_controls_fit(nodes, width):
    """Whether Activities, Date and Time and System are showing inside [0, width]."""
    button_roles = ("push button", "toggle button")
    for name in ("Activities", "Date and Time", "System"):
        found = [n for n in nodes if n.get("toplevel") == "Top Bar" and n.get("showing", True)
                 and n.get("name") == name and canonical_role(n.get("role")) in button_roles
                 and len(n.get("extents") or ()) == 4]
        if not found:
            return False
        for node in found:
            x, _y, w, _h = node["extents"]
            if w <= 0 or x < 0 or x + w > width:
                return False
    return True


def _await_top_bar_a11y(gates, expected_width, timeout=15):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = gates.guest("gates-a11y", "Top Bar", timeout=60)
        if panel_controls_fit(last["nodes"], expected_width):
            return last
        time.sleep(0.3)
    gates.save(f"panel-a11y-timeout-{len(gates.log):03d}.json", last)
    raise GateError(f"top bar controls did not re-layout to logical width {expected_width}")


def measure_panel_layout(gates, panel_check, tag, expected_width):
    """Verify the top bar's accessible layout and QMP hover pills at one output scale."""
    gates.wait(
        lambda v: (primary_output(v["scene"])["rect"][2] == expected_width
                   and (top_bar(v["scene"], primary_output(v["scene"])) or [0, 0, 0, 0])[2] == expected_width),
        15, f"output and top bar did not settle to logical width {expected_width}")
    dump = _await_top_bar_a11y(gates, expected_width, timeout=15)
    # Clear any prior hover fill before capturing individual control pills.
    gates.move(WIDTH // 2, HEIGHT // 2)
    time.sleep(0.6)
    scene = dump["scene"]
    panel_rect = layer_rect(scene, "tuna-panel")
    tree = top_bar_tree(dump["nodes"], panel_rect)
    try:
        points = panel_check.panel_points(tree, scene, WIDTH)
    except panel_check.CheckError as error:
        raise GateError(str(error)) from None
    frames = []
    for name, x, y in points:
        gates.move(x, y)
        time.sleep(0.6)
        frames.append(gates.frame(f"panel-layout-{tag}-{name.lower().replace(' ', '-')}"))
    gates.move(WIDTH // 2, HEIGHT // 2)
    time.sleep(0.6)
    try:
        detail = panel_check.check_panel(tree, scene, [_PpmImage(f) for f in frames], WIDTH, "ltr")
    except panel_check.CheckError as error:
        raise GateError(str(error)) from None
    return detail, {"scene": scene, "nodes": dump["nodes"], "points": points, "detail": detail}


def run_panel_layout(qmp, agent, out, record, read_ppm):
    """Installed top-bar layout gate V-PANEL-LAYOUT (P-PN-01) at 100% and 125%
    fractional scale on the clean desktop before the tour starts."""
    gates = Gates(qmp, agent, out, record, read_ppm, name="panel-layout")
    panel_check = _load_panel_check()
    evidence = {}
    scaled = False
    original_scale = "1.0"

    def body():
        nonlocal scaled, original_scale
        value = gates.state()
        scene = value["scene"]
        if scene.get("session_mode") != "gnome":
            raise GateError(f"the session is in {scene.get('session_mode')!r} mode, not the floating desktop")
        if scene.get("overview_open"):
            qmp.keys("esc")
            gates.wait(lambda v: not v["scene"]["overview_open"], 10, "Escape did not close the overview")
        detail_100, evidence_100 = measure_panel_layout(gates, panel_check, "100", WIDTH)
        evidence["scale_100"] = evidence_100
        current = gates.guest("gates-scale", "get")
        evidence["original_scale"] = current
        if current.get("scale") == 1.25:
            original_scale = "1.25"
        scaled = True
        gates.guest("gates-scale", "set", "1.25")
        detail_125, evidence_125 = measure_panel_layout(gates, panel_check, "125", round(WIDTH / 1.25))
        evidence["scale_125"] = evidence_125
        return f"100%: {detail_100}; 125%: {detail_125} (panel-layout/panel-layout.json)"

    def restore():
        if not scaled:
            return
        gates.guest("gates-scale", "set", original_scale)
        expected_width = round(WIDTH / float(original_scale))
        gates.wait(
            lambda v: (primary_output(v["scene"])["rect"][2] == expected_width
                       and (top_bar(v["scene"], primary_output(v["scene"])) or [0, 0, 0, 0])[2] == expected_width),
            15, f"display scale did not restore to {original_scale}")

    ok = False
    try:
        ok = gates.gate(PANEL_LAYOUT_GATE, body)
    finally:
        restore_error = None
        try:
            restore()
        except (GateError, RuntimeError, ValueError, KeyError, TypeError, OSError) as error:
            restore_error = f"{type(error).__name__}: {error}"
            evidence["restore_error"] = restore_error
        gates.save("panel-layout.json", evidence)
        gates.save("steps.json", gates.log)
        if restore_error:
            if ok:
                record(PANEL_LAYOUT_GATE, False, f"scale restore failed: {restore_error}"[:900])
            raise RuntimeError(f"panel-layout scale restore failed: {restore_error}")


class StatusClicks(Gates):
    """Clicks on the status area, each from a parked pointer with Quick Settings closed."""

    def __init__(self, *args):
        super().__init__(*args, name="status-click")
        self.clicks, self.points = [], []

    def quick_settings(self, want, timeout):
        """Whether the shell's public tree shows Quick Settings open (`want`) or closed in time."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if has(self.guest("gates-a11y", "Top Bar", timeout=60)["nodes"], "Take Screenshot") is want:
                return True
            time.sleep(0.3)
        return False

    def close(self):
        if self.quick_settings(False, 0.1):
            return
        self.qmp.keys("esc")
        if not self.quick_settings(False, 10):
            raise GateError("Escape did not close Quick Settings")

    def osd_showing(self):
        return any(layer.get("namespace") == OSD_NAMESPACE for layer in self.state()["scene"].get("layers") or [])

    def await_osd(self, want, timeout):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.osd_showing() is want:
                return True
            time.sleep(0.15)
        return False

    def click(self, case, point, osd=False):
        """Mute and unmute (as the tour's last media keys do), then click `point`
        once the OSD has gone, or with `osd` while it shows. Returns whether
        Quick Settings opened."""
        self.close()
        self.move(WIDTH // 2, HEIGHT // 2)
        for _ in range(2):
            self.qmp.keys("audiomute")
            time.sleep(1)
        seen = self.await_osd(True, 4)
        if not osd and not self.await_osd(False, 15):
            raise GateError("the media-key OSD never disappeared")
        mice = self.qmp.cmd("query-mice")
        row = {"case": case, "point": list(point), "osd_seen": seen, "osd_showing": self.osd_showing(),
               "mouse": next((m.get("name") for m in mice if m.get("current")), None)
               if isinstance(mice, list) else None}
        self.clicks.append(row)
        self.qmp.click(*point)
        row["opened"] = self.quick_settings(True, 10)
        row["pointer"] = self.state()["scene"].get("pointer_position")
        self.close()
        return row["opened"]

    def outcome(self, case):
        row = next(r for r in self.clicks if r["case"] == case)
        pointer = row["pointer"] and tuple(round(v) for v in row["pointer"])
        text = "opened" if row["opened"] else f"missed, pointer at {pointer}"
        return f"{case}: {text}" + ("" if row["osd_showing"] is (case == "osd-showing") else
                                    f" (OSD showing: {row['osd_showing']})")

    def tally(self, point):
        rows = [r for r in self.clicks if r["case"] == "tablet" and r["point"] == list(point)]
        opened = sum(r["opened"] for r in rows)
        if opened == len(rows):
            return f"{point} opened {opened} of {len(rows)}"
        pointer = next(r["pointer"] for r in rows if not r["opened"])
        return (f"{point} missed {len(rows) - opened} of {len(rows)}, "
                f"pointer at {pointer and tuple(round(v) for v in pointer)}")

    def body(self, with_tablet):
        dump = self.guest("gates-a11y", "Top Bar", timeout=60)
        centre = node_point(dump["nodes"], "System", dump["scene"], "Top Bar", ("push button", "toggle button"))
        x, y = STATUS_POINT
        self.points = list(dict.fromkeys([STATUS_POINT, *((x + dx, y) for dx in STATUS_OFFSETS), centre]))
        # Diagnostic: the mouse QEMU had current when the tour's click missed.
        self.click("tour-routing", STATUS_POINT)

        def tablet():
            opened = [self.click("tablet", point) for point in self.points]
            if not all(opened):
                # Again: a gap misses the same point twice, lost input need not.
                for point in self.points:
                    self.click("tablet", point)
            # Diagnostic: does the OSD take the press?
            self.click("osd-showing", STATUS_POINT, osd=True)
        with_tablet(tablet)
        tablet_rows = [r for r in self.clicks if r["case"] == "tablet"]
        detail = "; ".join([*map(self.tally, self.points), self.outcome("tour-routing"), self.outcome("osd-showing")])
        if not any(r["opened"] for r in tablet_rows):
            raise GateError(f"no point opened Quick Settings: {detail}")
        if not all(r["opened"] for r in tablet_rows):
            raise GateError(f"the status area is not one hit target: {detail}")
        return f"every tablet click with the OSD gone opened Quick Settings: {detail} (status-click/status-click.json)"


def run_status_click(qmp, agent, out, record, read_ppm, with_tablet):
    """V-PANEL-STATUS-CLICK (#1994): the pointer path to Quick Settings.

    The verdict is the tablet clicks with the OSD gone. The click with the
    tour's own mouse routing and the one under the OSD are diagnostics: they
    are reported, never judged. `with_tablet(body)` runs body with QMP routed
    to the tablet and restores the mouse after it."""
    gates = StatusClicks(qmp, agent, out, record, read_ppm)
    try:
        gates.gate(STATUS_CLICK_GATE, gates.body, with_tablet)
    finally:
        gates.save("status-click.json", {"points": gates.points, "clicks": gates.clicks})
        gates.save("steps.json", gates.log)
