#!/usr/bin/python3
"""A real Wayland GTK client records delivered keys and pointer presses."""
import json
import sys
from pathlib import Path
import gi
gi.require_version('Gtk', '4.0')
from gi.repository import Gdk, Gtk, GLib
state = {'keys': [], 'buttons': [], 'touches': []}
output = Path(sys.argv[1])
def save():
    temporary = output.with_suffix(".tmp")
    temporary.write_text(json.dumps(state))
    temporary.replace(output)
def key(_controller, keyval, keycode, _mods):
    state['keys'].append({'keyval': keyval, 'keycode': keycode})
    save()
    return False
def button(gesture, _count, x, y):
    state['buttons'].append({'button': gesture.get_current_button(), 'x': x, 'y': y})
    save()
TOUCH = {Gdk.EventType.TOUCH_BEGIN: 'begin', Gdk.EventType.TOUCH_UPDATE: 'update',
         Gdk.EventType.TOUCH_END: 'end', Gdk.EventType.TOUCH_CANCEL: 'cancel'}
def touch(controller, _event):
    # PyGObject passes the signal's GdkEvent, which is not a GObject, as None.
    event = controller.get_current_event()
    kind = TOUCH.get(event.get_event_type())
    if kind:
        # A cancel has no position.
        ok, x, y = event.get_position()
        state['touches'].append({'type': kind, 'x': x if ok else None, 'y': y if ok else None})
        save()
    return False
def activate(app):
    window = Gtk.ApplicationWindow(application=app, title='Remote Input Proof')
    window.set_default_size(1000, 650)
    entry = Gtk.Entry()
    entry.set_hexpand(True)
    entry.set_vexpand(True)
    window.set_child(entry)
    keys = Gtk.EventControllerKey()
    keys.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)
    keys.connect('key-pressed', key)
    window.add_controller(keys)
    click = Gtk.GestureClick()
    click.set_button(0)
    click.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)
    click.connect('pressed', button)
    window.add_controller(click)
    touches = Gtk.EventControllerLegacy()
    touches.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)
    touches.connect('event', touch)
    window.add_controller(touches)
    window.present()
    entry.grab_focus()
    save()
app = Gtk.Application(application_id='org.tuna.RemoteInputProof')
app.connect('activate', activate)
app.run([])
