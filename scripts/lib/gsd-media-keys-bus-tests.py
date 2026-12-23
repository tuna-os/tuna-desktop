#!/usr/bin/env python3
"""Row logic of gsd-media-keys-bus.py; no bus, gsd or compositor needed."""
import importlib.util
import json
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('gsd_bus', HERE / 'gsd-media-keys-bus.py')
bus = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bus)

GSD, SHELL, OTHER = ':1.40', ':1.7', ':1.9'


def call(serial, member, body, sender=GSD, ns=10):
    return {'ns': ns, 'type': 'call', 'serial': serial, 'reply_serial': 0, 'sender': sender,
            'destination': SHELL, 'interface': 'org.gnome.Shell', 'member': member, 'body': body}


def reply(serial, body, to=GSD, kind='return'):
    return {'ns': 11, 'type': kind, 'serial': 900 + serial, 'reply_serial': serial,
            'sender': SHELL, 'destination': to, 'interface': None, 'member': None, 'body': body}


def activated(action, ns):
    return {'ns': ns, 'type': 'signal', 'sender': SHELL, 'interface': 'org.gnome.Shell',
            'member': 'AcceleratorActivated', 'body': [action, {'action-mode': 1}]}


def grab_rows():
    return [
        call(5, 'GrabAccelerators', [[['XF86AudioMicMute', 15, 0], ['XF86AudioPlay', 15, 0],
                                      ['XF86MonBrightnessUp', 15, 0], ['XF86WWW', 1, 0]]]),
        reply(5, [[3, 4, 0, 6]]),
    ]


class GrabTests(unittest.TestCase):
    def test_nonzero_replies_are_live_grabs(self):
        self.assertEqual(bus.live_grabs(grab_rows(), GSD),
                         {'XF86AudioMicMute': 3, 'XF86AudioPlay': 4, 'XF86WWW': 6})

    def test_other_callers_and_unanswered_calls_do_not_count(self):
        rows = grab_rows() + [call(7, 'GrabAccelerators', [[['XF86AudioMute', 1, 0]]])]
        self.assertNotIn('XF86AudioMute', bus.live_grabs(rows, GSD))
        self.assertEqual(bus.live_grabs(grab_rows(), OTHER), {})
        # A reply to another connection's identical serial is not GSD's.
        rows = [grab_rows()[0], reply(5, [[3, 4, 0, 6]], to=OTHER)]
        self.assertEqual(bus.live_grabs(rows, GSD), {})

    def test_error_reply_is_no_grab(self):
        rows = [grab_rows()[0], reply(5, [], kind='error')]
        self.assertEqual(bus.live_grabs(rows, GSD), {})

    def test_ungrab_releases(self):
        rows = grab_rows() + [call(8, 'UngrabAccelerators', [[3, 6]]), reply(8, [True])]
        self.assertEqual(bus.live_grabs(rows, GSD), {'XF86AudioPlay': 4})
        rows = grab_rows() + [call(9, 'UngrabAccelerator', [4])]
        self.assertNotIn('XF86AudioPlay', bus.live_grabs(rows, GSD))

    def test_single_grab(self):
        rows = [call(3, 'GrabAccelerator', ['XF86AudioNext', 1, 0]), reply(3, [12])]
        self.assertEqual(bus.live_grabs(rows, GSD), {'XF86AudioNext': 12})


