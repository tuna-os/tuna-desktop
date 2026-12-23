#!/usr/bin/env python3
"""tuna-accent-schema.py adds accent-color and keeps the host's other keys."""
import importlib.util
import shutil
import subprocess
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

SCRIPT = Path(__file__).with_name("tuna-accent-schema.py")
SPEC = importlib.util.spec_from_file_location("tuna_accent_schema", SCRIPT)
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)

ENUMS = """<schemalist>
  <enum id="org.gnome.desktop.GDesktopColorScheme"><value nick="default" value="0"/></enum>
  <enum id="org.gnome.desktop.Unused"><value nick="x" value="0"/></enum>
</schemalist>"""
INTERFACE = """<schemalist gettext-domain="gsettings-desktop-schemas">
  <schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/">
    <key name="color-scheme" enum="org.gnome.desktop.GDesktopColorScheme"><default>'default'</default></key>
    <key name="clock-format" type="s"><default l10n="messages" context="clock">'24h'</default></key>{extra}
  </schema>
</schemalist>"""


class AccentSchema(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.root = Path(self.dir.name)
        (self.root / "org.gnome.desktop.enums.xml").write_text(ENUMS)

    def write(self, extra=""):
        (self.root / "org.gnome.desktop.interface.gschema.xml").write_text(INTERFACE.format(extra=extra))

    def test_adds_the_key_and_keeps_the_rest(self):
        self.write()
        root = MODULE.overlay(self.root)
        keys = {key.get("name"): key for key in root.iter("key")}
        self.assertEqual(set(keys), {"color-scheme", "clock-format", "accent-color"})
        self.assertEqual(keys["accent-color"].findtext("default"), "'blue'")
        ids = {node.get("id") for node in root.iter("enum")}
        self.assertEqual(ids, {keys["color-scheme"].get("enum"), keys["accent-color"].get("enum")})
        self.assertTrue(all(name.startswith(MODULE.PREFIX) for name in ids))
        if shutil.which("glib-compile-schemas"):
            out = self.root / "out"
            out.mkdir()
            ET.ElementTree(root).write(out / "fixture.gschema.xml", encoding="unicode")
            subprocess.run(["glib-compile-schemas", "--strict", out], check=True)

    def test_keeps_a_vendor_override(self):
        self.write()
        (self.root / "10_vendor.gschema.override").write_text(
            "[org.gnome.desktop.interface]\nclock-format = '12h'\n"
            "[org.gnome.desktop.interface:ubuntu]\nclock-format = '24h'\n")
        keys = {key.get("name"): key for key in MODULE.overlay(self.root).iter("key")}
        self.assertEqual(keys["clock-format"].findtext("default"), "'12h'")

    def test_refuses_a_host_that_has_the_key(self):
        self.write('<key name="accent-color" type="s"><default>\'blue\'</default></key>')
        with self.assertRaises(SystemExit):
            MODULE.overlay(self.root)


if __name__ == "__main__":
    unittest.main()
