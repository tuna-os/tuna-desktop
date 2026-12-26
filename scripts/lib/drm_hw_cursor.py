#!/usr/bin/env python3
"""The flag-on pass of the DRM pointer proofs (#1931, ADR 0015 slice (d)(ii)).

Usage: drm_hw_cursor.py check PID STATE
       drm_hw_cursor.py refusals LOG
       drm_hw_cursor.py live PID LOG
       drm_hw_cursor.py combine OUTPUT DUAL DOCK STORM SMOKE IDLE SCROLL

The proofs run once without TUNA_HW_CURSOR and again with it set to 1. The
second pass must not pass for having silently drawn the cursor itself:
`check` fails unless the compositor PID has a `tuna-input` thread and its
state file STATE lists `cursor_planes`, none refused (tuna-drm-smoke's
sessions, which do not require a plane in use: some run at a fractional
scale, where the cursor stays composited). `refusals` fails if the
compositor log LOG has a refused plane call, which `check`, run as a
session starts, would not see. The two multi-output proofs and
tuna-hotplug-stress call `problems` and `refusals` themselves and require a
plane in use. `live` is the check of
a session with no state file (tuna-idle-wakeups-proof, and
tuna-scroll-parity-proof through `live_problems`): the thread, and no
refused plane call in the log so far.

`combine` writes the D-CURSOR-PLANE-LANES line to OUTPUT from the six
passes' own assertions files (tuna-drm-dual, tuna-dock-monitors-proof,
tuna-hotplug-stress, tuna-drm-smoke, tuna-idle-wakeups-proof,
tuna-scroll-parity-proof). It writes nothing and exits 1 unless each has its last
gates and no failed one. The parity ledger reads OUTPUT, never those files,
whose gate ids repeat the flag-off runs'.
"""
import json
import os
from pathlib import Path
import sys

FLAG = "TUNA_HW_CURSOR"
THREAD = "tuna-input"
# Each multi-output pass's own line: a plane was in use, and none refused.
GATE = "D-HW-CURSOR-PLANE"
LANES_GATE = "D-CURSOR-PLANE-LANES"
# The passes in `combine`'s order, with gates that show each one ran through.
PASSES = (
    ("tuna-drm-dual", (GATE, "D-A11Y-DWELL-OUTPUT")),
    ("tuna-dock-monitors-proof", (GATE, "D-DOCK-LIVE")),
    ("tuna-hotplug-stress", (GATE, "H-LIVE")),
    ("tuna-drm-smoke", ("D-HOT-CORNER", "D-HOT-CORNER-RTL", "D-POINTER-SETTINGS")),
    ("tuna-idle-wakeups-proof", ("D-IDLE-WAKEUPS",)),
    ("tuna-scroll-parity-proof", ("G-SCROLL-PARITY",)),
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


def thread_problems(threads):
    if THREAD in threads:
        return []
    return [f"no {THREAD} thread among {sorted(set(threads))}"]


def live_problems(pid, log, proc="/proc"):
    """`problems` for a session with no state file: the compositor PID has
    the thread, and its log LOG no refused plane call so far."""
    found = thread_problems(thread_names(pid, proc))
    try:
        return found + refusals(Path(log).read_text(errors="replace"))
    except OSError as error:
        return found + [str(error)]


def colour_receipt(environ, pid, log, label, proc="/proc"):
    """The flag-on check of tuna-color-capture-proof's DRM backend, as a
    receipt for its artifacts; None without the flag. The guest's vkms may
    have primary planes only, so no plane need be in use. `problems` lists
    why the session shows nothing of the flag: no thread, a refused call."""
    if not flag_on(environ):
        return None
    found = live_problems(pid, log, proc)
    return {"lifecycle": label, "pid": pid, "flag": f"{FLAG}=1", "thread": THREAD, "problems": found}


def guest_receipt(sample, label, refusals_expected=False):
    """The flag-on check of marlin-vm's integration leg (#1931), as a receipt
    for its artifacts; None unless the guest's session has the flag. `sample`
    is what the guest probe `app-hw-cursor` read: the session's TUNA_HW_CURSOR
    (or None), the PID of its one tuna-compositor (or None), that process's
    thread names, and the journal's lines about the cursor plane. No plane
    need be in use: the guest's virtual GPU may offer none. `refusals_expected`
    is for a compositor on a GPU with no cursor plane at all (std VGA): its
    refused plane call is the fallback working, so the receipt lists those
    lines under "refused" instead of failing on them."""
    if not flag_on({FLAG: sample.get("flag")}):
        return None
    pid = sample.get("pid")
    if pid is None:
        found = ["the session has no single tuna-compositor process"]
    else:
        found = thread_problems(sample.get("threads") or [])
    refused = refusals(sample.get("log") or "")
    receipt = {"lifecycle": label, "pid": pid, "flag": f"{FLAG}=1", "thread": THREAD}
    if refusals_expected:
        receipt["refused"] = refused
    else:
        found += refused
    receipt["problems"] = found
    return receipt


def descendant(pid, argv0, proc="/proc"):
    """PID, or the first process below it, running as `argv0`; None if there
    is none. A session started through sudo is not the process spawned."""
    children = {}
    for stat in Path(proc).glob("[0-9]*/stat"):
        try:
            # The parent follows the state, after the last ")" of the name.
            parent = int(stat.read_text(errors="replace").rsplit(")", 1)[1].split()[1])
        except OSError:
            continue  # the process ended while being read
        children.setdefault(parent, []).append(int(stat.parent.name))
    queue = [pid]
    for current in queue:
        try:
            if Path(proc, str(current), "cmdline").read_bytes().split(b"\0")[0] == os.fsencode(argv0):
                return current
        except OSError:
            pass
        queue += sorted(children.get(current, []))
    return None


def problems(threads, state, in_use=True, connector=None):
    """Why this session is not showing what the flag asks for; [] when it
    is. `connector` requires that output's plane to be the one in use."""
    found = thread_problems(threads)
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
    out.write_text(f"{LANES_GATE} pass with {FLAG}=1 every gate of tuna-drm-dual, tuna-dock-monitors-proof "
                   "and the tuna-hotplug-stress storm, "
                   "drm-smoke's hot-corner and pointer-settings sessions, the idle wakeup budget and scroll "
                   "parity passed on vkms with a tuna-input thread and no refused plane call; all three multi-output "
                   "passes had a plane in use\n")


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
    elif len(sys.argv) == 4 and sys.argv[1] == "live":
        found = live_problems(sys.argv[2], sys.argv[3])
        if found:
            raise SystemExit(f"drm_hw_cursor: {'; '.join(found)}")
    elif len(sys.argv) >= 3 and sys.argv[1] == "combine":
        combine(sys.argv[2], sys.argv[3:])
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    main()
