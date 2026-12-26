#!/usr/bin/python3
"""No-GPU controls for the proof steps of five gtk-shell shard failures (#2840)."""
import ast
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

from PIL import Image, ImageDraw

SCRIPTS = Path(__file__).resolve().parents[1]
KEYRING = (SCRIPTS / "lib/tuna-keyring-prompter-proof.sh").read_text()
NOTIFY = (SCRIPTS / "lib/tuna-notify-lock-proof.sh").read_text()
PART_2 = (SCRIPTS / "lib/tuna-gtk-shell-proof-part-2.sh").read_text()
OSK = (SCRIPTS / "tuna-osk-proof").read_text()
EXCLUSION = (SCRIPTS / "tuna-capture-exclusion-proof").read_text()
SHELL_PROOF = (SCRIPTS / "tuna-gtk-shell-proof").read_text()


def function(source, name):
    """A shell function's text, from `name() {` to its closing brace."""
    return re.search(rf"^{name}\(\) \{{.*?^\}}$", source, re.M | re.S).group()


def sh(script, directory):
    return subprocess.run(["sh", "-c", script], cwd=directory, capture_output=True, text=True, timeout=60)


class Scratch(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.dir = Path(directory.name)


@unittest.skipUnless(shutil.which("jq"), "needs jq")
class KeyringCapsLockLayout(Scratch):
    """Where the warning is, as GTK 4.14 and 4.22 report it."""

    def between(self, top, entry_x, button_y=136):
        nodes = [
            {"name": "Confirm Password", "role": "text", "bounds": [entry_x, 100, 311, 43]},
            {"name": "Cancel", "role": "button", "bounds": [0, 100 + button_y, 200, 43]},
            {"name": "Caps lock is on", "role": "label", "bounds": [20, 100 + top, 411, 23]},
        ]
        (self.dir / "dump.json").write_text(json.dumps([n | {"showing": True} for n in nodes]))
        script = (function(KEYRING, "keyring_caps_layout") + "\n" + function(KEYRING, "keyring_caps_between")
                  + '\nkeyring_caps_between 113 "$(keyring_caps_layout dump.json)"')
        return sh(script, self.dir).returncode == 0

    def test_gtk_4_14_reports_the_entry_at_its_content_box(self):
        # CI's "off: 113; on: 136 39 62": 12px of padding down, 9px across.
        self.assertTrue(self.between(39, entry_x=79))

    def test_a_toolkit_reporting_the_border_box(self):
        self.assertTrue(self.between(51, entry_x=70))

    def test_an_overlapping_or_displaced_warning_fails(self):
        self.assertFalse(self.between(39, entry_x=70), "over the entry")
        self.assertFalse(self.between(30, entry_x=79), "over the entry")
        self.assertFalse(self.between(60, entry_x=79), "away from the entry")
        self.assertFalse(self.between(39, entry_x=79, button_y=60), "over the button")
        self.assertFalse(self.between(39, entry_x=90), "an unknown offset")


class NotificationCardPoint(Scratch):
    """nl_card_point against a card drawn as GTK 4.22 drew it, 24px and 18px
    further right and down than its accessible tree put the expand button."""

    def card(self):
        image = Image.new("RGB", (1280, 800), (0x36, 0x36, 0x3A))
        draw = ImageDraw.Draw(image)
        draw.rounded_rectangle((274, 49, 686, 154), 18, fill=(0x54, 0x54, 0x5A))
        for x in (615, 649):
            draw.ellipse((x, 59, x + 27, 86), fill=(110, 110, 115))
            draw.rectangle((x + 8, 69, x + 19, 76), fill=(255, 255, 255))
        image.save(self.dir / "shot.png")
        nodes = [("alert", "Default Card", [263, 38, 413, 106]), ("button", "Expand", [591, 41, 28, 28]),
                 ("button", "Close", [625, 41, 28, 28]), ("label", "Default Card", [263, 72, 387, 21])]
        (self.dir / "tree.json").write_text(json.dumps(
            [{"role": r, "name": n, "bounds": b, "showing": True} for r, n, b in nodes]))

    def point(self, button):
        self.card()
        code = re.search(r"<<'PY'\n(.*?)\nPY\n", function(NOTIFY, "nl_card_point"), re.S).group(1)
        out = subprocess.run([sys.executable, "-c", code, "shot.png", "tree.json", "Default Card", button],
                             cwd=self.dir, capture_output=True, text=True, check=True)
        return tuple(map(int, out.stdout.split()))

    def test_the_expand_button_is_clicked_where_it_is_drawn(self):
        x, y = self.point("Expand")
        self.assertLessEqual(abs(x - 628.5), 1.5)
        self.assertLessEqual(abs(y - 72.5), 1.5)

    def test_the_body_is_clicked_inside_the_card(self):
        x, y = self.point("")
        self.assertTrue(274 < x < 686 and 90 < y < 154, (x, y))

    def test_the_point_is_all_the_function_prints(self):
        # The caller takes it with $(...). CI's was "tuna-a11y-dump: 163
        # nodes from tuna-shell-gtk\n628 72", which clicked at 0,163.
        self.card()
        (self.dir / "tree.json").rename(self.dir / "a11y-notify-expand.json")
        (self.dir / "shot.png").rename(self.dir / "drawn.png")
        (self.dir / "python").write_text(f'''#!/bin/sh
[ "$1" = - ] && exec "{sys.executable}" "$@"
echo "tuna-a11y-dump: 163 nodes from tuna-shell-gtk"
''')
        (self.dir / "python").chmod(0o755)
        script = ('PY=./python ROOT=. ARTIFACTS=.\nscrot() { for a; do f=$a; done; cp drawn.png "$f"; }\n'
                  + function(NOTIFY, "nl_card_point")
                  + '\nprintf %s "$(nl_card_point expand "Default Card" Expand)"')
        out = sh(script, self.dir)
        self.assertRegex(out.stdout, r"\A\d+ \d+\Z", out.stderr)


@unittest.skipUnless(shutil.which("jq"), "needs jq")
class WellbeingDueBanner(Scratch):
    """The Skip gate's wait for the due banner, which opens collapsed: its
    buttons show once Super+N has expanded it."""

    def test_the_due_banner_is_expanded_before_its_buttons_are_read(self):
        loop = PART_2[PART_2.index('SKIPDUE=""\nskip_due_epoch=""'):PART_2.index('[ -n "$skip_due_epoch" ] || fail')]
        script = '''
ARTIFACTS=. WIDTH=1280 HEIGHT=800 WID=1
sleep() { :; }
fail() { echo "$2"; exit 1; }
xdotool() { case "$*" in *super+n*) : >expanded ;; esac; }
showing() { jq -e --arg n "$2" 'any(.[]; .showing and .name == $n)' "$1" >/dev/null; }
wb_a11y_dump() {
    buttons=false; [ -e expanded ] && buttons=true
    printf '[{"name":"Time for an Eyesight Break","role":"label","showing":true},{"name":"Take","role":"button","showing":%s}]' "$buttons" >"$1"
}
''' + loop + '\n[ -n "$SKIPDUE" ]'
        self.assertEqual(sh(script, self.dir).returncode, 0)


class OskProofNamesItsFailure(Scratch):
    def run_proof(self, body):
        (self.dir / "nested.log").write_text("compositor line\n" * 40)
        script = ('set -eu\nLOG=nested.log ASSERTIONS=assertions.txt CSTATE=state.json ARTIFACTS=.\n'
                  'OWNED_XVFB= COMPOSITOR_PID= CLIENT_PID= WATCH_PID= X11_PID= RUN_PRIV=run\n'
                  'osk_motion_restore() { :; }\nsnapshot_state() { :; }\n'
                  + function(OSK, "cleanup") + "\ntrap cleanup EXIT INT TERM\n"
                  + re.search(r"^pass\(\) .*$", OSK, re.M).group() + "\n" + function(OSK, "fail") + "\n" + body)
        return sh(script, self.dir)

    def test_a_failed_check_is_the_last_line(self):
        out = self.run_proof('fail G-OSK-LOCK "stayed mapped"')
        self.assertEqual(out.returncode, 1)
        self.assertIn("G-OSK-LOCK FAIL: stayed mapped", out.stderr)
        self.assertRegex(out.stderr.splitlines()[-1], "exit 1 after: G-OSK-LOCK fail stayed mapped")

    def test_a_command_that_ends_the_proof_is_reported(self):
        out = self.run_proof('pass G-OSK-POPUP-MOTION ok\nfalse')
        self.assertEqual(out.returncode, 1)
        self.assertRegex(out.stderr.splitlines()[-1], "exit 1 after.*G-OSK-POPUP-MOTION pass")

    def test_success_prints_no_failure(self):
        out = self.run_proof("exit 0")
        self.assertEqual((out.returncode, out.stderr), (0, ""))


@unittest.skipUnless(shutil.which("glib-compile-schemas") and shutil.which("gsettings"), "needs GLib tools")
class OskProofReducedMotionSchema(Scratch):
    """CI's schemas predate GNOME 51's reduced-motion key, so `gsettings set`
    ended the OSK proof in G-OSK-POPUP-CLOSE with no failed check."""

    def test_the_key_is_provided_before_the_shell_starts(self):
        block = re.search(r"^if ! gsettings range org\.gnome\.desktop\.a11y\.interface reduced-motion.*?^fi$",
                          OSK, re.M | re.S)
        self.assertIsNotNone(block, "no schema for hosts without reduced-motion")
        self.assertLess(block.start(), OSK.index('"$BIN_DIR/tuna-compositor" --backend'))
        script = f'''set -eu
ROOT="{SCRIPTS.parent}" ARTIFACTS="$PWD"
gsettings() {{
    [ -n "${{GSETTINGS_SCHEMA_DIR:-}}" ] || return 1
    command gsettings "$@"
}}
{block.group()}
command gsettings range org.gnome.desktop.a11y.interface reduced-motion
printf '%s\\n' "$GSETTINGS_SCHEMA_DIR"
'''
        out = sh(script, self.dir)
        self.assertEqual(out.returncode, 0, out.stderr)
        self.assertIn("'reduce'", out.stdout)

    def test_a_setting_that_cannot_be_written_names_its_check(self):
        calls = re.findall(r"^tuna_gsettings_(?:set|reset) .*(?:\n    .*)?", OSK, re.M)
        self.assertEqual(len(calls), 8)
        for call in calls:
            script = ("tuna_gsettings_set() { return 1; }\ntuna_gsettings_reset() { return 1; }\n"
                      'fail() { echo "$1 $2"; exit 1; }\nosk_close_fail() { fail G-OSK-POPUP-CLOSE "$1"; }\n'
                      "set -e\n" + call)
            self.assertRegex(sh(script, self.dir).stdout, "^G-OSK-", call)


class OskProofGateManifest(unittest.TestCase):
    """The gtk-shell job rejects a passed gate the shard manifest leaves out."""

    def test_every_osk_gate_is_in_the_shard_manifest(self):
        manifest = (SCRIPTS / "lib/tuna-proof-shards.manifest").read_text()
        listed = set(re.findall(r"^gtk-shell\tosk/assertions\.txt\t(\S+)$", manifest, re.M))
        # `pass GATE ...`, or a "GATE pass ..." line written directly.
        passed = set(re.findall(r"\bpass (G-[A-Z0-9-]+)|\b(G-[A-Z0-9-]+) pass ", OSK))
        passed = {first or second for first, second in passed}
        self.assertEqual(passed, listed)


class NotificationExpandClick(Scratch):
    """CI's click on the drawn Expand button dismissed the date menu: record
    what the press met, and give the pointer time there before pressing."""

    def test_a_failed_click_leaves_its_evidence(self):
        step = NOTIFY[NOTIFY.index("    # Control: a click on the expand button"):
                      NOTIFY.index('    sleep 1\n    nl_dump activate-expanded G-NOTIFY-LIST-ACTIVATE')]
        helper = re.search(r"^nl_click\(\) \{.*?^\}$", NOTIFY, re.M | re.S)
        script = '''
ARTIFACTS=. WID=7
sleep() { echo sleep >>calls; }
xdotool() {
    echo "xdotool $*" >>calls
    [ "$1" != getmouselocation ] || echo "x:628 y:72 screen:0 window:7"
}
scrot() { for a; do f=$a; done; : >"$f"; }
nl_dump() { : >"a11y-notify-$1.json"; }
nl_card_point() { echo "628 72"; }
nl_until() { return 1; }
fail() { echo "$1 $2"; exit 1; }
''' + (helper.group() if helper else "") + "\n" + step
        out = sh(script, self.dir)
        self.assertIn("did not expand the card", out.stdout, out.stderr)
        calls = (self.dir / "calls").read_text().splitlines()
        move = calls.index("xdotool mousemove --window 7 628 72")
        press = calls.index("xdotool click 1")
        self.assertIn("sleep", calls[move:press])
        record = (self.dir / "notify-lock-activate-expand-pointer.txt").read_text()
        self.assertIn("628 72", record)
        self.assertIn("x:628 y:72", record)
        self.assertTrue((self.dir / "notify-lock-activate-expand-after.png").exists())
        self.assertTrue((self.dir / "a11y-notify-activate-expand-after.json").exists())

    def test_the_compositor_logs_what_each_press_met(self):
        self.assertRegex(SHELL_PROOF, r"(?m)^export TUNA_POINTER_TRACE$")


class CaptureExclusionGeometry(unittest.TestCase):
    """Older GTK and libadwaita draw wider window shadows than the 25px this
    proof was written against; the window that stays must not cover the
    hidden one even so."""

    def setUp(self):
        self.names = {"Image": Image, "WIDTH": 1280, "HEIGHT": 800, "PANEL": 40}
        node = next(n for n in ast.walk(ast.parse(EXCLUSION))
                    if isinstance(n, ast.FunctionDef) and n.name == "hidden_area")
        exec(compile(ast.Module([node], []), "tuna-capture-exclusion-proof", "exec"), self.names)

    def window(self, title, shadow=0):
        size = re.search(rf'open_window\("{title}", "#\w+", "(\d+)x(\d+)"', EXCLUSION)
        w, h = map(int, size.groups())
        x, y = 640 - w // 2, 416 - h // 2
        return {"rect": [x, y, w, h],
                "buffer_rect": [x - shadow, y - shadow, w + 2 * shadow, h + 2 * shadow]}

    def test_wide_shadows_leave_the_hidden_window_to_judge(self):
        mask = self.names["hidden_area"]([self.window("Secret")], self.window("Other", shadow=60))
        self.assertGreater(mask.histogram()[255], 20000)

    def test_a_covered_window_names_the_geometry(self):
        secret = self.window("Secret")
        with self.assertRaisesRegex(AssertionError, "all but covered.*shown.*buffer_rect"):
            self.names["hidden_area"]([secret], {"buffer_rect": [0, 0, 1280, 800]})


if __name__ == "__main__":
    unittest.main()
