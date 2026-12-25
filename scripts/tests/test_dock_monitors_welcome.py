#!/usr/bin/python3
"""The dock-monitors proof records GNOME's welcome dialog as shown (#3102)."""
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest


PROOF = runpy.run_path(str(Path(__file__).resolve().parents[1] / "tuna-dock-monitors-proof"))
SCHEMA = """<schemalist>
  <schema id="org.gnome.shell" path="/org/gnome/shell/">
    <key name="welcome-dialog-last-shown-version" type="s"><default>''</default></key>
  </schema>
</schemalist>
"""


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


if __name__ == "__main__":
    unittest.main()
