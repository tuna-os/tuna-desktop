#!/usr/bin/env python3
"""The flag-on pass of the DRM pointer proofs (#1931, ADR 0015 slice (d)(ii)).

Usage: drm_hw_cursor.py check PID STATE
       drm_hw_cursor.py refusals LOG
       drm_hw_cursor.py combine OUTPUT DUAL DOCK SMOKE

The proofs run once without TUNA_HW_CURSOR and again with it set to 1. The
second pass must not pass for having silently drawn the cursor itself:
`check` fails unless the compositor PID has a `tuna-input` thread and its
state file STATE lists `cursor_planes`, none refused (tuna-drm-smoke's
sessions, which do not require a plane in use: some run at a fractional
scale, where the cursor stays composited). `refusals` fails if the
compositor log LOG has a refused plane call, which `check`, run as a
session starts, would not see. The two multi-output proofs call `problems`
and `refusals` themselves and require a plane in use.

`combine` writes the D-CURSOR-PLANE-LANES line to OUTPUT from the three
passes' own assertions files (tuna-drm-dual, tuna-dock-monitors-proof,
tuna-drm-smoke). It writes nothing and exits 1 unless each has its last
gates and no failed one. The parity ledger reads OUTPUT, never those files,
whose gate ids repeat the flag-off runs'.
"""
import json
from pathlib import Path
import sys

FLAG = "TUNA_HW_CURSOR"
THREAD = "tuna-input"
# Each multi-output proof's own line: a plane was in use, and none refused.
GATE = "D-HW-CURSOR-PLANE"
LANES_GATE = "D-CURSOR-PLANE-LANES"
# The passes in `combine`'s order, with gates that show each one ran through.
PASSES = (
    ("tuna-drm-dual", (GATE, "D-A11Y-DWELL-OUTPUT")),
    ("tuna-dock-monitors-proof", (GATE, "D-DOCK-LIVE")),
    ("tuna-drm-smoke", ("D-HOT-CORNER", "D-HOT-CORNER-RTL", "D-POINTER-SETTINGS")),
)


def flag_on(environ):
    """As the compositor reads it: exactly `1`."""
    return environ.get(FLAG) == "1"


def cursor_plane_lines(pipe):
    """configfs sh lines giving pipe `pipe` a cursor plane (KMS type 2),
    under `$C`, before the device is enabled."""
    return [
        f'mkdir "$C/planes/cursor{pipe}"',
        f'echo 2 > "$C/planes/cursor{pipe}/type"',
        f'ln -s "$C/crtcs/crtc{pipe}" "$C/planes/cursor{pipe}/possible_crtcs"',
    ]


def thread_names(pid, proc="/proc"):
    names = []
    for comm in Path(proc, str(pid), "task").glob("*/comm"):
        try:
            names.append(comm.read_text().strip())
        except OSError:
            pass  # the thread ended while being read
    return names


def problems(threads, state, in_use=True, connector=None):
    """Why this session is not showing what the flag asks for; [] when it
    is. `connector` requires that output's plane to be the one in use."""
    found = []
    if THREAD not in threads:
        found.append(f"no {THREAD} thread among {sorted(set(threads))}")
    planes = state.get("cursor_planes")
    if not planes:
        return found + ["the state file has no cursor_planes"]
    if any(plane["fallback"] == "refused" for plane in planes):
        found.append(f"a cursor plane was refused: {json.dumps(planes)}")
    if in_use and not any(plane["in_use"] and connector in (None, plane["connector"]) for plane in planes):
        where = f" on {connector}" if connector else ""
        found.append(f"no cursor plane is in use{where}: {json.dumps(planes)}")
    return found


def refusals(log):
    """The log's lines of a plane call the kernel refused, after which that
    output draws the cursor for good."""
    return [line for line in log.splitlines() if ": cursor plane " in line and "drawing the cursor" in line]


def combine(output, paths):
    if len(paths) != len(PASSES):
        raise SystemExit(__doc__)
    errors = []
    for path, (name, required) in zip(paths, PASSES):
        try:
            rows = [line.split(maxsplit=2) for line in Path(path).read_text().splitlines() if line.strip()]
        except OSError as error:
            errors.append(f"{name}: {error}")
            continue
        failed = sorted({row[0] for row in rows if row[1:2] != ["pass"]})
        missing = sorted(set(required) - {row[0] for row in rows})
        if failed:
            errors.append(f"{name}: failed {', '.join(failed)}")
        if missing:
            errors.append(f"{name}: no {', '.join(missing)} in {path}")
    if errors:
        raise SystemExit(f"drm_hw_cursor: {LANES_GATE} not passed: {'; '.join(errors)}")
    out = Path(output)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(f"{LANES_GATE} pass with {FLAG}=1 every gate of tuna-drm-dual and tuna-dock-monitors-proof, "
                   "and drm-smoke's hot-corner and pointer-settings sessions, passed on vkms with a tuna-input "
                   "thread, cursor planes and no refused plane call; both multi-output proofs had a plane in use\n")


def main():
    if len(sys.argv) == 4 and sys.argv[1] == "check":
        state = json.loads(Path(sys.argv[3]).read_text())
        found = problems(thread_names(sys.argv[2]), state, in_use=False)
        if found:
            raise SystemExit(f"drm_hw_cursor: {'; '.join(found)}")
    elif len(sys.argv) == 3 and sys.argv[1] == "refusals":
        refused = refusals(Path(sys.argv[2]).read_text(errors="replace"))
        if refused:
            raise SystemExit(f"drm_hw_cursor: {refused[0]}")
    elif len(sys.argv) >= 3 and sys.argv[1] == "combine":
        combine(sys.argv[2], sys.argv[3:])
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    main()
