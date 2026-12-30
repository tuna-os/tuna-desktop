#!/usr/bin/env python3
"""Every part of tuna-gtk-shell-proof can run alone.

--shard N sources part N without the parts before it, so a function that only
another part defines is "not found" there and its gate can never pass. A
shared function belongs in scripts/tuna-gtk-shell-proof, which every shard
loads.
"""
import json
import os
import re
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MAIN = ROOT / "scripts/tuna-gtk-shell-proof"
PARTS = {n: ROOT / f"scripts/lib/tuna-gtk-shell-proof-part-{n}.sh" for n in range(1, 5)}
DEFINITION = re.compile(r"^[ \t]*([a-z_][a-z0-9_]*)\(\)", re.M)


def code(path):
    """The script without its comment lines."""
    return "\n".join(line for line in path.read_text().splitlines() if not line.lstrip().startswith("#"))


def missing(main, parts):
    """(part, function, defining part) for each call that a lone shard cannot resolve."""
    shared = set(DEFINITION.findall(main))
    defined = {n: set(DEFINITION.findall(text)) for n, text in parts.items()}
    found = []
    for n, text in parts.items():
        for other, names in defined.items():
            for name in sorted(names - defined[n] - shared) if other != n else ():
                # In command position: first on its line, or after a separator or a keyword.
                call = rf"(?:^|[;&|({{!]|\b(?:if|then|else|do|until|while)\b)[ \t]*{name}(?=[ \t;)]|$)"
                if re.search(call, text, re.M):
                    found.append((n, name, other))
    return found


def function(name, path=MAIN):
    """The source of one of the main script's functions, or of another part's."""
    return re.search(rf"^{name}\(\) \{{[^\n]*\n.*?^\}}\n", path.read_text(), re.M | re.S).group(0)


class HeldIconPixels(unittest.TestCase):
    """G-DASH-DRAG-FADE's pixel check fails when no icon is drawn (#499)."""

    # Where the gate looks, and an icon there.
    PLACE = ("150.4", "60.2", "35.2")
    ICON = "rectangle 156,64 178,86"

    def seen(self, *draws):
        with tempfile.TemporaryDirectory() as artifacts:
            shot = str(Path(artifacts) / "shot.png")
            paint = [arg for colour, what in draws for arg in ("-fill", colour, "-draw", what)]
            subprocess.run(["convert", "-size", "320x120", "xc:#203040", *paint, shot], check=True)
            helpers = "".join(function(n, PARTS[1]) for n in ("icon_box", "icon_on_screen"))
            script = helpers + 'icon_on_screen "$@"\n'
            return subprocess.run(["sh", "-c", script, "sh", shot, " ".join(self.PLACE)]).returncode == 0

    def test_an_icon_on_a_bare_preview_is_seen(self):
        self.assertTrue(self.seen(("#c0c0c0", self.ICON)))

    def test_a_bare_preview_has_no_icon(self):
        self.assertFalse(self.seen())

    def test_an_uneven_backdrop_is_not_the_icon(self):
        for edge in ("rectangle 0,0 160,119", "rectangle 200,0 319,119"):
            self.assertFalse(self.seen(("#506070", edge)), edge)

    def test_what_hangs_below_the_preview_is_not_read(self):
        self.assertFalse(self.seen(("#506070", "rectangle 140,82 200,119")))


    def test_only_the_icon_can_differ_there(self):
        # A detail under the icon alone looks like one to any comparison, so
        # the gate gives the translucent preview nothing else to show: a
        # window without its list, over a background without a picture.
        gate = PARTS[1].read_text().split("motion_policy Full\n# The held preview", 1)[1]
        gate = gate.split("icon_drawn() {", 1)[0]
        self.assertIn("picture-options none\n", gate)
        self.assertRegex(gate, "export TUNA_TEST_SOLID_BACKGROUND=1\ndash_window Zeta ")


