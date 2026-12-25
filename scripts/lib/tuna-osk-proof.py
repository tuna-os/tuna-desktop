#!/usr/bin/python3
"""Helpers for scripts/tuna-osk-proof (#349).

  tuna-osk-proof.py watch STATE OUT
      Poll the compositor state snapshot every 5 ms until killed (exit 1
      after 1800 s so an orphaned sampler cannot run forever) and
      append one JSON line to OUT whenever what the proof follows
      changes: {"t": CLOCK_MONOTONIC seconds, "osk": [x, y, w, h] of the
      mapped tuna-osk layer or null, "locked", "text_input",
      "focused_app_id"}.
  tuna-osk-proof.py key DUMP WINDOW OX OY NAME
      From a tuna-a11y-dump.py tree, print the global centre "X Y" of
      the showing key button NAME inside the top-level window titled
      WINDOW, whose surface origin is (OX, OY). Exit 1 when absent.
  tuna-osk-proof.py rect DUMP WINDOW OX OY NAME
      As `key`, but print the key's global rectangle "X Y W H".
  tuna-osk-proof.py high-contrast OFF ON AGAIN X Y W H
      OFF, ON and AGAIN are frames of the key at that rectangle with
      high-contrast off, on and off again (G-OSK-HIGH-CONTRAST). Read
      down the middle of its top edge: in ON its fill is lighter inside a
      1px outline it has in neither of the others, and AGAIN is as OFF.
      Exit 1 with the reason otherwise.
  tuna-osk-proof.py first WATCH SINCE PRESENT
      Print the CLOCK_MONOTONIC time of the first watched change at or
      after SINCE where the keyboard layer is mapped (PRESENT=1) or
      unmapped (PRESENT=0); exit 1 when none.
  tuna-osk-proof.py lock-times WATCH SINCE
      Print the first locked and subsequent locked/hidden watcher times
      at or after SINCE; exit 1 without output until both are recorded.
  tuna-osk-proof.py unlock-time WATCH LOCKED
      Print the first unlocked watcher time after LOCKED; exit 1 without
      output until it is recorded.
  tuna-osk-proof.py steady WATCH FROM TO
      Exit 0 when the keyboard layer stayed mapped from FROM to TO
      (every change in between keeps it mapped, and it was mapped at
      FROM); otherwise print the first gap and exit 1.
  tuna-osk-proof.py never WATCH FROM TO
      Exit 0 when no change in [FROM, TO] maps the keyboard layer.
  tuna-osk-proof.py word-delete PROBE FIELD FROM TO
      Check the probe's entry FIELD through a delete key held from FROM
      to TO (#1201) against gnome-shell 51 `KeyboardController.toggleDelete`:
      every change shortens the text from the end, the first
      BACKSPACE_WORD_DELETE_THRESHOLD (50) by one character and the next
      by `_previousWordPosition`'s word, each after the last at least
      KEY_RELEASE_TIMEOUT (50 ms, with 5 ms of slack) later, and nothing
      changes after TO. Prints a summary; exit 1 on the first mismatch.
"""
import itertools
import json
import sys
import time

NAMESPACE = "tuna-osk"
BUTTON_ROLES = {"push button", "button", "toggle button"}


def sample(path):
    try:
        with open(path, encoding="utf-8") as fh:
            state = json.load(fh)
    except (OSError, ValueError):
        return None
    osk = next((layer["rect"] for layer in state.get("layers") or []
                if layer.get("namespace") == NAMESPACE), None)
    return {
        "osk": osk,
        "locked": state.get("locked"),
        "text_input": state.get("text_input"),
        "focused_app_id": state.get("focused_app_id"),
    }


def watch(state, out):
    last = None
    end = time.monotonic() + 1800
    while time.monotonic() < end:
        now = sample(state)
        if now is not None and now != last:
            with open(out, "a", encoding="utf-8") as fh:
                fh.write(json.dumps(dict(now, t=time.monotonic())) + "\n")
            last = now
        time.sleep(0.005)
    sys.exit("watch: not stopped within 1800 s")


def key_rect(dump, window, ox, oy, name):
    with open(dump, encoding="utf-8") as fh:
        nodes = json.load(fh)
    inside = None
    for node in nodes:
        depth = node.get("depth", 0)
        if inside is not None and depth <= inside:
            inside = None
        if inside is None:
            if node.get("name") == window and node.get("role") in {"frame", "window"}:
                inside = depth
            continue
        if (node.get("name") == name and node.get("role") in BUTTON_ROLES
                and node.get("showing") and node.get("bounds")):
            x, y, w, h = node["bounds"]
            if w > 0 and h > 0:
                return int(ox) + x, int(oy) + y, w, h
    return None


def key(*args):
    found = key_rect(*args)
    if found is None:
        return 1
    x, y, w, h = found
    print(f"{x + w // 2} {y + h // 2}")
    return 0


def rect(*args):
    found = key_rect(*args)
    if found is None:
        return 1
    print(*found)
    return 0


