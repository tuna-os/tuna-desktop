#!/usr/bin/env python3
"""D-TOUCHPAD-PINCH-HOLD's fling comparison for tuna-drm-smoke (P-IN-02, #593).

A two-finger scroll that lifts at speed keeps a GtkScrolledWindow coasting
(kinetic scrolling) until friction stops it, and a hold, fingers resting on
the pad again, stops it at once. `problems` decides that from two parts of
the log of `tuna-touchpad-client.py --effects`: a control fling with
nothing after it, and the same fling with two fingers put back down.

    drm_touchpad_fling.py LOG CONTROL HELD

CONTROL and HELD are the line counts of LOG when each fling began. Prints
the measured times and exits 0, or prints what is wrong and exits 1.
tuna-drm-smoke runs it; scripts/tests/test_drm_input_startup.py tests it.
"""
import json
import sys

# The control must coast clearly longer than libinput's 180 ms hold
# timeout, or a hold could never land inside the fling.
KINETIC_MS = 500
# A coasting offset changes every frame; one that has not for this long
# is at rest.
MOVING_MS = 100
# How long after the hold's begin the offset may still change: a frame or
# two at 60 Hz, with room for a slow runner's.
STOP_MS = 50


def measure(records):
    """When the fingers lifted, when a two-finger hold began after that
    (None without one), and the (time, offset) of each change after the
    lift. None when no scroll was lifted from. GDK merges the scroll events
    of a frame, so the stop may be logged before the last scrolled offset."""
    lift = hold = None
    coast = []
    for record in records:
        event = record["event"]
        if event == "offset" and lift is not None:
            coast.append((record["t"], record["y"]))
        elif event == "scroll-stop" and lift is None:
            lift = record["t"]
        elif (event == "touchpad-hold" and record["phase"] == "begin" and record["fingers"] == 2
              and lift is not None and hold is None):
            hold = record["t"]
    return None if lift is None else {"lift": lift, "hold": hold, "coast": coast}


def problems(control, held):
    """What keeps these records from showing that the hold stopped a fling
    which otherwise coasts on; empty when they do."""
    control, held = measure(control), measure(held)
    if control is None:
        return ["the control fling never scrolled and lifted"]
    if held is None:
        return ["the held fling never scrolled and lifted"]
    coasted = control["coast"][-1][0] - control["lift"] if control["coast"] else 0
    if coasted < KINETIC_MS:
        return [f"the control fling coasted {coasted:.0f} ms after the lift, not {KINETIC_MS} ms"]
    if control["coast"][-1][1] <= control["coast"][0][1]:
        return ["the control fling's offset did not grow after the lift"]
    if held["hold"] is None:
        return ["no two-finger hold began after the held fling's lift"]
    found = []
    hold = held["hold"]
    before = [t for t, _ in held["coast"] if t <= hold]
    if not before or hold - before[-1] > MOVING_MS:
        found.append("the held fling was already at rest when the hold began")
    if coasted <= hold - held["lift"] + STOP_MS:
        found.append(f"the control fling was no longer moving {hold - held['lift'] + STOP_MS:.0f} ms "
                     f"after its lift, when the hold had to have stopped the other")
    late = [t for t, _ in held["coast"] if t > hold + STOP_MS]
    if late:
        found.append(f"the offset kept moving until {late[-1] - hold:.0f} ms after the hold began")
    return found


def describe(control, held):
    """The measured times of two flings `problems` found nothing wrong with."""
    control, held = measure(control), measure(held)
    last = held["coast"][-1][0]
    return (f"the control fling coasted {control['coast'][-1][0] - control['lift']:.0f} ms after the lift; "
            f"the hold began {held['hold'] - held['lift']:.0f} ms after it "
            f"and the offset last changed {max(0, last - held['hold']):.0f} ms later")


def main(argv):
    if len(argv) != 4:
        print(__doc__, file=sys.stderr)
        return 2
    with open(argv[1], encoding="utf-8") as stream:
        records = [json.loads(line) for line in stream]
    first, second = int(argv[2]), int(argv[3])
    control, held = records[first:second], records[second:]
    found = problems(control, held)
    print("; ".join(found) if found else describe(control, held))
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