class TourFromOverlay(unittest.TestCase):
    """G-SCROLL-TOUR's failure says what was missing (#3084)."""

    def failure(self, mapped):
        """What the gate fails with, and the key's trail it keeps."""
        with tempfile.TemporaryDirectory() as artifacts:
            log = Path(artifacts) / "nested.log"
            log.write_text("tuna-compositor: accelerator 7 fired, mode 1\n"
                           "tuna-compositor: phase=render_end monotonic_us=1\n"
                           "tuna-shell-gtk: show-keyboard-shortcuts key: mode=1 panel_held=false\n"
                           "tuna-shell-gtk: accelerator 7 dropped: in no grab table\n")
            script = f"""
ARTIFACTS={artifacts}
LOG={log}
log_mark() {{ echo 0; }}
xdotool() {{ :; }}
scrot() {{ echo "scrot $*" >&2; }}
cstate() {{ {"true" if mapped else "false"}; }}
a11y_until() {{ false; }}
notify_fail() {{ echo "$1: $2"; exit 1; }}
{function("tour_from_overlay", PARTS[3])}
tour_from_overlay
"""
            run = subprocess.run(["sh", "-euc", script], capture_output=True, text=True, timeout=30)
            self.assertEqual(run.returncode, 1, run.stderr)
            self.assertIn("scrot ", run.stderr, "a failure keeps a screenshot")
            trail = (Path(artifacts) / "scroll-tour-overlay-keys.log").read_text()
            self.assertIn("accelerator 7 fired", trail)
            self.assertIn("accelerator 7 dropped", trail)
            self.assertIn("show-keyboard-shortcuts key", trail)
            self.assertNotIn("phase=", trail)
            self.assertIn("accelerator 7 dropped", run.stderr, "the job log shows it too")
        return run.stdout.strip()

    def test_an_overlay_that_never_opens(self):
        self.assertEqual(self.failure(mapped=False),
                         "G-SCROLL-TOUR: Super+? did not open the shortcuts overlay "
                         "(since Super+?: key lines 1, open lines 0)")

    def test_an_open_overlay_without_the_button(self):
        self.assertEqual(self.failure(mapped=True),
                         "G-SCROLL-TOUR: the shortcuts overlay does not show Take the Scrolling Tour "
                         "(since Super+?: key lines 1, open lines 0, Keyboard Shortcuts showing , button showing )")


