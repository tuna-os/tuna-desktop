#!/usr/bin/env python3
"""GTK 4 client for tuna-drm-smoke's D-TOUCHPAD-SWIPE (P-IN-02, #593).

A fullscreen window logging what a real toolkit receives from the
compositor while a touchpad is used: one JSON object per line on stdout
for each scroll (GtkEventControllerScroll: deltas, unit, source), each
touchpad gesture event that reaches the client through pointer-gestures
(GDK's TOUCHPAD_SWIPE/PINCH/HOLD with phase and finger count, and a
pinch's scale), and each pointer motion the same event controller sees
(its liveness).

With --effects the window holds a very tall GtkScrolledWindow instead,
for what those gestures do in a toolkit widget (D-TOUCHPAD-PINCH-HOLD):
each change of the vertical offset, the scroll's stop as the fingers lift
and GtkGestureZoom's begin, scale and end. Its records carry "t", this
process's monotonic milliseconds.
"""

import argparse
import json
import sys
import time

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

# Tall enough that no fling reaches the end.
CONTENT_HEIGHT = 200000
GESTURES = {
    Gdk.EventType.TOUCHPAD_SWIPE: "touchpad-swipe",
    Gdk.EventType.TOUCHPAD_PINCH: "touchpad-pinch",
    Gdk.EventType.TOUCHPAD_HOLD: "touchpad-hold",
}


def emit(record):
    print(json.dumps(record), flush=True)


def emit_timed(record):
    emit({**record, "t": round(time.monotonic() * 1000, 1)})


def on_scroll(controller, dx, dy):
    event = controller.get_current_event()
    device = event.get_device() if event else None
    emit(
        {
            "event": "scroll",
            "dx": round(dx, 3),
            "dy": round(dy, 3),
            "unit": controller.get_unit().value_nick,
            "source": device.get_source().value_nick if device else None,
        }
    )
    return True


def on_event(controller, _event, emit=emit):
    # An exception in a signal handler only reaches stderr; log it as a
    # record so an assertion's tail of the log shows it.
    try:
        return log_event(controller, emit)
    except Exception as error:  # noqa: BLE001
        emit({"event": "error", "error": repr(error)})
        return False


def log_event(controller, emit):
    # PyGObject hands the GdkEvent over as None; the controller has it.
    event = controller.get_current_event()
    if event is None:
        return False
    kind = event.get_event_type()
    if kind in GESTURES:
        record = {
            "event": GESTURES[kind],
            "phase": event.get_gesture_phase().value_nick,
            "fingers": event.get_n_fingers(),
        }
        if kind == Gdk.EventType.TOUCHPAD_PINCH:
            record["scale"] = round(event.get_pinch_scale(), 3)
        emit(record)
    elif kind == Gdk.EventType.MOTION_NOTIFY:
        found, x, y = event.get_position()
        emit({"event": "motion", "x": round(x, 1), "y": round(y, 1)} if found else {"event": "motion"})
    return False


def on_effects_event(controller, event):
    current = controller.get_current_event()
    if current is not None and current.get_event_type() == Gdk.EventType.SCROLL and current.is_stop():
        emit_timed({"event": "scroll-stop"})
    return on_event(controller, event, emit_timed)


def scroll_area():
    area = Gtk.DrawingArea(hexpand=True, vexpand=True)
    scroll = Gtk.EventControllerScroll(flags=Gtk.EventControllerScrollFlags.BOTH_AXES)
    scroll.connect("scroll", on_scroll)
    area.add_controller(scroll)
    return area


def effects_area():
    """A kinetic scrolled window that zooms, nothing of ours consuming
    its scrolls."""
    area = Gtk.ScrolledWindow(hexpand=True, vexpand=True, kinetic_scrolling=True)
    area.set_child(Gtk.DrawingArea(height_request=CONTENT_HEIGHT))
    area.get_vadjustment().connect(
        "value-changed", lambda a: emit_timed({"event": "offset", "y": round(a.get_value(), 3)}))
    zoom = Gtk.GestureZoom()
    zoom.connect("begin", lambda _g, _s: emit_timed({"event": "zoom-begin"}))
    zoom.connect("scale-changed", lambda _g, scale: emit_timed({"event": "zoom-scale", "scale": round(scale, 4)}))
    zoom.connect("end", lambda _g, _s: emit_timed({"event": "zoom-end"}))
    zoom.connect("cancel", lambda _g, _s: emit_timed({"event": "zoom-cancel"}))
    area.add_controller(zoom)
    return area


def activate(app, effects):
    window = Gtk.ApplicationWindow(application=app, title="tuna-touchpad-client")
    area = effects_area() if effects else scroll_area()
    legacy = Gtk.EventControllerLegacy()
    if effects:
        # Before the widgets act on, and may consume, the same event.
        legacy.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)
    legacy.connect("event", on_effects_event if effects else on_event)
    window.add_controller(legacy)
    window.set_child(area)

    def mapped(_widget):
        GLib.timeout_add(300, report)

    def report():
        emit({"event": "ready", "width": area.get_width(), "height": area.get_height()})
        return False

    window.connect("map", mapped)
    window.fullscreen()
    window.present()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--effects", action="store_true")
    effects = parser.parse_args().effects
    app = Gtk.Application(application_id="org.tuna.TouchpadProof")
    app.connect("activate", activate, effects)
    return app.run([sys.argv[0]])


if __name__ == "__main__":
    sys.exit(main())
