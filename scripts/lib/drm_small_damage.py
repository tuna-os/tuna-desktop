#!/usr/bin/env python3
"""The frames an idle and a lightly animating session submit (D-SMALL-DAMAGE).

Usage: drm_small_damage.py idle --state FILE
       drm_small_damage.py busy --state FILE --client-pid PID --client-log FILE
                                --compositor-pid PID --cost FILE
                                --compositor-log FILE

FILE is the compositor's TUNA_COMPOSITOR_STATE, whose rendered_frames counts
submitted frames. "busy" drives tuna-small-damage-client: once it is mapped
and the scene has settled, SIGUSR1 starts its commits, and the frames drawn
from then until it is done are compared with them. Meanwhile
drm_frame_cost.py samples the compositor's CPU time per frame into --cost,
with no threshold.

The compositor runs with TUNA_REDRAW_STATS=1, and its stats lines say which
surfaces committed: only the client may. A line is written with a later
commit, at least WINDOW_S after its window began, so the client makes one
empty commit on SIGUSR2 to close the window its mapping is in, which opens
the judged ones, and another, after the animation, to have the last of them
reported.

All measurements stay inside one minute of the wall clock, so the panel clock
draws and commits nothing in them. Prints one line, or why the gate failed.
"""

import argparse
import json
import os
from pathlib import Path
import re
import signal
import time

import drm_frame_cost

IDLE_S = 5
# The longest a measurement takes from here: the client's 8 s of commits,
# and the settle after them.
BUSY_S = 20
# The frame of the clock's tick is out this long after the minute.
TICK_S = 2
SETTLE_S = 2
TIMEOUT_S = 30
# crates/compositor/src/redraw_stats.rs reports a window this long.
WINDOW_S = 10
# With no commit for longer than that, the next one is sure to report.
QUIET_S = WINDOW_S + 1
CLIENT_APP_ID = "org.tunaos.SmallDamage"
STATS = "tuna-redraw-stats: "
# Fewer frames than this share of the commits, and the window was not shown.
SHOWN = 0.5


class GateError(Exception):
    """The gate failed."""


def clock_wait(now, length):
    """Seconds to wait for a window of `length` s with no minute tick in it."""
    second = now % 60
    if second < TICK_S:
        return TICK_S - second
    return 0 if second + length < 60 else 60 - second + TICK_S


def rendered_frames(state):
    try:
        return int(json.loads(state.read_text())["rendered_frames"])
    except (OSError, ValueError, KeyError, TypeError) as error:
        raise GateError(f"no frame counter in {state}: {error!r}") from error


def done_commits(log):
    """The commit count of the client's complete `DONE <n>` line, or None."""
    try:
        match = re.search(r"^DONE (\d+)\n", log.read_text(errors="replace"), re.MULTILINE)
    except FileNotFoundError:
        return None
    return int(match[1]) if match else None


def judge_idle(frames):
    # One frame may be in flight at either end.
    if not 0 <= frames <= 1:
        raise GateError(f"an idle session drew {frames} frames in {IDLE_S} s")


def judge_busy(commits, frames):
    if commits <= 0 or frames < commits * SHOWN:
        raise GateError(f"only {frames} frames for {commits} commits: the window was not shown")
    if frames > commits + 1:
        raise GateError(f"{frames} frames for {commits} commits: something else was drawn")


def stats_since(log, offset):
    """The complete redraw-stats lines written to the log after offset."""
    text = log.read_bytes()[offset:].decode(errors="replace")
    return "".join(line for line in text.splitlines(True)
                   if line.startswith(STATS) and line.endswith("\n"))


