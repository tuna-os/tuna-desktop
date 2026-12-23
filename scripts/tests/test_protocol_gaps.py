#!/usr/bin/env python3
"""One gap set for P-SY-06 (#588): the version floors G-WAYLAND-INFO enforces,
the gaps table in docs/protocols.md and the ledger row name the same globals.

The row once claimed thirteen missing globals long after all but one were
offered; nothing compared it with the floors.
"""
import importlib.machinery
import importlib.util
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]
loader = importlib.machinery.SourceFileLoader(
    "wayland_info_compare", str(ROOT / "scripts/tuna-wayland-info-compare"))
spec = importlib.util.spec_from_loader(loader.name, loader)
compare = importlib.util.module_from_spec(spec)
loader.exec_module(compare)

REFERENCES = ("gnome51-globals.tsv", "marlin-gnome51-globals.tsv")
# Offered to Xwayland alone, as Mutter: absent from wayland-info, not a gap.
XWAYLAND_ONLY = "zwp_xwayland_keyboard_grab_manager_v1"


def floors(name):
    """interface -> (GNOME version, Tuna Desktop's floor or "missing") per gap."""
    gaps = {}
    for interface, gnome, _, expect in compare.parse_reference(ROOT / "tests/protocols" / name):
        kind, _, arg = expect.partition(":")
        if kind == "min":
            gaps[interface] = (str(gnome), arg)
        elif kind in ("absent", "gap") and interface != XWAYLAND_ONLY:
            gaps[interface] = (str(gnome), "missing")
    return gaps


def documented():
    """The same, from the global rows of docs/protocols.md's gaps table."""
    text = (ROOT / "docs/protocols.md").read_text(encoding="utf-8")
    section = text.split("## Gaps against Mutter", 1)[1].split("\n## ", 1)[0]
    rows = re.findall(r"^\| (\w+) \| (\d+) \| (\d+|missing) \|", section, re.M)
    return {interface: (gnome, tuna) for interface, gnome, tuna in rows}


class OneGapSet(unittest.TestCase):
    def test_both_references_have_the_same_gaps(self):
        self.assertEqual(floors(REFERENCES[0]), floors(REFERENCES[1]))

    def test_the_gaps_table_is_what_the_gate_enforces(self):
        self.assertEqual(documented(), floors(REFERENCES[0]))

    def test_the_ledger_row_names_every_gap_and_no_other_global(self):
        row = (ROOT / "docs/parity/P-SY-06.md").read_text(encoding="utf-8")
        listed = re.search(r"^\*\*Owner:\*\* Global gaps: (.*?)\. ", row, re.M)
        self.assertIsNotNone(listed, "the Owner line must open with 'Global gaps: <list>. '")
        found = dict(re.findall(r"(\w+) \((\d+/\d+|missing)\)", listed.group(1)))
        want = {interface: tuna if tuna == "missing" else f"{tuna}/{gnome}"
                for interface, (gnome, tuna) in floors(REFERENCES[0]).items()}
        self.assertEqual(found, want)


if __name__ == "__main__":
    unittest.main()