class CastPointer(unittest.TestCase):
    """G-SCREENCAST-POINTER's and G-SCREENSHOT-POINTER's comparison (#590)."""

    def differing(self, one, other):
        with tempfile.TemporaryDirectory() as td:
            for name, pixels in (("one", one), ("other", other)):
                (Path(td) / name).write_bytes(bytes(pixels))
            script = function("cast_differing", PARTS[3]) + f"cast_differing {td}/one {td}/other"
            run = subprocess.run(["sh", "-euc", script], capture_output=True, text=True, timeout=30)
            self.assertEqual(run.returncode, 0, run.stderr)
            return run.stdout.strip()

    def test_only_clear_differences_count(self):
        still = [111] * 2304
        self.assertEqual(self.differing(still, still), "0")
        # VP8 loss, either way.
        self.assertEqual(self.differing(still, [111 + (-1) ** i * 20 for i in range(2304)]), "0")
        # A black arrow with a white outline.
        self.assertEqual(self.differing(still, [0] * 80 + [255] * 60 + still[140:]), "140")

    def test_a_missing_or_short_frame_is_no_match(self):
        still = [111] * 2304
        for one, other in (([], []), (still, []), ([], still), (still, still[:100])):
            self.assertEqual(self.differing(one, other), "unreadable")

    def test_a_region_is_the_last_frame_alone(self):
        # uutils tail (Ubuntu 26.04) can give more than asked from a pipe:
        # three frames for one, which compared as "unreadable" (#3146).
        with tempfile.TemporaryDirectory() as td:
            script = function("cast_region", PARTS[3]) + f"""
ffmpeg() {{
    for out; do :; done
    [ "$out" != - ] || out=/dev/stdout
    printf 'aaaabbbbcccc' >"$out"
}}
tail() {{
    if [ $# = 2 ]; then cat; else command tail "$@"; fi
}}
cast_region video 2 2 0 0 {td}/out
"""
            run = subprocess.run(["sh", "-euc", script], capture_output=True, text=True, timeout=30)
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertEqual((Path(td) / "out").read_text(), "cccc")
            self.assertEqual([f.name for f in Path(td).iterdir()], ["out"])

    def test_the_differing_area_is_named(self):
        with tempfile.TemporaryDirectory() as td:
            still = [111] * 40
            moved = list(still)
            for x, y in ((2, 1), (6, 3), (3, 2)):
                moved[y * 10 + x] = 255
            (Path(td) / "one").write_bytes(bytes(still))
            (Path(td) / "other").write_bytes(bytes(moved))
            script = function("cast_differing_area", PARTS[3]) + \
                f"cast_differing_area {td}/one {td}/other 10 160"
            run = subprocess.run(["sh", "-euc", script], capture_output=True, text=True, timeout=30)
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertEqual(run.stdout.strip(), "x 162..166, y 1..3")

    def open_window(self, after_super_up):
        """pointer_window_open with the compositor state that far after Super+Up."""
        with tempfile.TemporaryDirectory() as td:
            # The unmaximized window already covers the captured area.
            state = {"focused": 7, "focused_app_id": "tuna-test-pointer",
                     "pointer_position": [1, 2],
                     "windows": [{"app_id": "tuna-test-pointer", "rect": [320, 190, 640, 420]}],
                     "size_changes": {"last_seq": 0, "in_flight": [], "history": []}}
            (Path(td) / "state.json").write_text(json.dumps(state))
            state["size_changes"] = after_super_up
            (Path(td) / "after.json").write_text(json.dumps(state))
            script = function("size_change", PARTS[3]) + function("pointer_window_open", PARTS[3]) + f"""
CSTATE={td}/state.json ARTIFACTS={td} ROOT={td} PY=true SOCKET_NAME=x WIDTH=1280 HEIGHT=800
fail() {{ echo "$1: $2"; exit 1; }}
cstate() {{ jq -e "$1" "$CSTATE" >/dev/null; }}
xdotool() {{ cp {td}/after.json "$CSTATE"; }}
pointer_window_open G-X
echo opened
"""
            run = subprocess.run(["sh", "-euc", script], capture_output=True, text=True, timeout=30)
            return run.stdout.strip()

    def test_the_still_window_has_finished_maximizing(self):
        record = {"seq": 1, "window": 7}
        self.assertEqual(self.open_window({"last_seq": 1, "in_flight": [record], "history": []}),
                         "G-X: the still window did not finish maximizing")
        self.assertEqual(self.open_window({"last_seq": 1, "in_flight": [], "history": [record]}),
                         "opened")

    def compare(self, on_bytes):
        """pointer_compare with the crop at the pointer of the "on" recording that long."""
        with tempfile.TemporaryDirectory() as td:
            script = "".join(function(n, PARTS[3]) for n in
                             ("cast_differing", "cast_differing_area", "pointer_compare")) + f"""
cast_w=96 cast_h=80
fail() {{ echo "$1: $2"; exit 1; }}
ffprobe() {{ case "$*" in *nb_read_frames*) echo 7 ;; *) echo 96,80 ;; esac; }}
cast_region() {{
    n=$(($2 * $3))
    case "$6" in *-on-at.gray) n={on_bytes} ;; esac
    head -c "$n" /dev/zero >"$6"
}}
pointer_compare G-X {td}/cast webm
"""
            run = subprocess.run(["sh", "-euc", script], capture_output=True, text=True, timeout=30)
            self.assertEqual(run.returncode, 1, run.stderr)
            return run.stdout.strip().replace(td, "")

    def test_a_recording_without_a_picture_says_so(self):
        self.assertEqual(self.compare(0),
                         "G-X: no picture to compare: /cast-on-at.gray holds 0 of 2304 bytes "
                         "(/cast-on.webm has 7 decoded frames)")
        self.assertEqual(self.compare(2304),
                         "G-X: Show Pointer on and off look the same at the pointer (0 pixels differ)")