class RefusalTests(unittest.TestCase):
    """Custom shortcuts: chords released, or refused as already grabbed."""

    def test_refused_is_a_zero_answer_since(self):
        rows = grab_rows()
        self.assertTrue(bus.refused(rows, GSD, 'XF86MonBrightnessUp', 0))
        self.assertFalse(bus.refused(rows, GSD, 'XF86AudioPlay', 0))
        self.assertFalse(bus.refused(rows, OTHER, 'XF86MonBrightnessUp', 0))
        # An earlier refusal says nothing about a later grab.
        self.assertFalse(bus.refused(rows, GSD, 'XF86MonBrightnessUp', 11))

    def test_unanswered_or_failed_grab_is_not_a_refusal(self):
        call_row = grab_rows()[0]
        self.assertFalse(bus.refused([call_row], GSD, 'XF86MonBrightnessUp', 0))
        self.assertFalse(bus.refused([call_row, reply(5, [], kind='error')], GSD, 'XF86MonBrightnessUp', 0))

    def test_single_grab_refusal(self):
        rows = [call(3, 'GrabAccelerator', ['<Super>s', 1, 0]), reply(3, [0])]
        self.assertTrue(bus.refused(rows, GSD, '<Super>s', 0))

    def test_cli_released_and_refused(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / 'bus.jsonl'
            path.write_text(''.join(json.dumps(r) + '\n' for r in grab_rows()))
            self.assertEqual(bus.main(['released', str(path), GSD, 'XF86AudioPlay']), 1)
            self.assertEqual(bus.main(['released', str(path), GSD, '<Super>s', 'XF86MonBrightnessUp']), 0)
            # No witness file proves nothing.
            self.assertEqual(bus.main(['released', str(path) + '.missing', GSD, '<Super>s']), 1)
            self.assertEqual(bus.main(['refused', str(path), GSD, '0', 'XF86MonBrightnessUp']), 0)
            self.assertEqual(bus.main(['refused', str(path), GSD, '0', 'XF86AudioPlay']), 1)


class SignalTests(unittest.TestCase):
    def test_osd_icons_since_from_owner_only(self):
        rows = [
            call(20, 'ShowOSD', [{'icon': 'audio-volume-high-symbolic'}], ns=5),
            call(21, 'ShowOSD', [{'icon': 'microphone-sensitivity-muted-symbolic', 'level': 0.0}], ns=50),
            call(22, 'ShowOSD', [{'icon': 'microphone-sensitivity-high-symbolic'}], sender=OTHER, ns=60),
        ]
        self.assertEqual(bus.osd_icons(rows, GSD, 40), ['microphone-sensitivity-muted-symbolic'])
        self.assertEqual(bus.osd_icons(rows, GSD, 0),
                         ['audio-volume-high-symbolic', 'microphone-sensitivity-muted-symbolic'])

    def test_activations_count_one_action_after_since(self):
        rows = [activated(3, 5), activated(3, 50), activated(4, 51), activated(3, 52)]
        self.assertEqual(bus.activations(rows, 3, 40), 2)
        self.assertEqual(bus.activations(rows, 4, 0), 1)
        self.assertEqual(bus.activations(rows, 6, 0), 0)


class FileTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.dir = Path(self.temp.name)

    def test_torn_jsonl_line_is_skipped(self):
        path = self.dir / 'bus.jsonl'
        path.write_text(json.dumps(grab_rows()[0]) + '\n' + json.dumps(grab_rows()[1]) + '\n{"ns": 1')
        self.assertEqual(len(bus.load_rows(path)), 2)
        self.assertEqual(bus.load_rows(self.dir / 'missing.jsonl'), [])

    def test_cli_grabs_and_osd(self):
        path = self.dir / 'bus.jsonl'
        rows = grab_rows() + [call(30, 'ShowOSD', [{'icon': 'microphone-sensitivity-muted-symbolic'}], ns=70)]
        path.write_text(''.join(json.dumps(r) + '\n' for r in rows))
        self.assertEqual(bus.main(['grabs', str(path), GSD, 'XF86AudioMicMute', 'XF86WWW']), 0)
        self.assertEqual(bus.main(['grabs', str(path), GSD, 'XF86MonBrightnessUp', '--timeout', '0']), 1)
        self.assertEqual(bus.main(['osd', str(path), GSD, '60', 'microphone-sensitivity-muted-symbolic']), 0)
        self.assertEqual(bus.main(['osd', str(path), GSD, '80', 'microphone-sensitivity-muted-symbolic']), 1)

    def nested_log(self, offset_text, rows):
        path = self.dir / 'nested.log'
        lines = [offset_text]
        for row in rows:
            lines.append(bus.DIAGNOSTIC + json.dumps(row))
            lines.append('tuna-shell-gtk: unrelated line')
        path.write_text('\n'.join(lines) + '\n')
        return path, len(offset_text.encode()) + 1

    def test_diagnostics_after_offset(self):
        before = {'actor': 'shell', 'stage': 'media-action', 'details': {'action': 'VolumeUp'}}
        path = self.dir / 'nested.log'
        text = bus.DIAGNOSTIC + json.dumps(before) + '\n'
        path.write_text(text + bus.DIAGNOSTIC + json.dumps(before) + '\n')
        self.assertEqual(bus.native(bus.diagnostics(path, 0)), 2)
        self.assertEqual(bus.native(bus.diagnostics(path, len(text.encode()))), 1)

    def test_forwarded_fired_native(self):
        rows = [
            {'actor': 'shell', 'stage': 'accelerators-send',
             'details': {'write_ok': True, 'media': [[3, 269025202, 0, 15], [1073741825, 269025043, 0, 15]]}},
            {'actor': 'compositor', 'stage': 'media-accelerator-fired',
             'details': {'action': 3, 'keysym': 269025202, 'mods': 0, 'mode': 1}},
            {'actor': 'shell', 'stage': 'accelerators-send',
             'details': {'write_ok': False, 'media': [[7, 269025043, 0, 15]]}},
        ]
        path, offset = self.nested_log('tuna-compositor: earlier', rows)
        diag = bus.diagnostics(path, offset)
        self.assertTrue(bus.forwarded(diag, 3, 0x1008ffb2))
        self.assertFalse(bus.forwarded(diag, 3, 0x1008ff13))
        self.assertFalse(bus.forwarded(diag, 7, 0x1008ff13))
        self.assertEqual(bus.fired(diag, 3), 1)
        self.assertEqual(bus.fired(diag, 4), 0)
        self.assertEqual(bus.native(diag), 0)
        self.assertEqual(bus.main(['forwarded', str(path), str(offset), '3', str(0x1008ffb2)]), 0)
        self.assertEqual(bus.main(['forwarded', str(path), str(offset), '9', str(0x1008ffb2)]), 1)


class JourneyTests(unittest.TestCase):
    """The custom-shortcut journey never takes a stale grab for a new one."""

    # The journey's own waits, with everything they drive stubbed out.
    STUBS = r"""
ARTIFACTS=$1 GSD_DIR=$1 ROOT=$1 PY=false PAM_ON=1 UNLOCK_PASSWORD=x
GSD_OWNER=:1.1 WID=1 WIDTH=100 HEIGHT=100 TUNA_MEDIA_DIAGNOSTICS=$1/diagnostics
mkdir -p "$1/bin"
for stub in tuna_gsettings_set tuna_gsettings_reset gsettings xdotool sleep cstate pass; do
    eval "$stub() { :; }"
done
fail() { echo "fail $*"; exit 1; }
gsd_now() { echo 0; }
gsd_custom_list() { echo "[]"; }
gsd_start() { :; }
gsd_stop() { echo stop; }
gsd_custom_press() { :; }
gsd_custom_quick_settings() { :; }
gsd_bus() {
    case $1 in
        grabs) echo "grabs $4" >&3 ;;
        released) echo "released $4" ;;
    esac
}
gsd_custom_journey
"""

    def waits(self):
        part = (HERE / 'tuna-gtk-shell-proof-part-3.sh').read_text()
        start = part.index('GSD_KEYS=org.gnome.settings-daemon.plugins.media-keys\n')
        journey = part[start:part.index('\ngsd_media_keys_proof() {', start)]
        with tempfile.TemporaryDirectory() as temp:
            script = f'set -eu\nexec 3>&1\n{journey}\nset -- {shlex.quote(temp)}\n{self.STUBS}'
            result = subprocess.run(['sh'], input=script, capture_output=True, text=True, timeout=60)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return [line.split() for line in result.stdout.splitlines()]

    def test_a_chord_is_released_before_its_next_grab_is_awaited(self):
        """`grabs` passes on any live grab, so one still held by the shortcut
        that is losing the chord would pass for the new holder's."""
        held, grabs = set(), 0
        for verb, *chord in self.waits():
            if verb == 'grabs':
                self.assertNotIn(chord[0], held, 'awaited while an earlier grab was still live')
                held.add(chord[0])
                grabs += 1
            elif verb == 'released':
                held.discard(chord[0])
            elif verb == 'stop':
                held.clear()
        self.assertGreater(grabs, 5)
        self.assertEqual(held, set())


if __name__ == '__main__':
    unittest.main()
