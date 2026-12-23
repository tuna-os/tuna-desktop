#!/usr/bin/env python3
"""The screensaver fixture adds only GNOME 51's `restart-enabled`.

Older hosts ship `org.gnome.desktop.screensaver` without that key, so
G-LOCK-POWER-MENU's `tuna_gsettings_set ... restart-enabled true` dies
under `set -e` before the gate runs. The generator copies the host's
own schema file and adds the one key; every other key, default, range
and enum must survive unchanged.
"""
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
GENERATOR = ROOT / "scripts" / "lib" / "tuna-screensaver-schema.py"

WITHOUT_KEY = """<?xml version="1.0" encoding="UTF-8"?>
<schemalist>
  <schema id="org.gnome.desktop.screensaver" path="/org/gnome/desktop/screensaver/">
    <key name="idle-activation-enabled" type="b">
      <default>true</default>
      <summary>Whether to activate the screensaver when idle</summary>
    </key>
    <key name="lock-delay" type="u">
      <default>0</default>
      <summary>Delay before locking</summary>
    </key>
    <key name="picture-opacity" type="i">
      <range min="0" max="100"/>
      <default>100</default>
      <summary>Opacity of the wallpaper</summary>
    </key>
    <key name="color-shading-type" enum="org.gnome.desktop.GDesktopBackgroundShading">
      <default>'solid'</default>
      <summary>How to shade the background color</summary>
    </key>
  </schema>
</schemalist>
"""

# The host defines the shading enum in a sibling file, as the system
# schema dir does (there it is org.gnome.desktop.enums.xml, not a
# .gschema.xml file): the fixture must carry the definition along, or
# glib-compile-schemas ignores the whole file ("not (yet) defined").
ENUMS = """<?xml version="1.0" encoding="UTF-8"?>
<schemalist>
  <enum id="org.gnome.desktop.GDesktopBackgroundShading">
    <value nick="solid" value="0"/>
    <value nick="horizontal-gradient" value="1"/>
    <value nick="vertical-gradient" value="2"/>
  </enum>
</schemalist>
"""

BACKGROUND = """<?xml version="1.0" encoding="UTF-8"?>
<schemalist>
  <schema id="org.gnome.desktop.background" path="/org/gnome/desktop/background/">
    <key name="picture-uri" type="s">
      <default>''</default>
      <summary>Picture URI</summary>
    </key>
  </schema>
</schemalist>
"""

WITH_KEY = WITHOUT_KEY.replace(
    "</schema>",
    """    <key name="restart-enabled" type="b">
      <default>false</default>
      <summary>Whether the lock screen offers Restart and Power Off</summary>
    </key>
  </schema>""",
)


def compile_schema(directory, xml):
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "org.gnome.desktop.screensaver.gschema.xml").write_text(xml)
    (directory / "org.gnome.desktop.background.gschema.xml").write_text(BACKGROUND)
    (directory / "org.gnome.desktop.enums.xml").write_text(ENUMS)
    subprocess.run(["glib-compile-schemas", str(directory)], check=True,
                   capture_output=True, text=True)


def gsettings(*args, schema_dir):
    env = dict(os.environ, GSETTINGS_SCHEMA_DIR=str(schema_dir))
    return subprocess.run(["gsettings", *args], env=env, check=True,
                          capture_output=True, text=True).stdout


class ScreensaverSchema(unittest.TestCase):
    def test_adds_only_restart_enabled(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "source"
            out = Path(tmp) / "out"
            compile_schema(source, WITHOUT_KEY)
            env = dict(os.environ, GSETTINGS_SCHEMA_DIR=str(source))
            ran = subprocess.run(["python3", str(GENERATOR), str(out)],
                                 env=env, capture_output=True, text=True)
            self.assertEqual(ran.returncode, 0, ran.stderr)
            fixture = out / "org.gnome.desktop.screensaver.gschema.xml"
            self.assertTrue(fixture.is_file())
            # The proof compiles the fixture dir after generating it.
            subprocess.run(["glib-compile-schemas", str(out)], check=True,
                           capture_output=True, text=True)
            keys = gsettings("list-keys", "org.gnome.desktop.screensaver",
                             schema_dir=out).split()
            self.assertIn("restart-enabled", keys)
            for kept in ("idle-activation-enabled", "lock-delay",
                         "picture-opacity", "color-shading-type"):
                self.assertIn(kept, keys)
            self.assertEqual(
                gsettings("get", "org.gnome.desktop.screensaver",
                          "restart-enabled", schema_dir=out).strip(), "false")
            self.assertEqual(
                gsettings("get", "org.gnome.desktop.screensaver",
                          "lock-delay", schema_dir=out).strip(), "uint32 0")
            self.assertIn("100", gsettings(
                "range", "org.gnome.desktop.screensaver", "picture-opacity",
                schema_dir=out))
            self.assertIn("solid", gsettings(
                "range", "org.gnome.desktop.screensaver", "color-shading-type",
                schema_dir=out))

    def test_writes_nothing_when_the_host_already_has_the_key(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "source"
            out = Path(tmp) / "out"
            compile_schema(source, WITH_KEY)
            env = dict(os.environ, GSETTINGS_SCHEMA_DIR=str(source))
            ran = subprocess.run(["python3", str(GENERATOR), str(out)],
                                 env=env, capture_output=True, text=True)
            self.assertEqual(ran.returncode, 0, ran.stderr)
            self.assertFalse(out.exists())


if __name__ == "__main__":
    unittest.main()