class PreviewHoverLeave(unittest.TestCase):
    """G-OVERVIEW-HOVER-FADE's early-hide failure says what it saw (#3146)."""

    def leave(self, hovered, on_leave="", on_hover=""):
        with tempfile.TemporaryDirectory() as td:
            state = Path(td) / "state.json"
            state.write_text('{"previews": [{"id": 4, "rect": [0, 0, 100, 100]}], "preview_hovered": %s}' % hovered)
            (Path(td) / "log").write_text("")
            script = f""". {ROOT}/scripts/lib/tuna-preview-close-proof.sh
CSTATE={state} LOG={td}/log WIDTH=1280 HEIGHT=800 WID=1
fail() {{ echo "$1: $2"; exit 1; }}
pass() {{ echo "$1 pass"; }}
pc_glide() {{ :; }}
pc_log_wait() {{ :; }}
cstate() {{ :; }}
xdotool() {{
    if [ -z "${{hovered_once:-}}" ]; then hovered_once=1; printf '%b' '{on_hover}' >>"$LOG"
    else printf '%b' '{on_leave}' >>"$LOG"; fi
}}
pc_hover_fade 4
"""
            run = subprocess.run(["sh", "-euc", script], capture_output=True, text=True, timeout=30)
            return re.sub(r"\d+ ms after", "N ms after", run.stdout.strip())

    def test_the_failure_names_what_was_early(self):
        early = ("G-OVERVIEW-HOVER-FADE: leaving a preview hid its overlay before the 750 ms idle timeout "
                 "(read N ms after the pointer left: the window is 4, hovered preview %s, fade-outs traced %s; "
                 "overlay trace since the hover began: %s)")
        out = "tuna-shell-gtk: grid-anim preview-overlay out start from=1.0000 ms=200 window=4\\n"
        self.assertEqual(self.leave("null"), early % ("null", 0, "none"))
        self.assertEqual(self.leave(4, out),
                         early % (4, 1, "out start from=1.0000 ms=200 window=4"))
        self.assertEqual(self.leave(4), "G-OVERVIEW-HOVER-FADE pass")

    def test_the_failure_shows_the_overlays_hovered_before_the_leave(self):
        said = "tuna-shell-gtk: grid-anim preview-overlay %s\\n"
        message = self.leave(4, said % "out start from=1.0000 ms=200 window=9",
                             said % "in done window=9" + "unrelated\\n")
        self.assertTrue(message.endswith(
            "overlay trace since the hover began: in done window=9 | out start from=1.0000 ms=200 window=9)"),
            message)


class TextSizeRead(unittest.TestCase):
    """G-A11Y-TEXT-SIZE compares the hint's bounds, taken with $(...) (#3146)."""

    def test_the_bounds_are_all_the_function_prints(self):
        with tempfile.TemporaryDirectory() as td:
            dump = Path(td) / "python"
            dump.write_text("""#!/bin/sh
echo "tuna-a11y-dump: 32 nodes from tuna-shell-gtk"
echo '[{"name": "Press ESC to close", "showing": true, "bounds": [464, 420, 352, 15]}]' >"$3"
""")
            dump.chmod(0o755)
            script = f"PY={dump} ROOT={ROOT} ARTIFACTS={td} text_shell=1\n"
            script += function("a11y_text_size_read", ROOT / "scripts/lib/tuna-a11y-focus-proof.sh")
            script += 'printf %s "$(a11y_text_size_read before)"'
            run = subprocess.run(["sh", "-euc", script], capture_output=True, text=True, timeout=30)
            self.assertEqual(run.stdout, "352 15", run.stderr)


