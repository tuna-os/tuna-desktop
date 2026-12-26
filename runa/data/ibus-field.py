"""A text field as IBus sees one: it has the keyboard for as long as this runs. For runa/aids."""
import gi

gi.require_version("IBus", "1.0")
from gi.repository import GLib, IBus

IBus.init()
bus = IBus.Bus()
field = bus.create_input_context("runa-aids")
field.set_capabilities(IBus.Capabilite.FOCUS | IBus.Capabilite.PREEDIT_TEXT)
field.focus_in()
print("focused", flush=True)
GLib.MainLoop().run()
