"""Everything assistive technology can read of a session's text.

As a program, for a bus of the caller's own (AT_SPI_BUS_ADDRESS):
`python3 scripts/lib/tuna_agent/readout.py [--events SECONDS]` prints it, with
what the text widgets announce meanwhile.
"""
import os
import sys
import time
from pathlib import Path

if __package__:
    from .a11y import A, ROOT_BUS, Tree
else:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from tuna_agent.a11y import A, ROOT_BUS, Tree


class Readout:
    """Reads the tree in every way it offers, and hears its text events."""

    def __init__(self, session):
        self.tree = Tree(session)
        self.announced = []
        glib, gio = self.tree.GLib, self.tree.Gio
        self.tree.bus.signal_subscribe(
            None, A + "Event.Object", None, None, None, gio.DBusSignalFlags.NONE,
            lambda _bus, _sender, _path, _interface, member, values, *_: self.announced.append(
                f"{member} {values.unpack()}"))
        # Without a listener GTK announces nothing.
        for args in (("(sass)", ("object:text-changed", [], "")), ("(s)", ("object:text-changed",))):
            try:
                self.tree.bus.call_sync(
                    ROOT_BUS, "/org/a11y/atspi/registry", A + "Registry", "RegisterEvent",
                    glib.Variant(*args), None, gio.DBusCallFlags.NONE, 3000, None)
                break
            except glib.Error:
                continue

    def hear(self, seconds=0.3):
        end = time.monotonic() + seconds
        context = self.tree.GLib.MainContext.default()
        while time.monotonic() < end:
            while context.iteration(False):
                pass
            time.sleep(0.02)

    def nodes(self, root=None):
        """Each node with a text, as (node, the ways it reads)."""
        variant = self.tree.GLib.Variant
        texts = [n for n in (root or self.tree.read()).walk() if "Text" in n.interfaces]
        whole = self.tree.batch([(n, A + "Text", "GetText", variant("(ii)", (0, 65535)))
                                 for n in texts])
        for node, reply in zip(texts, whole):
            text = reply[0] if reply else ""
            offsets = range(min(len(text), 200))
            characters = self.tree.batch([(node, A + "Text", "GetCharacterAtOffset",
                                           variant("(i)", (i,))) for i in offsets])
            lines = self.tree.batch([(node, A + "Text", "GetStringAtOffset",
                                      variant("(iu)", (0, unit))) for unit in range(5)])
            yield node, [text, "".join(chr(c[0]) for c in characters if c and c[0] > 0),
                         *(line[0] for line in lines if line)]

    def everything(self):
        self.hear()
        root = self.tree.read()
        words = [f"{n.role}\t{n.name}\t{n.description}" for n in root.walk()]
        words += [f"{node.role} {node.name}: {ways}" for node, ways in self.nodes(root)]
        return "\n".join(words + self.announced)


if __name__ == "__main__":
    class Bus:
        env = os.environ

    readout = Readout(Bus)
    if sys.argv[1:2] == ["--events"]:
        readout.hear(float(sys.argv[2]))
    print(readout.everything())