class FailureEvidence(unittest.TestCase):
    """What a failed notification gate leaves behind (#2385)."""

    def run_sh(self, script, tools=()):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            for name, body in tools:
                tool = tmp / name
                tool.write_text(f"#!/bin/sh\n{body}\n")
                tool.chmod(0o755)
            # An aborted shell, then more of the next one's lines than fail prints.
            (tmp / "log").write_text(
                "(tuna-shell-gtk:7): GLib-ERROR **: 12:10:48.768: g_variant_new: expected '(so)'\n"
                "tuna-compositor: shell supervision: ShellExited { code: None }\n"
                + "tuna-shell-gtk: starting\n" * 40)
            (tmp / "state.json").write_text('{"overview_open": true}\n')
            env = {**os.environ, "PATH": f"{tmp}:{os.environ['PATH']}", "GITHUB_ACTIONS": "",
                   "ARTIFACTS": td, "ASSERTIONS": f"{td}/assertions.txt", "LOG": f"{td}/log",
                   "CSTATE": f"{td}/state.json", "ROOT": str(ROOT), "PY": "fake-py"}
            run = subprocess.run(["sh", "-euc", script], env=env, capture_output=True, text=True, timeout=30)
            return run, {f.name: f.read_text() for f in tmp.iterdir() if f.is_file()}

    def test_a_failed_gate_keeps_the_screen_tree_and_state(self):
        script = "".join(map(function, ("annotation_error", "fail", "notify_fail"))) + "notify_fail G-X 'no button'"
        scrot = 'for out; do :; done; echo picture >"$out"'
        run, files = self.run_sh(script, [("scrot", scrot), ("fake-py", 'echo tree >"$3"')])
        self.assertEqual(run.returncode, 1)
        self.assertEqual(files["G-X-fail.png"], "picture\n")
        self.assertEqual(files["G-X-fail-a11y.json"], "tree\n")
        self.assertIn("overview_open", files["G-X-fail-state.json"])
        self.assertEqual(files["assertions.txt"], "G-X fail no button\n")
        # A press that fails because the shell died says so.
        for text in (files["G-X-fail-shell.log"], run.stderr):
            self.assertIn("GLib-ERROR", text)
            self.assertIn("ShellExited", text)
        self.assertNotIn("starting", files["G-X-fail-shell.log"])
        # Evidence that cannot be had does not hide the failure itself.
        run, files = self.run_sh(script, [("scrot", "exit 1"), ("fake-py", "exit 1")])
        self.assertEqual(run.returncode, 1)
        self.assertEqual(files["assertions.txt"], "G-X fail no button\n")
        self.assertIn("G-X FAIL: no button", run.stderr)

    def test_every_notification_gate_keeps_it(self):
        self.assertEqual(re.findall(r"(?<!notify_)fail G-NOTIFY.*", code(PARTS[1])), [])

    def test_a_printed_state_says_what_was_awaited(self):
        run, _ = self.run_sh(function("cstate") + "cstate '.overview_open | not' 'search closed' 0")
        self.assertEqual(run.returncode, 1)
        self.assertRegex(run.stderr, r"\d\d:\d\d:\d\d waiting for search closed; compositor state was:")
        self.assertIn("overview_open", run.stderr)


# A lock screen for G-LOCK-BACKGROUND-COLORS: `px SHOT X Y` answers from the
# settings files in $SETTINGS as the compositor would, with $FAULT's bug.
LOCK_PIXEL = """
import os, sys
x, y = int(sys.argv[2]), int(sys.argv[3])
fault = os.environ["FAULT"]
def key(name, schema="screensaver"):
    with open(f"{os.environ['SETTINGS']}/org.gnome.desktop.{schema}.{name}") as f:
        return f.read().strip().strip("'")
def rgb(name):
    value = key(name, "background" if fault == "desktop-colours" else "screensaver")
    return [int(value[i:i + 2], 16) for i in (1, 3, 5)]
shading = key("color-shading-type")
if fault == "swapped-axes":
    shading = {"horizontal": "vertical", "vertical": "horizontal"}.get(shading, shading)
at = {"horizontal": x / 1280, "vertical": y / 800}.get(shading, 0)
first, last = rgb("primary-color"), rgb("secondary-color")
if fault == "solid-uses-secondary" and shading == "solid":
    first = last
colour = [a + (b - a) * at for a, b in zip(first, last)]
over = fault == "colours-over-picture" and shading == "horizontal"
if fault == "none-ignored" or (key("picture-options") != "none" and not over):
    colour = [0, 255, 0] if key("picture-uri").endswith("green.png") else [9, 9, 9]
print(*(round(c * (1 if fault == "not-dimmed" else 0.65)) for c in colour))
"""