def key_look(pixel, x, y, width):
    """(fill, outline) luminance down the middle of a key's top edge: inside
    it short of its label, and the brightest at the edge."""
    def luminance(row):
        r, g, b = pixel(x + width // 2, y + row)[:3]
        return 0.299 * r + 0.587 * g + 0.114 * b

    return luminance(5), max(luminance(row) for row in range(-1, 3))


def high_contrast_problem(off, on, again):
    """Why the `key_look`s of one key do not show high contrast switching on
    and off again, or None."""
    if off[1] - off[0] > 10:
        return "it is outlined with high contrast off"
    # #4d4d4d to #646464 is 23.
    if on[0] - off[0] < 15:
        return "high contrast did not lighten its fill"
    # 40% white over #646464 is 62 above it.
    if on[1] - on[0] < 40:
        return "high contrast gave it no outline"
    if any(abs(a - b) > 3 for a, b in zip(off, again)):
        return "it did not return to its look with high contrast off"
    return None


def high_contrast(off, on, again, x, y, width, _height):
    from PIL import Image

    looks = []
    for path in (off, on, again):
        image = Image.open(path).convert("RGB")
        looks.append(key_look(lambda i, j: image.getpixel((i, j)), int(x), int(y), int(width)))
    print(", ".join(f"{state} fill {fill:.0f} edge {edge:.0f}"
                    for state, (fill, edge) in zip(("off", "on", "again"), looks)))
    problem = high_contrast_problem(*looks)
    if problem:
        print(problem)
        return 1
    return 0


def changes(path):
    with open(path, encoding="utf-8") as fh:
        return [json.loads(line) for line in fh if line.strip()]


def first(path, since, present):
    want = present == "1"
    for change in changes(path):
        if change["t"] >= float(since) and (change["osk"] is not None) == want:
            print(f"{change['t']:.6f}")
            return 0
    return 1


def lock_times(path, since):
    since = float(since)
    locked = None
    for change in changes(path):
        if change["t"] < since:
            continue
        if locked is None:
            if change["locked"] is not True:
                continue
            locked = change["t"]
        if change["locked"] is not True:
            return 1
        if change["osk"] is None:
            print(f"{locked!r} {change['t']!r}")
            return 0
    return 1


def unlock_time(path, locked):
    locked = float(locked)
    for change in changes(path):
        if change["t"] > locked and change["locked"] is False:
            print(repr(change["t"]))
            return 0
    return 1


def steady(path, start, end):
    start, end = float(start), float(end)
    mapped = False
    for change in changes(path):
        if change["t"] <= start:
            mapped = change["osk"] is not None
        elif change["t"] <= end and change["osk"] is None:
            print(f"unmapped at {change['t']:.6f}")
            return 1
    if not mapped:
        print(f"not mapped at {start:.6f}")
        return 1
    return 0


def never(path, start, end):
    for change in changes(path):
        if float(start) <= change["t"] <= float(end) and change["osk"] is not None:
            print(f"mapped at {change['t']:.6f}: {change['osk']}")
            return 1
    return 0


# keyboard.js 51.0: BACKSPACE_WORD_DELETE_THRESHOLD, KEY_RELEASE_TIMEOUT.
WORD_DELETE_THRESHOLD = 50
KEY_RELEASE_TIMEOUT = 0.050
# JavaScript's \s (ECMA-262 WhiteSpace and LineTerminator).
JS_SPACE = set("\t\n\v\f\r \u00a0\u1680\u2028\u2029\u202f\u205f\u3000\ufeff"
               + "".join(chr(c) for c in range(0x2000, 0x200b)))


def previous_word_position(before):
    r"""`_previousWordPosition`: upToCursor.search(/\s+\S+\s*$/), or 0."""
    end = len(before)
    while end and before[end - 1] in JS_SPACE:
        end -= 1
    word = end
    while word and before[word - 1] not in JS_SPACE:
        word -= 1
    if word in (0, end):
        return 0
    start = word
    while start and before[start - 1] in JS_SPACE:
        start -= 1
    return start


def word_delete(probe, field, start, end):
    start, end = float(start), float(end)
    texts = [(r["t"], r["text"][field]) for r in changes(probe) if "text" in r]
    before = [text for t, text in texts if t < start]
    if not before:
        print("no text before the hold")
        return 1
    last, last_t = before[-1], None
    steps = []
    for t, text in texts:
        if t < start or text == last:
            continue
        if t > end + 0.5:
            print(f"text changed {t - end:.3f}s after the release: {text!r}")
            return 1
        n = len(steps) + 1
        if not last.startswith(text) or len(text) >= len(last):
            print(f"deletion {n} is no deletion from the end: {last!r} -> {text!r}")
            return 1
        want = 1 if len(steps) < WORD_DELETE_THRESHOLD else \
            len(last) - previous_word_position(last)
        if len(last) - len(text) != want:
            print(f"deletion {n} removed {last[len(text):]!r}, GNOME removes "
                  f"{last[len(last) - want:]!r} from {last!r}")
            return 1
        if last_t is not None and t - last_t < KEY_RELEASE_TIMEOUT - 0.005:
            print(f"deletion {n} came {t - last_t:.3f}s after the last, before "
                  f"KEY_RELEASE_TIMEOUT")
            return 1
        steps.append((t, len(last) - len(text)))
        last, last_t = text, t
    words = len(steps) - WORD_DELETE_THRESHOLD
    if words < 2:
        print(f"{len(steps)} deletions while held: no word-wise deletions to compare")
        return 1
    gaps = [b[0] - a[0] for a, b in itertools.pairwise(steps)]
    print(f"{WORD_DELETE_THRESHOLD} single characters then {words} words "
          f"({[n for _, n in steps[WORD_DELETE_THRESHOLD:]]} characters), "
          f"shortest pause {min(gaps):.3f}s; left {last!r}")
    return 0


def main(argv):
    commands = {"watch": (watch, 2), "key": (key, 5), "first": (first, 3),
                "lock-times": (lock_times, 2), "unlock-time": (unlock_time, 2),
                "steady": (steady, 3), "never": (never, 3),
                "word-delete": (word_delete, 4),
                "rect": (rect, 5), "high-contrast": (high_contrast, 7)}
    if len(argv) < 2 or argv[1] not in commands or len(argv) - 2 != commands[argv[1]][1]:
        print(__doc__, file=sys.stderr)
        return 2
    fn, _ = commands[argv[1]]
    return fn(*argv[2:]) or 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
