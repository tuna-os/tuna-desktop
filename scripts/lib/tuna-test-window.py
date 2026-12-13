#!/usr/bin/python3
"""A plain libadwaita window for proof harnesses.

Usage: tuna-test-window.py TITLE [COLOR]

Maps one Adw.ApplicationWindow titled TITLE with a header bar, a big
label, a menu button whose popover proves xdg popups, and a scrollable
list that proves wheel scrolling. Exits when the window closes. With
TUNA_TEST_POPOVER=1 the popover opens by itself once the window shows
(parity captures cannot rely on headless input). TUNA_TEST_SIZE=WxH
replaces the 640x420 default size, and TUNA_TEST_APP_ID the app id
(tuna-test-<lowercased TITLE>); TUNA_TEST_FIXED=1 makes that size
fixed (not resizable). TUNA_TEST_SCROLL_LOG=FILE appends
"scroll DX DY" for every scroll the window receives. With TUNA_TEST_DRAG=LOG
the big label starts a real GTK drag of its text and takes a drop of it,
each step (drag-begin, drag-end, drag-cancel, drop) appended to LOG.
TUNA_TEST_REQUESTS=FILE polls FILE for {"generation": N, "request": R}
and acknowledges each new generation in FILE.ack: R is fullscreen,
unfullscreen, maximize, unmaximize or present (gtk_window_present: a
window already shown asks for focus through xdg-activation with a token
GTK mints itself, from its focused surface if it has one). R is also
alert (a modal "Save changes?" Gtk.AlertDialog) or chooser (a modal file
chooser), each a separate toplevel transient for the window. Clipboard
requests (G-CLIPBOARD-PERSIST) use the real Gdk.Clipboard: copy-text
(field "value"), copy-image (a solid 37x23 texture), paste-text and
paste-image (the result, "text:<value>" or "image:<w>x<h>" or "empty",
is written to the request's "out" file), and quit (the window closes).
TUNA_TEST_CONFIRM_CLOSE=LOG makes it an app with unsaved changes: a close
request (xdg_toplevel.close) is refused and asks "Save changes?" in a
modal Gtk.AlertDialog, a separate toplevel transient for the window, and
each step (close-request, dialog, cancel, discard) is appended to LOG.
"""
import os
import sys
import json
from pathlib import Path

# Harness windows must not wait on portals (libadwaita reads the color
# scheme from the settings portal, which can stall without a desktop
# backend) or need GPU rendering.
os.environ.setdefault("ADW_DISABLE_PORTAL", "1")
os.environ.setdefault("GSK_RENDERER", "cairo")

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
gi.require_version("Gdk", "4.0")
from gi.repository import Adw, Gdk, GLib, GObject, Gtk  # noqa: E402

TITLE = sys.argv[1] if len(sys.argv) > 1 else "Tuna Desktop Test"
COLOR = sys.argv[2] if len(sys.argv) > 2 else "#3584e4"


def clipboard_request(win, loop, data, ack):
    """Real GTK clipboard calls; ack() runs once the call has happened."""
    clipboard = win.get_clipboard()
    kind = data["request"]

    def result(text):
        Path(data["out"] + ".tmp").write_text(text)
        os.replace(data["out"] + ".tmp", data["out"])
        ack()

    if kind == "copy-text":
        clipboard.set(data["value"])
        ack()
    elif kind == "copy-image":
        w, h = 37, 23
        pixels = GLib.Bytes.new(bytes([0x35, 0x84, 0xE4, 0xFF]) * (w * h))
        texture = Gdk.MemoryTexture.new(w, h, Gdk.MemoryFormat.R8G8B8A8, pixels, w * 4)
        # Gdk.Clipboard has no set_texture (that is gtk4-rs's convenience
        # method): set a Gdk.ContentProvider for the texture as gtk::gdk's
        # set_texture() does.
        clipboard.set_content(Gdk.ContentProvider.new_for_value(GObject.Value(Gdk.Texture, texture)))
        ack()
    elif kind == "paste-text":
        def done(source, res):
            try:
                text = source.read_text_finish(res)
            except GLib.Error:
                text = None
            result("empty" if text is None else "text:" + text)
        clipboard.read_text_async(None, done)
    elif kind == "paste-image":
        def done(source, res):
            try:
                tex = source.read_texture_finish(res)
            except GLib.Error:
                tex = None
            result("empty" if tex is None else f"image:{tex.get_width()}x{tex.get_height()}")
        clipboard.read_texture_async(None, done)