class LockBackgroundColors(unittest.TestCase):
    """G-LOCK-BACKGROUND-COLORS passes a correct lock screen and no other (#365)."""

    ORIGINAL = {
        "background": {"picture-uri": "'file:///desk.png'", "picture-uri-dark": "'file:///dark.png'",
                       "picture-options": "'zoom'", "primary-color": "'#023c88'",
                       "secondary-color": "'#5789ca'", "color-shading-type": "'solid'"},
        "screensaver": {"picture-uri": "'file:///green.png'", "picture-options": "'zoom'",
                        "primary-color": "'#023c88'", "secondary-color": "'#5789ca'",
                        "color-shading-type": "'solid'"},
    }

    def gate(self, fault="", locked=True):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            settings = tmp / "settings"
            settings.mkdir()
            for schema, keys in self.ORIGINAL.items():
                for key, value in keys.items():
                    (settings / f"org.gnome.desktop.{schema}.{key}").write_text(value + "\n")
            (tmp / "pixel.py").write_text(LOCK_PIXEL)
            # Time passes only as it is read, so a failing wait ends at once.
            (tmp / "now").write_text("0\n")
            stubs = f"""
                WIDTH=1280 HEIGHT=800
                gsettings() {{ cat "$SETTINGS/$2.$3"; }}
                tuna_gsettings_set() {{ printf '%s\\n' "$3" >"$SETTINGS/$1.$2"; }}
                scrot() {{ :; }}
                sleep() {{ :; }}
                date() {{ n=$(($(cat "$NOW") + 5)); echo "$n" >"$NOW"; echo "$n"; }}
                px() {{ python3 "$ARTIFACTS/pixel.py" "$@"; }}
                cstate() {{ {"true" if locked else "false"}; }}
                pass() {{ echo "$1 pass"; }}
                fail() {{ echo "$1 fail $2"; exit 1; }}
            """
            names = ("wallpaper_colors_save", "wallpaper_colors_restore", "lock_colors_save", "lock_colors_restore")
            source = "".join(map(function, names)) + "".join(
                function(name, PARTS[4]) for name in ("lock_colors_near", "lock_background_colors_gate"))
            run = subprocess.run(
                ["sh", "-euc", stubs + source + "lock_background_colors_gate"], capture_output=True, text=True, timeout=60,
                env={**os.environ, "ARTIFACTS": td, "SETTINGS": str(settings), "NOW": f"{td}/now", "FAULT": fault})
            after = {schema: {key: (settings / f"org.gnome.desktop.{schema}.{key}").read_text().strip()
                              for key in keys} for schema, keys in self.ORIGINAL.items()}
            return run, after

    def test_a_correct_lock_screen_passes_and_gets_its_settings_back(self):
        run, after = self.gate()
        self.assertEqual((run.returncode, run.stdout), (0, "G-LOCK-BACKGROUND-COLORS pass\n"), run.stderr)
        self.assertEqual(after, self.ORIGINAL)

    def test_a_wrong_lock_screen_fails(self):
        for fault, reason in (
            ("desktop-colours", "did not paint the dimmed primary-color red"),
            ("colours-over-picture", "showed over an opaque picture"),
            ("none-ignored", "picture-options none"),
            ("not-dimmed", "opaque green lock picture did not paint"),
            ("solid-uses-secondary", "did not paint the dimmed primary-color red"),
            ("swapped-axes", "horizontal shading did not run"),
        ):
            with self.subTest(fault):
                run, _ = self.gate(fault)
                self.assertEqual(run.returncode, 1, run.stdout + run.stderr)
                self.assertIn(reason, run.stdout)

    def test_an_unlocked_session_fails(self):
        run, _ = self.gate(locked=False)
        self.assertEqual(run.returncode, 1)
        self.assertIn("did not stay locked", run.stdout)


