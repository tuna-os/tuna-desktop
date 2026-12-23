#!/usr/bin/env python3
"""Add GNOME 51's screensaver `restart-enabled` when the host lacks it.

GNOME 51 gates the lock screen's Restart and Power Off rows on
`org.gnome.desktop.screensaver restart-enabled` (gnome-shell 51
`js/misc/systemActions.js`); the shell reads it only when the schema
carries the key, and stays unchanged at its default otherwise
(`crates/shell-gtk/src/power.rs`). Older hosts (Ubuntu noble's
gsettings-desktop-schemas) ship the schema without that key, so the
proof's `tuna_gsettings_set ... restart-enabled true` dies under
`set -e` before G-LOCK-POWER-MENU runs at all.

Like `tuna-keybinding-schema.py`: copy the host's own schema file and
add only the missing key, so every other key, default, range and enum
stays exactly the host's. When the host already carries the key this
writes nothing. Usage: `tuna-screensaver-schema.py <out-dir>`.
"""
import copy
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

from gi.repository import Gio, GLib

SCHEMA_ID = "org.gnome.desktop.screensaver"
KEY = "restart-enabled"
FILENAME = "org.gnome.desktop.screensaver.gschema.xml"


def candidate_dirs(out_dir):
    seen = []
    for raw in (GLib.getenv("GSETTINGS_SCHEMA_DIR") or "").split(":"):
        if raw and Path(raw) != out_dir:
            seen.append(Path(raw))
    for base in GLib.get_system_data_dirs():
        seen.append(Path(base) / "glib-2.0" / "schemas")
    seen.append(Path("/usr/share/glib-2.0/schemas"))
    seen.append(Path("/usr/local/share/glib-2.0/schemas"))
    unique = []
    for directory in seen:
        if directory not in unique:
            unique.append(directory)
    return unique


def find_host_schema(out_dir):
    for directory in candidate_dirs(out_dir):
        path = directory / FILENAME
        if path.is_file():
            return path
    return None


def referenced_types(element):
    """Enum/flags ids the schema's keys reference (`enum="..."`)."""
    ids = []
    for key in element.iter("key"):
        for attr in ("enum", "flags"):
            value = key.get(attr)
            if value and value not in ids:
                ids.append(value)
    return ids


def find_type_definition(host_dir, kind, type_id):
    """The <enum>/<flags> element for `type_id` in the host's schema dir."""
    for path in sorted(host_dir.glob("*.xml")):
        try:
            parsed = ET.parse(path).getroot()
        except ET.ParseError:
            continue
        for element in parsed.iter(kind):
            if element.get("id") == type_id:
                return element
    return None


def main(argv):
    if len(argv) != 2:
        raise SystemExit("usage: tuna-screensaver-schema.py <out-dir>")
    out_dir = Path(argv[1])
    source = Gio.SettingsSchemaSource.get_default()
    schema = source.lookup(SCHEMA_ID, True) if source else None
    if schema is not None and KEY in schema.list_keys():
        raise SystemExit(0)
    host = find_host_schema(out_dir)
    if host is None:
        raise SystemExit(f"no {FILENAME} found on this host")
    tree = ET.parse(host)
    root = tree.getroot()
    element = None
    for candidate in root.iter("schema"):
        if candidate.get("id") == SCHEMA_ID:
            element = candidate
            break
    if element is None:
        raise SystemExit(f"{host} defines no {SCHEMA_ID} schema")
    if any(key.get("name") == KEY for key in element.iter("key")):
        raise SystemExit(0)
    # An enum a key references must be defined in the same directory the
    # fixture compiles in: the host defines these in a sibling file, so
    # copy their definitions into the fixture or glib-compile-schemas
    # ignores the whole file ("not (yet) defined").
    for type_id in referenced_types(element):
        for kind in ("enum", "flags"):
            definition = find_type_definition(host.parent, kind, type_id)
            if definition is not None:
                root.insert(0, copy.deepcopy(definition))
                break
        else:
            raise SystemExit(f"no <enum>/<flags> {type_id} found beside {host}")
    key = ET.SubElement(element, "key", name=KEY, type="b")
    ET.SubElement(key, "default").text = "false"
    ET.SubElement(key, "summary").text = (
        "Whether the lock screen offers Restart and Power Off"
    )
    ET.SubElement(key, "description").text = (
        "GNOME 51 gates the lock screen's Restart and Power Off rows on "
        "this key; the shell shows them only while it is on."
    )
    out_dir.mkdir(parents=True, exist_ok=True)
    tree.write(out_dir / FILENAME, encoding="unicode", xml_declaration=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