def judge_stats(text, expected):
    """The judged windows' lines: the client made all of their commits."""
    lines = [line for line in text.splitlines(True) if line.startswith(STATS) and line.endswith("\n")]
    if not lines:
        raise GateError("no tuna-redraw-stats line: is TUNA_REDRAW_STATS=1 set?")
    seen = "; ".join(line.strip() for line in lines)
    counted = 0
    for line in lines:
        # After "seconds=" and "frames=", one "name=commits" per surface.
        commits = dict(field.rsplit("=", 1) for field in line[len(STATS):].split()[2:])
        counted += int(commits.pop(CLIENT_APP_ID, 0))
        if commits:
            raise GateError(f"something else committed: {seen}")
    if counted != expected:
        raise GateError(f"{counted} commits of {CLIENT_APP_ID}, expected {expected}: {seen}")


def wait_for(ready, what):
    deadline = time.monotonic() + TIMEOUT_S
    while not ready():
        if time.monotonic() > deadline:
            raise GateError(f"{what} within {TIMEOUT_S} s")
        time.sleep(0.05)


def settle(state):
    """The frame count once it has stood still for SETTLE_S."""
    last = [rendered_frames(state), time.monotonic()]

    def still():
        frames = rendered_frames(state)
        if frames != last[0]:
            last[:] = frames, time.monotonic()
        return time.monotonic() - last[1] >= SETTLE_S

    wait_for(still, "the scene never settled")
    return last[0]


def idle(options):
    time.sleep(clock_wait(time.time(), IDLE_S))
    before = rendered_frames(options.state)
    time.sleep(IDLE_S)
    frames = rendered_frames(options.state) - before
    judge_idle(frames)
    return f"{frames} frames in {IDLE_S} idle seconds"


def poke(options, mark):
    """One empty commit of the client; returns once a window has been
    reported since mark, by it or by an event just before it."""
    os.kill(options.client_pid, signal.SIGUSR2)
    wait_for(lambda: stats_since(options.compositor_log, mark),
             "no tuna-redraw-stats line after a commit")


def busy(options):
    wait_for(lambda: "READY\n" in options.client_log.read_text(errors="replace"), "the client never mapped")
    settle(options.state)
    time.sleep(clock_wait(time.time(), QUIET_S + BUSY_S + QUIET_S))
    time.sleep(QUIET_S)
    # Closes the mapping's window; this commit is the judged window's first.
    poke(options, options.compositor_log.stat().st_size)
    mark = options.compositor_log.stat().st_size
    before = settle(options.state)
    os.kill(options.client_pid, signal.SIGUSR1)
    cost = drm_frame_cost.measure(options.compositor_pid, 4, options.state, options.client_log, "small-damage")
    options.cost.write_text(json.dumps(cost, indent=2) + "\n")
    wait_for(lambda: done_commits(options.client_log) is not None, "the client never finished")
    commits = done_commits(options.client_log)
    frames = settle(options.state) - before
    judge_busy(commits, frames)
    # A window may have ended mid-animation: after this long with no commit,
    # the next one reports whatever is left.
    last = options.compositor_log.stat().st_size
    time.sleep(QUIET_S)
    poke(options, last)
    # The animation's commits and the one that opened the first window.
    judge_stats(stats_since(options.compositor_log, mark), commits + 1)
    return (f"{frames} frames for {commits} small-damage commits, no other surface committing, "
            f"{cost['cpu']['ms_per_client_frame']} ms of compositor CPU per commit (not budgeted)")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("what", choices=("idle", "busy"))
    parser.add_argument("--state", type=Path, required=True)
    parser.add_argument("--client-pid", type=int)
    parser.add_argument("--client-log", type=Path)
    parser.add_argument("--compositor-pid", type=int)
    parser.add_argument("--cost", type=Path)
    parser.add_argument("--compositor-log", type=Path)
    options = parser.parse_args()
    if options.what == "busy" and None in (options.client_pid, options.client_log,
                                           options.compositor_pid, options.cost,
                                           options.compositor_log):
        parser.error("busy takes --client-pid, --client-log, --compositor-pid, --cost "
                     "and --compositor-log")
    try:
        print(idle(options) if options.what == "idle" else busy(options))
    except (GateError, drm_frame_cost.SampleError, OSError) as error:
        raise SystemExit(f"drm_small_damage: {error}")


if __name__ == "__main__":
    main()
