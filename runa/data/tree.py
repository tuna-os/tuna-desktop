#!/usr/bin/python3
"""Compares what Runa tells screen readers with GNOME Shell 51 (tests/a11y/gnome51) and with itself.

Usage: tree.py check|update DUMPS

DUMPS has panel.json, quick-settings.json and overview.json from scripts/lib/tuna-a11y-dump.py. Every
control that GNOME names has to be there with its role and name, in GNOME's order among those of the
bar and among the others. Everything named is compared with tests/a11y/runa too, which `update` writes.
"""
import importlib.machinery
import importlib.util
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
OWN = ROOT / "tests/a11y/runa"


def script(name):
    loader = importlib.machinery.SourceFileLoader(name.replace("-", "_"), str(ROOT / "scripts" / name))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
    loader.exec_module(module)
    return module


sys.dont_write_bytecode = True
baseline, golden = script("tuna-a11y-baseline"), script("tuna-a11y-golden")
BAR = ["toggle button: Activities", "menu: System"]
# Runa names a menu as the GTK shell does.
OTHERWISE = {"push button: Open power profiles menu": "push button: Power Mode Menu"}
# GNOME writes the names of these toggles beside them, in this order; the toggles have none.
TOGGLES = ["Power Mode", "Dark Style", "Do Not Disturb"]
# Only where gnome-settings-daemon is installed.
OPTIONAL = "toggle button: Night Light"


def gnome(stage):
    nodes = json.loads((baseline.FIXTURES / f"{stage}.json").read_text(encoding="utf-8"))["nodes"]
    for node in nodes:
        if node["role"] == "label" and node["name"] in TOGGLES:
            node["role"] = "toggle button"
    return [OTHERWISE.get(control, control) for control in baseline.controls(nodes)]


def in_order(wanted, there):
    """What of `wanted` isn't in `there` after the one before it."""
    missing, at = [], 0
    for control in wanted:
        if control in there[at:]:
            at = there.index(control, at) + 1
        else:
            missing.append(control)
    return missing


def main():
    if len(sys.argv) != 3 or sys.argv[1] not in ("check", "update"):
        sys.exit(__doc__)
    mode, dumps = sys.argv[1], pathlib.Path(sys.argv[2])
    failed = False
    for stage in baseline.STAGES:
        there = golden.normalize(dumps / f"{stage}.json")
        kept = OWN / f"{stage}.txt"
        if mode == "update":
            kept.parent.mkdir(exist_ok=True)
            kept.write_text("\n".join(there) + "\n", encoding="utf-8")
            continue
        wanted = gnome(stage)
        missing = in_order([c for c in wanted if c in BAR], there)
        missing += in_order([c for c in wanted if c not in BAR], there)
        for control in missing:
            print(f"{stage}: not there, or not in GNOME's order: {control}", file=sys.stderr)
        before = kept.read_text(encoding="utf-8").splitlines()
        if OPTIONAL not in there:
            before = [control for control in before if control != OPTIONAL]
        if there != before:
            print(f"{stage}: not as in {kept.relative_to(ROOT)}, but:", *there, sep="\n  ", file=sys.stderr)
        failed |= bool(missing) or there != before
        print(f"{stage}: {len(wanted) - len(missing)} of GNOME's {len(wanted)} controls")
    sys.exit(failed)


if __name__ == "__main__":
    main()