class LockBackgroundRestart(unittest.TestCase):
    """G-LOCK-BACKGROUND-COLORS-RESTART reads the lock's metadata, not the desktop's."""

    NEW = '{"placement":"scaled","shading":"vertical","primary":[255,255,0],"secondary":[0,255,255]}'
    OLD = '{"placement":"zoom","shading":"solid","primary":[2,60,136],"secondary":[87,137,202]}'

    def published(self, desktop, lock):
        with tempfile.NamedTemporaryFile("w") as drop:
            drop.write(f'file:///a\n#ff0000\n#e62d42\nfile:///b\n{{"version":1,"desktop":{desktop},"lock":{lock}}}\n')
            drop.flush()
            script = function("lock_colors_published") + 'lock_colors_published "$1"'
            return subprocess.run(["sh", "-euc", script, "sh", drop.name], timeout=30).returncode == 0

    def test_only_the_new_lock_settings_count(self):
        self.assertTrue(self.published(self.OLD, self.NEW))
        self.assertFalse(self.published(self.NEW, self.OLD))
        self.assertFalse(self.published(self.OLD, self.OLD))


class CloudDrives(unittest.TestCase):
    """The Cloud Drives proof's folder handler and stand-in service (#2640)."""

    PROOF = ROOT / "scripts/lib/tuna-cloud-drives-proof.sh"

    def test_the_folder_handler_gets_the_uri_it_was_launched_with(self):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            for name in ("bin", "config", "data/applications", "Proof Drive #1 100%"):
                (tmp / name).mkdir(parents=True)
            (tmp / "config/mimeapps.list").write_text("[Default Applications]\n")
            env = {**os.environ, "ARTIFACTS": td, "XDG_DATA_HOME": f"{td}/data", "XDG_CONFIG_HOME": f"{td}/config"}
            subprocess.run(["sh", "-euc", '. "$1"; cloud_drives_handler', "sh", str(self.PROOF)],
                           env=env, check=True, timeout=30)
            uri = (tmp / "Proof Drive #1 100%").as_uri()
            # As the shell does: GIO's default handler for a URI.
            subprocess.run(["gio", "open", uri], env=env, check=True, timeout=30)
            opened = tmp / "cloud-folder-opened"
            deadline = time.monotonic() + 10
            while not (opened.exists() and opened.read_text()) and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertEqual(opened.read_text(), uri + "\n")

    def test_a_failed_gate_leaves_no_stand_in_behind(self):
        empty = "".join(re.findall(r'^[A-Z0-9_]+=""\n', MAIN.read_text(), re.M))
        script = "OWNED_RUNTIME=\n" + empty + function("cleanup") + """
            trap cleanup EXIT
            . "$ROOT/scripts/lib/tuna-cloud-drives-proof.sh"
            ak_open_qs() { :; }
            ak_absent() { :; }
            jq() { :; }
            tuna_gsettings_set() { :; }
            fail() { echo "$1 fail $2"; exit 1; }
            cd_called() { fail "$1" "forced, stand-in $CD_STUB_PID"; }
            cloud_drives_gates
        """
        with tempfile.TemporaryDirectory() as td:
            stub = Path(td) / "stand-in"
            stub.write_text("#!/bin/sh\necho ready\nexec sleep 300\n")
            stub.chmod(0o755)
            env = {**os.environ, "ARTIFACTS": td, "ROOT": str(ROOT), "PY": str(stub), "TUNA_PROOF_SESSION_GRACE": "2"}
            # cleanup removes this directory: never the caller's own.
            env.pop("PIPEWIRE_RUNTIME_DIR", None)
            run = subprocess.run([ROOT / "scripts/lib/tuna-proof-session", "--", "sh", "-euc", script],
                                 env=env, capture_output=True, text=True, timeout=60)
        self.assertEqual(run.returncode, 1, run.stderr)
        self.assertRegex(run.stdout, r"forced, stand-in \d+")
        self.assertNotIn("escaped the proof's cleanup", run.stderr)
        self.assertNotIn("left behind", run.stderr)


class ShardHelpers(unittest.TestCase):
    def test_parts_call_only_their_own_and_shared_functions(self):
        self.assertEqual(missing(code(MAIN), {n: code(p) for n, p in PARTS.items()}), [])

    def test_a_call_into_another_part_is_found(self):
        parts = {1: "wait_for() {\n    :\n}\n", 3: "named() {\n    wait_for a b\n}\n"}
        self.assertEqual(missing("", parts), [(3, "wait_for", 1)])
        self.assertEqual(missing("wait_for() {\n    :\n}\n", parts), [])


if __name__ == "__main__":
    unittest.main()
