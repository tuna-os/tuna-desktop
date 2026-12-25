#!/usr/bin/python3
"""Stands in for ibus-typing-booster in runa/suggestions: IBus starts it by that engine's name.

It suggests what goes on from the letters typed, and commits the one picked, as the real one does.
Unlike that, it never looks at what a field is for: each key it gets is a line in the file of
RUNA_SUGGESTIONS_LOG, so that a check sees what would have been learned.
"""
import os

import gi

gi.require_version("IBus", "1.0")
from gi.repository import GLib, GObject, IBus

WORDS = ["hello", "help", "helm"]
OTHERS = IBus.ModifierType.CONTROL_MASK | IBus.ModifierType.MOD1_MASK | IBus.ModifierType.MOD4_MASK


def log(line):
    with open(os.environ["RUNA_SUGGESTIONS_LOG"], "a", encoding="utf-8") as out:
        out.write(line + "\n")


class Engine(IBus.Engine):
    __gtype_name__ = "RunaSuggestions"

    def __init__(self):
        super().__init__()
        self.typed = ""
        self.words = []

    def show(self):
        self.update_preedit_text(IBus.Text.new_from_string(self.typed), len(self.typed), bool(self.typed))
        self.words = [w for w in WORDS if self.typed and w.startswith(self.typed)]
        table = IBus.LookupTable.new(5, 0, False, False)
        for word in self.words:
            table.append_candidate(IBus.Text.new_from_string(word))
        self.update_lookup_table(table, bool(self.words))

    def commit(self, text):
        self.typed = ""
        self.show()
        self.commit_text(IBus.Text.new_from_string(text))

    def do_process_key_event(self, keyval, _code, state):
        if state & (IBus.ModifierType.RELEASE_MASK | OTHERS):
            return False
        letter = IBus.keyval_to_unicode(keyval)
        log(f"key {letter or keyval}")
        if letter.isalpha():
            self.typed += letter
            self.show()
            return True
        if keyval == IBus.KEY_BackSpace and self.typed:
            self.typed = self.typed[:-1]
            self.show()
            return True
        if self.typed:
            self.commit(self.typed)
        return False

    def do_candidate_clicked(self, index, _button, _state):
        log(f"picked {self.words[index]}")
        self.commit(self.words[index] + " ")

    def do_focus_out(self):
        self.typed = ""
        self.show()


IBus.init()
bus = IBus.Bus()
factory = IBus.Factory.new(bus.get_connection())
factory.add_engine("typing-booster", GObject.type_from_name("RunaSuggestions"))
bus.connect("disconnected", lambda _: loop.quit())
bus.request_name("org.tuna.RunaSuggestions", 0)
loop = GLib.MainLoop()
loop.run()
