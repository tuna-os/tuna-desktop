#!/usr/bin/python3
"""The hotplug job's proofs, and the portal proof's image, record GNOME's
welcome dialog as shown (#3102, #2922)."""
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
PROOF = runpy.run_path(str(ROOT / "scripts/tuna-dock-monitors-proof"))
STRESS = runpy.run_path(str(ROOT / "scripts/tuna-hotplug-stress"))
SCHEMA = """<schemalist>
  <schema id="org.gnome.shell" path="/org/gnome/shell/">
    <key name="welcome-dialog-last-shown-version" type="s"><default>''</default></key>
  </schema>
</schemalist>
"""


def shown_version(env):
    return subprocess.check_output(
        ["gsettings", "get", "org.gnome.shell", "welcome-dialog-last-shown-version"],
        env=env, text=True).strip()


class WelcomeTests(unittest.TestCase):
    def environment(self, directory, schema):
        schemas = Path(directory, "schemas")
        schemas.mkdir()
        if schema:
            (schemas / "org.gnome.shell.gschema.xml").write_text(SCHEMA)
            subprocess.run(["glib-compile-schemas", "--strict", str(schemas)], check=True)
        # No schemas of the host's own.
        return dict(os.environ, GSETTINGS_SCHEMA_DIR=str(schemas), XDG_DATA_DIRS=str(schemas),
                    XDG_DATA_HOME=str(schemas), XDG_CONFIG_HOME=directory, GSETTINGS_BACKEND="keyfile")

    def test_a_fresh_keyfile_is_not_a_first_login(self):
        with tempfile.TemporaryDirectory() as directory:
            env = self.environment(directory, schema=True)
            PROOF["record_welcome_shown"](env)
            shown = subprocess.check_output(
                ["gsettings", "get", "org.gnome.shell", "welcome-dialog-last-shown-version"], env=env, text=True)
            self.assertEqual(shown.strip(), "'99999'")

    def test_a_host_without_gnome_shells_schema_has_no_dialog_to_record(self):
        with tempfile.TemporaryDirectory() as directory:
            PROOF["record_welcome_shown"](self.environment(directory, schema=False))

    def test_the_hotplug_storms_keyfile_is_not_a_first_login(self):
        with tempfile.TemporaryDirectory() as directory:
            env = self.environment(directory, schema=True)
            keyfile = Path(directory, "glib-2.0/settings/keyfile")
            keyfile.parent.mkdir(parents=True)
            keyfile.write_text(STRESS["session_keyfile"]())
            self.assertEqual(shown_version(env), "'99999'")


if __name__ == "__main__":
    unittest.main()