def run_request(win, loop, data, request_path):
    def ack():
        Path(request_path + ".ack").write_text(str(data["generation"]))

    window_actions = {"fullscreen": win.fullscreen, "unfullscreen": win.unfullscreen,
                      "maximize": win.maximize, "unmaximize": win.unmaximize,
                      "present": win.present}
    kind = data["request"]
    if kind in window_actions:
        window_actions[kind]()
        ack()
    elif kind == "quit":
        ack()
        win.close()
    else:
        clipboard_request(win, loop, data, ack)


def build(loop):
    # No Gtk.Application: harness windows must not need a session bus.
    win = Adw.Window(title=TITLE)
    if confirm_log := os.environ.get("TUNA_TEST_CONFIRM_CLOSE"):
        def confirm_note(line):
            with open(confirm_log, "a") as log:
                log.write(line + "\n")

        discarded = [False]

        def answered(dialog, result):
            try:
                choice = dialog.choose_finish(result)
            except GLib.Error:
                choice = 0
            if choice == 1:
                confirm_note("discard")
                discarded[0] = True
                win.close()
            else:
                confirm_note("cancel")

        def close_request(*_):
            confirm_note("close-request")
            if discarded[0]:
                loop.quit()
                return False
            dialog = Gtk.AlertDialog(
                message="Save changes?",
                detail="Unsaved changes will be lost.",
                buttons=["Cancel", "Close Without Saving"],
                cancel_button=0,
                default_button=0,
                modal=True,
            )
            dialog.choose(win, None, answered)
            confirm_note("dialog")
            return True

        win.connect("close-request", close_request)
    else:
        win.connect("close-request", lambda *_: loop.quit() or False)
    width, height = (int(n) for n in os.environ.get("TUNA_TEST_SIZE", "640x420").split("x"))
    win.set_default_size(width, height)
    css = Gtk.CssProvider()
    css.load_from_string(f".tuna-test {{ background: {COLOR}; color: white; }}")
    Gtk.StyleContext.add_provider_for_display(
        win.get_display(), css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
    )
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    header = Adw.HeaderBar()
    menu = Gtk.MenuButton(icon_name="open-menu-symbolic")
    menu.update_property([Gtk.AccessibleProperty.LABEL], ["Main Menu"])
    pop = Gtk.Popover()
    pop.set_child(Gtk.Label(label="Popover content"))
    menu.set_popover(pop)
    header.pack_end(menu)
    box.append(header)
    label = Gtk.Label(label=TITLE)
    label.add_css_class("title-1")
    label.add_css_class("tuna-test")
    label.set_vexpand(True)
    box.append(label)
    if drag_log := os.environ.get("TUNA_TEST_DRAG"):
        def note(line):
            with open(drag_log, "a") as log:
                log.write(line + "\n")

        source = Gtk.DragSource(actions=Gdk.DragAction.COPY)
        source.set_content(Gdk.ContentProvider.new_for_value(GObject.Value(str, TITLE)))
        source.connect("drag-begin", lambda *_: note("drag-begin"))
        source.connect("drag-end", lambda *_: note("drag-end"))
        source.connect("drag-cancel", lambda _s, _d, reason: note(f"drag-cancel {reason.value_nick}") or False)
        label.add_controller(source)
        target = Gtk.DropTarget.new(GObject.TYPE_STRING, Gdk.DragAction.COPY)
        target.connect("drop", lambda _t, value, _x, _y: note(f"drop {value}") or True)
        label.add_controller(target)
    rows = Gtk.ListBox()
    for i in range(60):
        rows.append(Gtk.Label(label=f"Row {i}"))
    scroller = Gtk.ScrolledWindow(min_content_height=150)
    scroller.set_child(rows)
    box.append(scroller)
    if os.environ.get("TUNA_TEST_BOUNDS_MARKER") == "1":
        # Actual bottom-edge pixels for the scale workarea proof, not a crop.
        marker = Gtk.Box()
        marker.set_size_request(-1, 4)
        marker.add_css_class("tuna-test")
        box.append(marker)
    win.set_content(box)
    if os.environ.get("TUNA_TEST_FIXED") == "1":
        # A fixed-size window: its content asks for exactly the size and
        # the window cannot be resized (xdg min size = max size).
        box.set_size_request(width, height)
        win.set_resizable(False)
    if scroll_log := os.environ.get("TUNA_TEST_SCROLL_LOG"):
        # Every scroll the window receives, before its widgets: one line
        # "scroll DX DY" per event (scroll handling itself is unchanged).
        scrolls = Gtk.EventControllerScroll(flags=Gtk.EventControllerScrollFlags.BOTH_AXES)
        scrolls.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)

        def scrolled(_controller, dx, dy):
            with open(scroll_log, "a") as log:
                log.write(f"scroll {dx} {dy}\n")
            return False

        scrolls.connect("scroll", scrolled)
        win.add_controller(scrolls)
    if state_log := os.environ.get("TUNA_TEST_STATE_LOG"):
        # Log every xdg_toplevel state change GTK observes (notify::state).
        def record_state(surface, *_args):
            state = surface.get_state()
            flags = [
                name
                for name, flag in (
                    ("maximized", Gdk.ToplevelState.MAXIMIZED),
                    ("fullscreen", Gdk.ToplevelState.FULLSCREEN),
                    ("tiled", Gdk.ToplevelState.TILED),
                    ("top-tiled", Gdk.ToplevelState.TOP_TILED),
                    ("right-tiled", Gdk.ToplevelState.RIGHT_TILED),
                    ("bottom-tiled", Gdk.ToplevelState.BOTTOM_TILED),
                    ("left-tiled", Gdk.ToplevelState.LEFT_TILED),
                )
                if state & flag
            ]
            for name, attr in (
                ("top-resizable", "TOP_RESIZABLE"),
                ("right-resizable", "RIGHT_RESIZABLE"),
                ("bottom-resizable", "BOTTOM_RESIZABLE"),
                ("left-resizable", "LEFT_RESIZABLE"),
            ):
                flag = getattr(Gdk.ToplevelState, attr, None)
                if flag is not None and (state & flag):
                    flags.append(name)
            entry = {
                "flags": flags,
                "width": win.get_width(),
                "height": win.get_height(),
            }
            with open(state_log, "a") as log:
                log.write(json.dumps(entry) + "\n")

        def on_realize(*_args):
            surface = win.get_surface()
            if surface is not None:
                surface.connect("notify::state", record_state)
                record_state(surface)

        win.connect("realize", on_realize)
    win.present()
    if request_path := os.environ.get("TUNA_TEST_REQUESTS"):
        handled = [-1]
        choosers = []

        def alert():
            dialog = Gtk.AlertDialog(message="Save changes?", buttons=["Cancel"],
                                     cancel_button=0, modal=True)
            dialog.choose(win, None, lambda d, r: None)

        def chooser():
            # The in-process chooser: harness windows have no portal.
            dialog = Gtk.FileChooserDialog(title="Choose attachment",
                                           transient_for=win, modal=True)
            dialog.set_default_size(480, 360)
            dialog.add_button("Cancel", Gtk.ResponseType.CANCEL)
            dialog.connect("response", lambda d, _: d.destroy())
            choosers.append(dialog)
            dialog.present()

        def request():
            try:
                data = json.loads(Path(request_path).read_text())
                generation = data["generation"]
                if generation != handled[0]:
                    handled[0] = generation
                    if data["request"] in ("alert", "chooser"):
                        {"alert": alert, "chooser": chooser}[data["request"]]()
                    else:
                        run_request(win, loop, data, request_path)
            except (OSError, ValueError, KeyError):
                pass
            return True
        GLib.timeout_add(50, request)
    if os.environ.get("TUNA_TEST_POPOVER") == "1":
        GLib.timeout_add(1500, lambda: menu.popup() or False)


# Distinct app ids let journeys target each window (xdg_toplevel app_id);
# TUNA_TEST_APP_ID or TUNA_TEST_PRGNAME gives several windows (distinct
# titles) one app.
GLib.set_prgname(
    os.environ.get("TUNA_TEST_APP_ID")
    or os.environ.get("TUNA_TEST_PRGNAME")
    or "tuna-test-" + TITLE.lower()
)
Adw.init()
main_loop = GLib.MainLoop()
build(main_loop)
main_loop.run()
