#!/usr/bin/env python3
"""Write the host's org.gnome.desktop.interface schema plus accent-color.

GNOME 47 added the key; Ubuntu 24.04, the CI runners' host, has GNOME 46's
schemas. Usage: tuna-accent-schema.py OUT.gschema.xml [SCHEMA_DIR]. Every other
key keeps the host's default, vendor overrides included, so only the accent gates see a difference.
"""
import configparser
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

SCHEMA = "org.gnome.desktop.interface"
ACCENTS = ("blue", "teal", "green", "yellow", "orange", "red", "pink", "purple", "slate")
# Own ids: another overlay in the same directory may define GNOME's.
PREFIX = "org.tuna.fixture.interface."


def overlay(directory):
    directory = Path(directory)
    host = ET.parse(directory / f"{SCHEMA}.gschema.xml").getroot()
    schema = next(s for s in host.iter("schema") if s.get("id") == SCHEMA)
    if any(key.get("name") == "accent-color" for key in schema.iter("key")):
        raise SystemExit(f"tuna-accent-schema: {directory} already has accent-color")
    known = {}
    for path in sorted(directory.glob("*.xml")):
        if path.name.endswith((".enums.xml", f"{SCHEMA}.gschema.xml")):
            for kind in ("enum", "flags"):
                for node in ET.parse(path).getroot().iter(kind):
                    known[kind, node.get("id")] = node
    # A vendor override reaches only the host's compiled copy of the schema.
    keys = {key.get("name"): key for key in schema.iter("key")}
    for path in sorted(directory.glob("*.gschema.override")):
        override = configparser.RawConfigParser(strict=False, delimiters=("=",))
        override.read(path)
        for name, value in override.items(SCHEMA) if override.has_section(SCHEMA) else ():
            keys[name].find("default").text = value
    out = ET.Element("schemalist", host.attrib)  # keeps gettext-domain
    used = {}
    for key in schema.iter("key"):
        for kind in ("enum", "flags"):
            if key.get(kind):
                used[kind, key.get(kind)] = known[kind, key.get(kind)]
                key.set(kind, PREFIX + key.get(kind))
    for (_, name), node in sorted(used.items()):
        node.set("id", PREFIX + name)
        out.append(node)
    accent = ET.SubElement(out, "enum", id=PREFIX + "accent")
    for value, nick in enumerate(ACCENTS):
        ET.SubElement(accent, "value", nick=nick, value=str(value))
    key = ET.SubElement(schema, "key", name="accent-color", enum=PREFIX + "accent")
    ET.SubElement(key, "default").text = "'blue'"
    out.append(schema)
    return out


if __name__ == "__main__":
    source = sys.argv[2] if len(sys.argv) > 2 else "/usr/share/glib-2.0/schemas"
    ET.ElementTree(overlay(source)).write(sys.argv[1], encoding="unicode")
