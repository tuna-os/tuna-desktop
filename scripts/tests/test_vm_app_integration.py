"""V-SWITCH-MONITOR gate logic on a simulated guest; no VM or QEMU."""
import base64
import copy
import errno
import functools
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import textwrap
import threading
import unittest
import zlib
from unittest import mock
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'lib'))
import vm_app_integration as app  # noqa: E402

FIRST = {'connector': 'Virtual-1', 'builtin': False, 'preferred': [1280, 800], 'current': [1280, 800],
         'modes': [[1280, 800], [1920, 1080], [1024, 768], [800, 600]]}
SECOND = {'connector': 'Virtual-2', 'builtin': False, 'preferred': [1024, 768], 'current': [1024, 768],
          'modes': [[1024, 768], [1920, 1080], [1280, 1024], [800, 600]]}


def logical(x, y, monitors, primary=False, scale=1.0, transform=0):
    return {'x': x, 'y': y, 'scale': scale, 'transform': transform, 'primary': primary, 'monitors': monitors}


def joined():
    return {'monitors': [dict(FIRST), dict(SECOND)],
            'logical': [logical(0, 0, ['Virtual-1'], True), logical(1280, 0, ['Virtual-2'])]}


def mirrored():
    return {'monitors': [dict(FIRST, current=[1920, 1080]), dict(SECOND, current=[1920, 1080])],
            'logical': [logical(0, 0, ['Virtual-1', 'Virtual-2'], True)]}


class Clock:
    """Stands in for the module's time: sleeping advances it at once."""
    def __init__(self):
        self.now = 0.0

    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds

    def time(self):
        return 1_700_000_000 + self.now


class Guest:
    """A two-head guest whose shell follows switchMonitor.js.

    QMP key events drive it like the real popup: the binding with Super held
    opens it on the choice after the one in effect, each further press
    steps, and releasing Super applies the selection through mutter's
    switch config. The flags drop one piece each, as an older or broken
    build would."""
    def __init__(self, opens=True, applies=True, confirms=False, closes_on_step=False):
        self.opens, self.applies, self.confirms, self.closes_on_step = opens, applies, confirms, closes_on_step
        self.held, self.events, self.frames = set(), [], []
        self.selected = None
        self.current = None
        self.display = {'monitors': [dict(FIRST)], 'logical': [logical(0, 0, ['Virtual-1'], True)]}

    # QEMU's side
    def plug(self, connected):
        self.display = joined() if connected else {
            'monitors': [dict(FIRST)], 'logical': [logical(0, 0, ['Virtual-1'], True)]}
        self.current = None

    def cmd(self, command, **arguments):
        assert command == 'input-send-event', command
        (event,) = arguments['events']
        name, down = event['data']['key']['data'], event['data']['down']
        self.events.append((name, down))
        if down:
            self.held.add(name)
        else:
            self.held.discard(name)
        if name == 'p' and down and 'meta_l' in self.held and len(self.display['monitors']) > 1 and self.opens:
            if self.selected is None:
                self.selected = ((app.SWITCH_CHOICES.index(self.current) if self.current else 4) + 1) % 2
            elif self.closes_on_step:
                self.selected = None
            else:
                self.selected = (self.selected + 1) % 2
        if name == 'meta_l' and not down and self.selected is not None:
            choice, self.selected = app.SWITCH_CHOICES[self.selected], None
            if self.applies:
                self.current = choice
                self.display = mirrored() if choice == 'Mirror' else joined()

    def frame(self, path):
        self.frames.append(Path(path).name)

    # the guest agent's side
    def run(self, action, *args, timeout=60):
        if action == 'app-scene':
            layers = [{'namespace': 'tuna-panel', 'rect': [0, 0, 1280, 32]}]
            if self.selected is not None:
                layers.append({'namespace': app.SWITCH_POPUP, 'rect': [440, 300, 400, 200]})
            return {'layers': layers, 'display_config': {'awaiting_confirmation': self.confirms}}
        if action == 'app-display':
            return copy.deepcopy(self.display)
        raise AssertionError(action)

    def close(self):
        pass


class Run(unittest.TestCase):
    def switch(self, guest):
        clock = Clock()
        with tempfile.TemporaryDirectory() as out, \
                mock.patch.object(app, 'time', clock), \
                mock.patch.object(app.Lane, 'set_head',
                                  lambda lane, head, width, height, x=0, y=0: guest.plug(bool(width))):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_switch_monitor()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/switch-monitor.json').read_text())
        return failures, evidence

    def test_gnome_popup_mirrors_then_joins(self):
        guest = Guest()
        failures, evidence = self.switch(guest)
        self.assertEqual(failures, [])
        # Mirror: Super held, P opens on Join Displays, P again, release;
        # then Join Displays is the choice after Mirror: one press.
        self.assertEqual(guest.events, [
            ('meta_l', True), ('p', True), ('p', False), ('p', True), ('p', False), ('meta_l', False),
            ('meta_l', True), ('p', True), ('p', False), ('meta_l', False)])
        self.assertEqual([s['target'] for s in evidence['steps']], ['Mirror', 'Join Displays'])
        self.assertEqual([s['presses'] for s in evidence['steps']], [2, 1])
        self.assertEqual(evidence['steps'][0]['applied'], mirrored())
        self.assertEqual(evidence['steps'][1]['applied'], joined())
        self.assertEqual(evidence['steps'][0]['popup'][0]['namespace'], app.SWITCH_POPUP)
        self.assertEqual(len(evidence['unplugged']['monitors']), 1)
        self.assertIn('switch-monitor-mirror-popup.png', guest.frames)

    def test_a_shell_without_the_popup_fails(self):
        guest = Guest(opens=False)
        failures, evidence = self.switch(guest)
        self.assertEqual(len(failures), 1)
        self.assertIn('Super+P did not open the switch-monitor popup for Mirror', failures[0])
        self.assertEqual(guest.events[-1], ('meta_l', False))
        self.assertNotIn('meta_l', guest.held)
        self.assertEqual(len(evidence['unplugged']['monitors']), 1)

    def test_a_choice_that_changes_nothing_fails(self):
        failures, evidence = self.switch(Guest(applies=False))
        self.assertEqual(len(failures), 1)
        self.assertIn('Mirror never applied', failures[0])
        self.assertIn('2 logical monitors', failures[0])
        self.assertEqual(evidence['steps'][0]['failure']['display'], joined())

    def test_a_choice_asking_to_keep_the_changes_fails(self):
        failures, _ = self.switch(Guest(confirms=True))
        self.assertEqual(failures, ['Mirror asks to keep the changes; the popup applies a temporary configuration'])

    def test_a_popup_gone_before_super_is_released_fails(self):
        failures, _ = self.switch(Guest(closes_on_step=True))
        self.assertEqual(failures, ['the switch-monitor popup closed before Super was released (Mirror)'])

    def test_run_records_every_gate_once(self):
        recorded = []
        guest = Guest()
        with tempfile.TemporaryDirectory() as out, \
                mock.patch('vm_removable_media.run', lambda lane: ['ask: never mounted']), \
                mock.patch('vm_mount_handler.run', lambda lane: ['busy: no dialog']), \
                mock.patch('vm_encrypted_media.run', lambda lane: ['unlock: no dialog']), \
                mock.patch.multiple(
                    app.Lane,
                    app=lambda lane, action, *args, **kwargs: {},
                    run_picker=lambda lane, role: [],
                    run_picker_locked=lambda lane, role, method: [],
                    run_screen_size=lambda lane, multi: [],
                    run_sandbox=lambda lane: [],
                    run_transient=lambda lane: [],
                    run_introspect_x11=lambda lane: ['no X11 window'],
                    run_service_boundary=lambda lane: (['unmeasured'], {}),
                    run_picker_flatpak=lambda lane: ['OpenFile accept: no grant'],
                    run_picker_teardown=lambda lane: ['x11 caller-exit: unmeasured'],
                    run_capture_lock=lambda lane: ['lock-revokes: failed'],
                    run_capture_cast_pixels=lambda lane: ['frame: failed'],
                    run_capture_cast_monitor=lambda lane: ['frame: monitor failed'],
                    run_capture_screenshot=lambda lane: ['escape: failed'],
                    run_capture_screenshot_multi=lambda lane: ['right: failed'],
                    run_capture_screenshot_pointer=lambda lane: ['pointer: failed'],
                    run_capture_screencast=lambda lane: ['screencast: failed'],
                    run_capture_pick_color=lambda lane: ['pick: failed'],
                    run_remote_lock=lambda lane: ['stays-revoked: failed'],
                    run_remote_keysym=lambda lane: ['types: failed'],
                    run_remote_touch=lambda lane: ['touches: failed'],
                    run_remote_clipboard=lambda lane: ['remote-to-local: failed'],
                    run_shortcuts=lambda lane: [],
                    run_switch_monitor=lambda lane: ['Mirror never applied'],
                    run_scale_mixed=lambda lane: [],
                    run_background_outputs=lambda lane: ['spanned: repeated'],
                    run_background_stock=lambda lane: ['light: magenta'],
                    run_picker_outputs=lambda lane: ['x11: dialog off its output'],
                    run_workspaces_settings=lambda lane: ['window not migrated'],
                    run_apps_edges_settings=lambda lane: ['no tile preview'],
                    run_settings_apps=lambda lane: ['Permissions missing'],
                    run_default_handlers=lambda lane: ['no Photos row'],
                    run_ime=lambda lane: ['compose: no preedit'],
                    run_clouddrive_mount=lambda lane: ['defaults: active'],
                    run_shortcut_inhibit=lambda lane: ['deny: granted'],
                    run_viewporter=lambda lane: ['wrong pixel'],
                    run_protocol_clients=lambda lane: ['xdg-dialog: FAIL no dim']):
            app.run(guest, lambda: guest, out, lambda gate, ok, desc: recorded.append((gate, ok, desc)), 'unused')
        self.assertEqual([gate for gate, _, _ in recorded], list(app.GATES))
        self.assertIn(('V-INTROSPECT-X11', False, 'no X11 window'), recorded)
        self.assertEqual(recorded[-32], ('V-PICKER-FLATPAK', False, 'OpenFile accept: no grant'))
        self.assertEqual(recorded[-31], ('V-PICKER-TEARDOWN', False, 'x11 caller-exit: unmeasured'))
        self.assertEqual(recorded[-30], ('V-CAPTURE-LOCK', False, 'lock-revokes: failed'))
        self.assertEqual(recorded[-29], ('V-CAPTURE-CAST-PIXELS', False, 'frame: failed'))
        self.assertEqual(recorded[-28], ('V-CAPTURE-CAST-MONITOR', False, 'frame: monitor failed'))
        self.assertEqual(recorded[-27], ('V-CAPTURE-SCREENSHOT', False, 'escape: failed'))
        self.assertEqual(recorded[-26], ('V-CAPTURE-SCREENSHOT-MULTI', False, 'right: failed'))
        self.assertEqual(recorded[-25], ('V-CAPTURE-SCREENSHOT-POINTER', False, 'pointer: failed'))
        self.assertEqual(recorded[-24], ('V-CAPTURE-SCREENCAST', False, 'screencast: failed'))
        self.assertEqual(recorded[-23], ('V-CAPTURE-PICK-COLOR', False, 'pick: failed'))
        self.assertEqual(recorded[-22], ('V-REMOTE-LOCK', False, 'stays-revoked: failed'))
        self.assertEqual(recorded[-21], ('V-REMOTE-KEYSYM', False, 'types: failed'))
        self.assertEqual(recorded[-20], ('V-REMOTE-TOUCH', False, 'touches: failed'))
        self.assertEqual(recorded[-19], ('V-REMOTE-CLIPBOARD', False, 'remote-to-local: failed'))
        self.assertEqual(recorded[-18][0:2], ('V-GLOBAL-SHORTCUTS', True))
        self.assertEqual(recorded[-17], ('V-SWITCH-MONITOR', False, 'Mirror never applied'))
        self.assertEqual(recorded[-16][0:2], ('V-SCALE-MIXED', True))
        self.assertEqual(recorded[-15], ('V-BACKGROUND-OUTPUTS', False, 'spanned: repeated'))
        self.assertEqual(recorded[-14], ('V-BACKGROUND-STOCK', False, 'light: magenta'))
        self.assertEqual(recorded[-13], ('V-PICKER-OUTPUTS', False, 'x11: dialog off its output'))
        self.assertEqual(recorded[-12], ('V-WORKSPACES-SETTINGS', False, 'window not migrated'))
        self.assertEqual(recorded[-11], ('V-MULTITASKING-SETTINGS-APPS-EDGES', False, 'no tile preview'))
        self.assertEqual(recorded[-10], ('V-SETTINGS-APPS', False, 'Permissions missing'))
        self.assertEqual(recorded[-9], ('V-DEFAULT-HANDLERS', False, 'no Photos row'))
        self.assertEqual(recorded[-8], ('V-REMOVABLE-MEDIA', False, 'ask: never mounted'))
        self.assertEqual(recorded[-7], ('V-MOUNT-HANDLER', False, 'busy: no dialog'))
        self.assertEqual(recorded[-6], ('V-ENCRYPTED-MEDIA', False, 'unlock: no dialog'))
        self.assertEqual(recorded[-5], ('V-CLOUDDRIVE-MOUNT', False, 'defaults: active'))
        self.assertEqual(recorded[-4], ('V-IME', False, 'compose: no preedit'))
        self.assertEqual(recorded[-3], ('V-SHORTCUT-INHIBIT', False, 'deny: granted'))
        self.assertEqual(recorded[-2], ('V-VIEWPORTER', False, 'wrong pixel'))
        self.assertEqual(recorded[-1], ('V-PROTOCOL-CLIENTS', False, 'xdg-dialog: FAIL no dim'))


class Choices(unittest.TestCase):
    def test_presses_follow_the_initial_selection_and_wrap(self):
        # No switch choice in effect counts as after the four.
        self.assertEqual(app.switch_presses('Join Displays', None, False), 1)
        self.assertEqual(app.switch_presses('Mirror', None, False), 2)
        self.assertEqual(app.switch_presses('Join Displays', 'Mirror', False), 1)
        self.assertEqual(app.switch_presses('Mirror', 'Join Displays', False), 1)
        self.assertEqual(app.switch_presses('Mirror', 'Mirror', False), 2)
        # A built-in panel adds External Only and Built-in Only.
        self.assertEqual(app.switch_presses('Join Displays', None, True), 1)
        self.assertEqual(app.switch_presses('Mirror', None, True), 4)
        self.assertEqual(app.switch_presses('Mirror', 'Built-in Only', True), 1)
        self.assertEqual(app.switch_presses('Built-in Only', 'Mirror', True), 3)

    def test_the_popup_is_its_layer_surface(self):
        self.assertTrue(app.popup_open({'layers': [{'namespace': app.SWITCH_POPUP}]}))
        self.assertFalse(app.popup_open({'layers': [{'namespace': 'tuna-switcher'}]}))
        self.assertFalse(app.popup_open({'layers': None}))


class Layouts(unittest.TestCase):
    def test_mirror_mode_is_the_largest_size_every_monitor_offers(self):
        self.assertEqual(app.mirror_mode(joined()), [1920, 1080])
        display = joined()
        display['monitors'][1]['modes'] = [[1024, 768], [800, 600]]
        self.assertEqual(app.mirror_mode(display), [1024, 768])
        display['monitors'][1]['modes'] = [[640, 480]]
        self.assertIsNone(app.mirror_mode(display))

    def test_mirror_is_one_primary_logical_monitor_at_the_common_mode(self):
        self.assertIsNone(app.mirror_problem(mirrored()))
        self.assertIn('2 logical monitors', app.mirror_problem(joined()))
        partial = mirrored()
        partial['logical'][0]['monitors'] = ['Virtual-1']
        self.assertIn('not every monitor', app.mirror_problem(partial))
        moved = mirrored()
        moved['logical'][0]['x'] = 10
        self.assertIn('at 10,0', app.mirror_problem(moved))
        small = mirrored()
        small['monitors'][1]['current'] = [1024, 768]
        self.assertIn("{'Virtual-2': [1024, 768]}", app.mirror_problem(small))
        alone = {'monitors': [dict(FIRST)], 'logical': [logical(0, 0, ['Virtual-1'], True)]}
        self.assertIn('nothing to mirror', app.mirror_problem(alone))

    def test_join_is_side_by_side_at_preferred_modes_primary_first(self):
        self.assertIsNone(app.join_problem(joined()))
        self.assertIn('not one per monitor', app.join_problem(mirrored()))
        overlapping = joined()
        overlapping['logical'][1]['x'] = 0
        overlapping['logical'][1]['y'] = 800
        self.assertIn('not beside the previous at 1280,0', app.join_problem(overlapping))
        secondary_first = joined()
        secondary_first['logical'][0]['primary'], secondary_first['logical'][1]['primary'] = False, True
        self.assertIn('not the first monitor alone', app.join_problem(secondary_first))
        unpreferred = joined()
        unpreferred['monitors'][1]['current'] = [1920, 1080]
        self.assertIn('not its preferred [1024, 768]', app.join_problem(unpreferred))

    def test_join_steps_by_the_logical_width(self):
        three = joined()
        three['monitors'].append({'connector': 'Virtual-3', 'builtin': False, 'preferred': [800, 600],
                                  'current': [800, 600], 'modes': [[800, 600]]})
        # Virtual-1 at scale 2 is 640 wide; Virtual-2 rotated is 768 wide.
        three['logical'] = [logical(0, 0, ['Virtual-1'], True, scale=2.0),
                            logical(640, 0, ['Virtual-2'], transform=1),
                            logical(1408, 0, ['Virtual-3'])]
        self.assertIsNone(app.join_problem(three))
        three['logical'][2]['x'] = 1664
        self.assertIn('Virtual-3 at 1664,0, not beside the previous at 1408,0', app.join_problem(three))


def write_ppm(path, width, height, fill=(20, 40, 60), rects=()):
    buf = bytearray(fill * (width * height))
    for rx, ry, rw, rh, rgb in rects:
        for y in range(max(0, ry), min(height, ry + rh)):
            row = (y * width + max(0, rx)) * 3
            span = max(0, min(width, rx + rw) - max(0, rx))
            buf[row:row + span * 3] = bytes(rgb) * span
    Path(path).write_bytes(f'P6\n# test\n{width} {height}\n255\n'.encode('ascii') + bytes(buf))


class ScaleGuest:
    """Simulated multi-output guest for V-SCALE-MIXED."""
    def __init__(self, *, accept_bad_scale=False, keep_old_scale=False, physical_pointer=False,
                 lose_hotplug_scale=False):
        self.accept_bad_scale = accept_bad_scale
        self.keep_old_scale = keep_old_scale
        self.physical_pointer = physical_pointer
        self.lose_hotplug_scale = lose_hotplug_scale
        self.serial = 1
        self.plugged = False
        self.awaiting = False
        self.pending = None
        self.previous = None
        self.saved = {}
        self.modes = {
            'Virtual-1': {'id': '1280x800@60.000', 'width': 1280, 'height': 800, 'scale': 1.0, 'x': 0},
            'Virtual-2': {'id': '1920x1080@60.000', 'width': 1920, 'height': 1080, 'scale': 1.0, 'x': 1536},
        }
        self.pointer = [100.0, 100.0]
        self.held = set()
        self.moving = None
        self.clients = {}

    def _details(self):
        return [
            {'id': '1920x1080@60.000', 'width': 1920, 'height': 1080, 'refresh': 60.0,
             'preferred_scale': 1.0, 'supported_scales': [1.0, 1.25, 1.5, 2.0],
             'current': False, 'preferred': False},
            {'id': '1280x800@60.000', 'width': 1280, 'height': 800, 'refresh': 60.0,
             'preferred_scale': 1.0, 'supported_scales': [1.0, 1.25],
             'current': True, 'preferred': True},
        ]

    def _display(self):
        mons = ['Virtual-1', 'Virtual-2'] if self.plugged else ['Virtual-1']
        logical = []
        for idx, name in enumerate(mons):
            m = self.modes[name]
            logical.append({'x': m['x'], 'y': 0, 'scale': m['scale'], 'transform': 0,
                            'primary': idx == 0, 'monitors': [name]})
        return {
            'serial': self.serial,
            'monitors': [
                {'connector': name, 'builtin': False, 'modes': [[1920, 1080], [1280, 800]],
                 'preferred': [1280, 800] if name == 'Virtual-1' else [1920, 1080],
                 'current': [self.modes[name]['width'], self.modes[name]['height']],
                 'mode_details': self._details()}
                for name in mons
            ],
            'logical': logical,
        }

    def _scene(self):
        mons = ['Virtual-1', 'Virtual-2'] if self.plugged else ['Virtual-1']
        outputs = []
        for idx, name in enumerate(mons):
            m = self.modes[name]
            lw, lh = round(m['width'] / m['scale']), round(m['height'] / m['scale'])
            outputs.append({'name': name, 'primary': idx == 0, 'rect': [m['x'], 0, lw, lh]})
        layers = [{'namespace': 'tuna-panel', 'rect': [0, 0, outputs[0]['rect'][2], 32]}]
        if self.awaiting:
            layers.append({'namespace': 'tuna-display-change', 'rect': [0, 0, outputs[0]['rect'][2], outputs[0]['rect'][3]]})
        windows = []
        for (role, key), c in self.clients.items():
            windows.append({'id': c['wid'], 'app_id': c['app_id'],
                            'x11_window_id': c['xid'], 'rect': list(c['rect'])})
        return {'outputs': outputs, 'layers': layers, 'windows': windows,
                'pointer_position': list(self.pointer),
                'interactive_move_window': self.moving,
                'display_config': {'awaiting_confirmation': self.awaiting}}

    def _save_xml(self):
        parts = ['<monitors version="2">']
        for key, items in sorted(self.saved.items()):
            parts.append('  <configuration><layoutmode>logical</layoutmode>')
            for x, scale, primary, conn in items:
                parts.append(f'    <logicalmonitor><x>{x}</x><y>0</y><scale>{scale}</scale>'
                             f'{"<primary>yes</primary>" if primary else ""}'
                             f'<monitor><monitorspec><connector>{conn}</connector></monitorspec></monitor></logicalmonitor>')
            parts.append('  </configuration>')
        parts.append('</monitors>\n')
        return '\n'.join(parts)

    def _scale_at(self, rect):
        scene = self._scene()
        owner = app.output_overlapping_most(rect, scene) or 'Virtual-1'
        return self.modes[owner]['scale']

    def _update_client_scales(self):
        for (role, _), c in self.clients.items():
            if role == 'wayland' and not self.keep_old_scale:
                c['scale'] = self._scale_at(c['rect'])

    def plug(self, width, height, x=0):
        if width == 0:
            self.plugged = False
            if tuple(['Virtual-1']) in self.saved:
                for x0, s, _, c in self.saved[('Virtual-1',)]:
                    self.modes[c]['x'], self.modes[c]['scale'] = x0, s
        else:
            self.plugged = True
            if ('Virtual-1', 'Virtual-2') in self.saved and not self.lose_hotplug_scale:
                for x0, s, _, c in self.saved[('Virtual-1', 'Virtual-2')]:
                    self.modes[c]['x'], self.modes[c]['scale'] = x0, s
            else:
                self.modes['Virtual-2']['width'] = width
                self.modes['Virtual-2']['height'] = height
                self.modes['Virtual-2']['x'] = x
                self.modes['Virtual-2']['scale'] = 1.0
        self.serial += 1

    def keys(self, *names):
        return self.cmd('send-key', keys=[{'type': 'qcode', 'data': n} for n in names])

    def cmd(self, command, **args):
        if command == 'screendump':
            head = args.get('head', 0)
            name = 'Virtual-1' if head == 0 else 'Virtual-2'
            m = self.modes[name]
            scale = m['scale']
            rects = []
            if head == 0:
                rects.append((0, 0, m['width'], round(32 * scale), (0, 0, 0)))
            for c in self.clients.values():
                rx, ry, rw, rh = c['rect']
                ox = m['x']
                if rx + rw > ox and rx < ox + round(m['width'] / scale):
                    px = round((max(rx, ox) - ox) * scale)
                    py = round(ry * scale)
                    pw = round((min(rx + rw, ox + round(m['width'] / scale)) - max(rx, ox)) * scale)
                    ph = round(rh * scale)
                    rects.append((px, py, pw, ph, (255, 0, 255)))
            write_ppm(args['filename'], m['width'], m['height'], rects=rects)
            return {}
        if command == 'send-key':
            key = args['keys'][0]['data']
            if self.awaiting and key == 'ret':
                self.awaiting = False
                key_tuple = tuple(sorted(c for _, _, _, c in self.pending))
                self.saved[key_tuple] = list(self.pending)
                self.pending = None
            elif self.awaiting and key == 'esc':
                self.awaiting = False
                for x0, s, _, c in self.previous:
                    self.modes[c]['x'], self.modes[c]['scale'] = x0, s
                self.pending = None
            return {}
        if command == 'input-send-event':
            scene = self._scene()
            sw, sh = app.stage_extents(scene)
            ev = args['events'][0]
            if ev['type'] == 'abs':
                ax = next(e['data']['value'] for e in args['events'] if e['data']['axis'] == 'x')
                ay = next(e['data']['value'] for e in args['events'] if e['data']['axis'] == 'y')
                lx, ly = ax * sw / 32767.0, ay * sh / 32767.0
                dx, dy = lx - self.pointer[0], ly - self.pointer[1]
                self.pointer = [lx, ly]
                if self.moving is not None:
                    for c in self.clients.values():
                        if c['wid'] == self.moving:
                            c['rect'][0] = round(c['rect'][0] + dx)
                            c['rect'][1] = round(c['rect'][1] + dy)
                    self._update_client_scales()
                else:
                    for c in self.clients.values():
                        rx, ry, rw, rh = c['rect']
                        if rx <= lx < rx + rw and ry <= ly < ry + rh:
                            factor = self._scale_at(c['rect']) if self.physical_pointer else 1.0
                            c['motion'] = [(lx - rx) * factor, (ly - ry) * factor]
                            c['motions'] += 1
            elif ev['type'] == 'key':
                name, down = ev['data']['key']['data'], ev['data']['down']
                (self.held.add if down else self.held.discard)(name)
            elif ev['type'] == 'btn':
                down = ev['data']['down']
                if down and 'meta_l' in self.held:
                    for c in self.clients.values():
                        rx, ry, rw, rh = c['rect']
                        if rx <= self.pointer[0] < rx + rw and ry <= self.pointer[1] < ry + rh:
                            self.moving = c['wid']
                elif not down:
                    if self.moving is not None:
                        self.moving = None
                    else:
                        for c in self.clients.values():
                            rx, ry, rw, rh = c['rect']
                            if rx <= self.pointer[0] < rx + rw and ry <= self.pointer[1] < ry + rh:
                                c['clicks'] += 1
            return {}
        raise AssertionError(command)

    def run(self, action, *args, timeout=60):
        if action == 'app-display':
            return self._display()
        if action == 'app-scene':
            return self._scene()
        if action == 'app-monitors-xml':
            if args[0] == 'clear':
                self.saved.clear()
            return {'exists': bool(self.saved), 'content': self._save_xml() if self.saved else None}
        if action == 'app-apply-monitors':
            serial, method, cfg = int(args[0]), int(args[1]), json.loads(args[2])
            if serial != self.serial:
                return {'ok': False, 'error': 'AccessDenied: stale information'}
            for _x, _y, scale, _t, _p, mons in cfg:
                conn, mode_id = mons[0]
                if abs(scale - 1.3) < 1e-3 and not self.accept_bad_scale:
                    return {'ok': False, 'error': 'InvalidArgs: Scale 1.3 not valid'}
                if mode_id == '1280x800@60.000' and abs(scale - 2.0) < 1e-3:
                    return {'ok': False, 'error': 'InvalidArgs: Scale 2 not valid for 1280x800'}
            self.previous = [(self.modes[c]['x'], self.modes[c]['scale'], i == 0, c)
                             for i, c in enumerate(['Virtual-1', 'Virtual-2'] if self.plugged else ['Virtual-1'])]
            applied = []
            for x, _y, scale, _t, primary, mons in cfg:
                conn, mode_id = mons[0]
                w, h = (1920, 1080) if mode_id.startswith('1920x1080') else (1280, 800)
                self.modes[conn].update(id=mode_id, width=w, height=h, scale=scale, x=x)
                applied.append((x, scale, primary, conn))
            self.serial += 1
            if method == 2:
                self.awaiting = True
                self.pending = applied
            return {'ok': True}
        if action == 'app-scale-start':
            role, key = args[0], args[1]
            c = {'role': role, 'nonce': key, 'pid': 100 + len(self.clients),
                 'app_id': f'org.tuna.VmScale.n{key}.{role}',
                 'xid': 0x1000 if role == 'x11' else None,
                 'wid': 50 + len(self.clients),
                 'rect': [120, 120, 360, 240], 'size': [360, 240],
                 'scale': 1.0, 'motion': None, 'motions': 0, 'clicks': 0}
            if role == 'wayland':
                c['scale'] = self._scale_at(c['rect'])
            self.clients[(role, key)] = c
            return {'client': dict(c), 'window': {'id': c['wid'], 'rect': list(c['rect'])}, 'scene': self._scene()}
        if action == 'app-scale-state':
            c = self.clients[(args[0], args[1])]
            return {'client': dict(c), 'window': {'id': c['wid'], 'rect': list(c['rect'])}, 'scene': self._scene()}
        if action == 'app-scale-stop':
            self.clients.pop((args[0], args[1]), None)
            return {'stopped': 1}
        raise AssertionError(action)

    def close(self):
        pass


class ScaleMixed(unittest.TestCase):
    def drive(self, guest):
        clock = Clock()
        with tempfile.TemporaryDirectory() as out, \
                mock.patch.object(app, 'time', clock), \
                mock.patch.object(app.Lane, 'set_head',
                                  lambda lane, head, width, height, x=0, y=0: guest.plug(width, height, x)):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_scale_mixed()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/scale-mixed.json').read_text())
        return failures, evidence

    def test_mixed_dpi_passes_on_simulated_guest(self):
        failures, evidence = self.drive(ScaleGuest())
        self.assertEqual(failures, [])
        self.assertEqual(evidence['client_125']['scale'], 1.25)
        self.assertEqual(evidence['wl_on_a']['scale'], 1.5)
        self.assertEqual(evidence['wl_on_b']['scale'], 2.0)
        self.assertEqual(evidence['wl_back_a']['scale'], 1.5)
        self.assertGreaterEqual(evidence['x11_150']['clicks'], 1)
        self.assertIn('hotplug_replugged', evidence)

    def test_rejects_unsupported_scale_old_scale_physical_pointer_and_lost_hotplug(self):
        self.assertTrue(any('unsupported scale 1.3' in f for f in self.drive(ScaleGuest(accept_bad_scale=True))[0]))
        self.assertTrue(any('scale 2.0' in f for f in self.drive(ScaleGuest(keep_old_scale=True))[0]))
        self.assertTrue(any('pointer' in f for f in self.drive(ScaleGuest(physical_pointer=True))[0]))
        self.assertTrue(any('monitors.xml' in f for f in self.drive(ScaleGuest(lose_hotplug_scale=True))[0]))

    def test_pure_scale_pointer_and_ppm_helpers(self):
        self.assertEqual(app.scale_problems({'scale': 1.5}, 1.5), [])
        self.assertTrue(app.scale_problems({'scale': 1.0}, 1.5))
        self.assertEqual(app.pointer_problems({'motion': [40.0, 50.0]}, {'pointer_position': [140.0, 150.0]},
                                              [100, 100, 360, 240]), [])
        self.assertTrue(app.pointer_problems({'motion': [60.0, 75.0]}, {'pointer_position': [140.0, 150.0]},
                                             [100, 100, 360, 240]))
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / 'shot.ppm'
            write_ppm(p, 10, 8, fill=(0, 0, 0), rects=[(2, 3, 4, 2, (250, 10, 240))])
            w, h, data = app.read_ppm(p)
            self.assertEqual((w, h), (10, 8))
            self.assertTrue(app.is_marker_rgb(app.ppm_pixel(w, h, data, 3, 4)))
            self.assertFalse(app.is_marker_rgb(app.ppm_pixel(w, h, data, 0, 0)))



class BackdropGuest(ScaleGuest):
    """V-SCALE-MIXED's two heads with a desktop background: every head shows
    the fixture picture where Mutter 51 places it (meta-background.c
    get_texture_area, on a monitor's own scaled rectangle). `fault` breaks one
    rule of it."""
    ORIGINAL = {'picture-uri': 'file:///usr/share/backgrounds/a.jpg',
                'picture-uri-dark': 'file:///usr/share/backgrounds/b.jpg', 'picture-options': 'zoom',
                'primary-color': '000000', 'secondary-color': 'FFFFFF', 'color-shading-type': 'solid',
                'accent-color': 'blue'}

    def __init__(self, fault=None, window=None):
        super().__init__()
        self.fault, self.window = fault, window
        self.settings, self.files, self.used = dict(self.ORIGINAL), None, []
        self.spanned_over, self.drawn = None, {}
        self.clock, self.start = None, None

    def shown(self, name):
        """The picture a head shows of slideshow.xml now (GnomeBG's timeline:
        15 s day, 20 s blend, 15 s night, 20 s blend); None in a blend."""
        phase = (self.clock.time() - self.start) % 70
        if self.fault == 'stuck-day' and name == 'Virtual-2':
            return 'day.png'
        return 'day.png' if phase < 15 else 'night.svg' if 35 <= phase < 50 else None

    def run(self, action, *args, timeout=60):
        if action == 'gates-appearance':
            if args[0] == 'set':
                if self.fault == 'set-fails' and args[2] == 'centered':
                    return {'gates_error': 'RuntimeError: no gsettings'}
                self.settings[args[1]] = args[2]
                self.used.append(args[1:])
            return dict(self.settings)
        if action == 'gates-wallpaper':
            if args[0] == 'stop':
                self.files = None
                return {'removed': True}
            if args[0] == 'slideshow':
                self.start = int(self.clock.time())
                return {'uri': 'file:///run/fixture/slideshow.xml', 'start': self.start}
            if args[0] == 'clock':
                return {'now': self.clock.time()}
            self.files = {name: f'file:///run/fixture/{name}' for name in ('day.png', 'night.svg', 'cut.xml')}
            return {'uris': self.files}
        if action == 'gates-state':
            windows = [{'id': 1, 'workspace': 0, 'rect': self.window}] if self.window else []
            return {'fixtures': {}, 'scene': {**self._scene(), 'windows': windows, 'active_workspace': 0,
                                              'overview_open': self.fault == 'overview'}}
        return super().run(action, *args, timeout=timeout)

    def area(self, mode, style, union):
        """The picture's rectangle on a head, in that head's pixels."""
        width, height, scale = mode['width'], mode['height'], mode['scale']
        if style == 'spanned' and self.fault in ('repeated', 'as-zoom'):
            style = {'repeated': 'stretched', 'as-zoom': 'zoom'}[self.fault]
        if style == 'spanned':
            scale = 1 if self.fault == 'unscaled' else scale
            return -mode['x'] * scale, 0, union[0] * scale, union[1] * scale
        if style == 'zoom':
            side = max(width, height)
            return (width - side) // 2, (height - side) // 2, side, side
        if style == 'centered':
            return width // 2 - 160, height // 2 - 160, 320, 320
        return 0, 0, width, height

    def cmd(self, command, **args):
        if command != 'screendump' or not self.settings['picture-uri'].startswith('file:///run/fixture/'):
            return super().cmd(command, **args)
        name = 'Virtual-2' if args.get('head') else 'Virtual-1'
        mode, picture = self.modes[name], self.settings['picture-uri'].rsplit('/', 1)[1]
        union = app.stage_extents(self._scene())
        if self.plugged:
            self.spanned_over = union
        elif self.fault == 'stale':
            union = self.spanned_over
        blank = (self.fault == 'second-plain' and name == 'Virtual-2'
                 or self.fault == 'no-svg' and picture == 'night.svg')
        if picture == 'slideshow.xml':
            picture = self.shown(name)
            blank = picture is None or self.fault == 'slideshow-plain'
            picture = picture or 'day.png'
            if self.fault == 'slow-capture':
                self.clock.sleep(10)
        area = self.area(mode, self.settings['picture-options'], union)
        look = (name, area, mode['width'], mode['height'], mode['scale'], picture, blank)
        if look not in self.drawn:
            self.drawn[look] = self.draw(*look)
        Path(args['filename']).write_bytes(self.drawn[look])
        return {}

    @staticmethod
    def draw(name, area, width, height, scale, picture, blank):
        left, top, wide, high = area
        columns = [(x + 0.5 - left) * 320 / wide for x in range(width)]
        rows, data = {}, bytearray()
        for y in range(height):
            row = (y + 0.5 - top) * 320 / high
            # The picture only changes at these rows.
            band = sum(row >= edge for edge in (0, 40, 160, 280, 320))
            if y < round(32 * scale) and name == 'Virtual-1':
                data += bytes(3 * width)
                continue
            if band not in rows:
                rows[band] = b''.join(bytes(
                    app.MAGENTA if blank or not (0 <= row < 320 and 0 <= column < 320)
                    else app.picture_color(picture, column, row)) for column in columns)
            data += rows[band]
        return f'P6 {width} {height} 255\n'.encode() + data


class BackgroundOutputs(unittest.TestCase):
    def drive(self, fault=None, **options):
        guest, clock = BackdropGuest(fault, **options), Clock()
        guest.clock = clock
        before = guest._display()['logical']
        with tempfile.TemporaryDirectory() as out, \
                mock.patch.object(app, 'time', clock), mock.patch.object(app, 'REPAINT_SECONDS', 1), \
                mock.patch.object(app.Lane, 'set_head',
                                  lambda lane, head, width, height, x=0, y=0: guest.plug(width, height, x)):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_background_outputs()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/background-outputs.json').read_text())
            evidence['files'] = sorted(p.name for p in Path(out, 'app-integration').glob('background-outputs-*.ppm'))
        # Pass or fail, the next gate finds the session as this one did.
        self.assertEqual(guest.settings, guest.ORIGINAL)
        self.assertIsNone(guest.files)
        self.assertFalse(guest.plugged)
        self.assertEqual(guest._display()['logical'], before)
        self.assertEqual(guest._display()['monitors'][0]['current'], [1280, 800])
        return guest, failures, evidence

    def test_the_backgrounds_pass_on_both_heads_and_after_the_unplug(self):
        guest, failures, evidence = self.drive()
        self.assertEqual(failures, [])
        self.assertEqual(evidence['outputs'], {'Virtual-1': [0, 0, 1280, 720], 'Virtual-2': [1280, 0, 960, 540]})
        self.assertEqual([stage['label'] for stage in evidence['stages']],
                         ['day-zoom', 'day-centered', 'night-zoom', 'slideshow-day', 'slideshow-night',
                          'day-spanned', 'unplugged'])
        for stage in evidence['stages']:
            self.assertEqual([head['head'] for head in stage['heads']], [0] if stage['label'] == 'unplugged' else [0, 1])
            self.assertTrue(all(head['compared'] >= 100 for head in stage['heads']), stage)
        for name in ('day-spanned-head0', 'day-spanned-head1', 'unplugged-head0'):
            self.assertIn(f'background-outputs-{name}.ppm', evidence['files'])
        self.assertIn(('color-shading-type', 'solid'), guest.used)
        self.assertIn(('primary-color', '#ff00ff'), guest.used)

    def test_each_wrong_background_fails(self):
        for fault, label, others in (
                ('repeated', 'day-spanned', ('day-zoom', 'day-centered', 'night-zoom', 'unplugged')),
                ('as-zoom', 'day-spanned', ('day-zoom', 'day-centered', 'night-zoom')),
                ('second-plain', 'day-zoom: head 1', ('head 0', 'unplugged')),
                ('unscaled', 'day-spanned', ('day-zoom', 'day-centered', 'night-zoom')),
                ('no-svg', 'night-zoom', ('day-zoom', 'day-centered', 'day-spanned', 'unplugged')),
                ('stale', 'unplugged', ('day-zoom', 'day-centered', 'night-zoom', 'day-spanned'))):
            with self.subTest(fault):
                failures = '; '.join(self.drive(fault)[1])
                self.assertIn(label, failures)
                for other in others:
                    self.assertNotIn(other, failures)

    def test_both_heads_follow_an_xml_slideshow_through_a_day_and_a_night_hold(self):
        guest, failures, evidence = self.drive()
        self.assertEqual(failures, [])
        day, night = (next(s for s in evidence['stages'] if s['label'] == f'slideshow-{h}') for h in ('day', 'night'))
        for stage, picture, hold in ((day, 'day.png', 0), (night, 'night.svg', 35)):
            self.assertEqual((stage['picture'], stage['placement']), (picture, 'zoom'))
            self.assertEqual([head['head'] for head in stage['heads']], [0, 1])
            entered, accepted = stage['phase']
            # Room for the repaint deadline left, and accepted inside the hold.
            self.assertTrue(hold <= entered % 70 <= hold + 5, stage['phase'])
            self.assertTrue(hold <= accepted % 70 < hold + 15, stage['phase'])
        for key in ('picture-uri', 'picture-uri-dark'):
            self.assertIn((key, 'file:///run/fixture/slideshow.xml'), guest.used)
        self.assertIn('background-outputs-slideshow-night-head1.ppm', evidence['files'])

    def test_a_wrong_slideshow_fails(self):
        static = ('day-zoom', 'day-centered', 'night-zoom', 'day-spanned', 'unplugged')
        for fault, expected, others in (
                ('stuck-day', ('slideshow-night: head 1',), ('slideshow-day', 'head 0')),
                ('slideshow-plain', ('slideshow-day: head 0', 'slideshow-night: head 1'), ()),
                ('slow-capture', ('slideshow-day: the clock left the hold',
                                  'slideshow-night: the clock left the hold'), ('head 0', 'head 1'))):
            with self.subTest(fault):
                failures = '; '.join(self.drive(fault)[1])
                for label in expected:
                    self.assertIn(label, failures)
                for other in (*static, *others):
                    self.assertNotIn(other, failures)

    def test_a_covered_desktop_or_a_refused_setting_is_no_pass(self):
        self.assertIn('overview is open', '; '.join(self.drive('overview')[1]))
        self.assertIn('no gsettings', '; '.join(self.drive('set-fails')[1]))
        self.assertIn('too little of the desktop', '; '.join(self.drive(window=[0, 32, 1280, 688])[1]))

    def test_the_expected_area_is_mutters_and_the_wallpaper_crates(self):
        # crates/wallpaper/src/background.rs
        # spanned_maps_real_global_union_instead_of_repeating_each_monitor:
        # two outputs either side of the origin, then the right one at scale 2.
        union = (-4, 0, 8, 2)
        self.assertEqual(app.picture_area('spanned', (-4, 0, 4, 2), union, 1.0, (4, 2)), (0, 0, 8, 2))
        self.assertEqual(app.picture_area('spanned', (0, 0, 4, 2), union, 1.0, (4, 2)), (-4, 0, 8, 2))
        self.assertEqual(app.picture_area('spanned', (0, 0, 4, 2), union, 2.0, (8, 4)), (-8, 0, 16, 4))
        # The gate's own heads: 1920x1080 at 150% beside 1920x1080 at 200%.
        second, union, size = (1280, 0, 960, 540), (0, 0, 2240, 720), (1920, 1080)
        self.assertEqual(app.picture_area('spanned', second, union, 2.0, size), (-2560, 0, 4480, 1440))
        self.assertEqual(app.picture_area('zoom', second, union, 2.0, size), (0, -420, 1920, 1920))
        self.assertEqual(app.picture_area('stretched', second, union, 2.0, size), (0, 0, 1920, 1080))
        # Centered is the picture's own size in physical pixels at any scale.
        self.assertEqual(app.picture_area('centered', second, union, 2.0, size), (800, 380, 320, 320))

    def test_only_points_well_inside_one_colour_are_compared(self):
        area = (0, 0, 320, 320)
        points = [(20, 100), (39, 100), (100, 100), (155, 100), (220, 220), (400, 100)]
        self.assertEqual(app.steady_colors('day.png', area, points),
                         {(20, 100): (255, 255, 255), (100, 100): (255, 0, 0), (220, 220): (255, 255, 0),
                          (400, 100): app.MAGENTA})


class StockGuest(ScaleGuest):
    """One 1280x800 head whose desktop shows gnome-backgrounds' light or dark
    picture, by color-scheme, zoomed as Mutter does. Each picture is an 8x8
    board of plain colours. `fault` breaks one thing."""
    ORIGINAL = {**BackdropGuest.ORIGINAL, 'color-scheme': 'prefer-light'}
    SIZE = 4096
    PAIR = {'light': 'file:///usr/share/backgrounds/gnome/adwaita-l.jxl',
            'dark': 'file:///usr/share/backgrounds/gnome/adwaita-d.jxl'}

    def __init__(self, fault=None, window=None):
        super().__init__()
        self.fault, self.window = fault, window
        self.settings, self.sampled, self.drawn = dict(self.ORIGINAL), [], {}

    def color(self, role, column, row):
        """A picture's colour at one of its pixels."""
        at = (int(column) // 512 + int(row) // 512 * 3) % 8
        return (10 * at, 60, 150 + 10 * at) if role == 'light' or self.fault == 'alike' else (5 * at, 20, 40)

    def run(self, action, *args, timeout=60):
        if action == 'gates-appearance':
            if args[0] == 'set':
                if self.fault == 'set-fails' and args[2] == 'prefer-dark':
                    return {'gates_error': 'RuntimeError: no gsettings'}
                self.settings[args[1]] = args[2]
            return dict(self.settings)
        if action == 'gates-stock-background':
            if self.fault == 'no-package':
                return {'gates_error': 'RuntimeError: gnome-backgrounds is not installed'}
            if args == ('find',):
                return {'packages': {'gnome-backgrounds': '51.0.1-1', 'glycin': '2.2.6-2'}, 'options': 'zoom',
                        **{role: {'path': uri[7:], 'uri': uri, 'sha256': role * 8, 'size': [self.SIZE, self.SIZE]}
                           for role, uri in self.PAIR.items()}}
            verb, role, width, height, corners = args
            assert verb == 'patches', args
            self.sampled.append(role)
            patches = []
            for corner in corners.split():
                x, y = map(int, corner.split(','))
                around = {self.color(role, x + dx, y + dy) for dx in (0, int(width) - 1) for dy in (0, int(height) - 1)}
                assert 0 <= x <= self.SIZE - int(width) and 0 <= y <= self.SIZE - int(height), corner
                patches.append([*self.color(role, x, y), 0 if len(around) == 1 else 200])
            return {'size': [self.SIZE, self.SIZE], 'patches': patches}
        if action == 'gates-state':
            windows = [{'id': 1, 'workspace': 0, 'rect': self.window}] if self.window else []
            return {'fixtures': {}, 'scene': {**self._scene(), 'windows': windows, 'active_workspace': 0,
                                              'overview_open': self.fault == 'overview'}}
        return super().run(action, *args, timeout=timeout)

    def shown(self):
        role = 'dark' if self.settings['color-scheme'] == 'prefer-dark' else 'light'
        if self.fault == 'light-only':
            role = 'light'
        if self.fault == 'swapped':
            role = {'dark': 'light', 'light': 'dark'}[role]
        uri = self.settings['picture-uri-dark' if role == 'dark' else 'picture-uri']
        return role if uri == self.PAIR[role] and self.fault != 'undecoded' else None

    def cmd(self, command, **args):
        if command != 'screendump':
            return super().cmd(command, **args)
        role = self.shown()
        if role not in self.drawn:
            width, height = 1280, 800
            top = 0 if self.fault == 'off-place' else 240
            rows, data = {}, bytearray(bytes(3 * width * 32))
            for y in range(32, height):
                row = (y + top) * self.SIZE / width
                if row // 512 not in rows:
                    rows[row // 512] = b''.join(bytes(self.color(role, x * self.SIZE / width, row) if role
                                                      else app.MAGENTA) for x in range(width))
                data += rows[row // 512]
            self.drawn[role] = f'P6 {width} {height} 255\n'.encode() + data
        Path(args['filename']).write_bytes(self.drawn[role])
        return {}


class BackgroundStock(unittest.TestCase):
    def drive(self, fault=None, **options):
        guest, clock = StockGuest(fault, **options), Clock()
        with tempfile.TemporaryDirectory() as out, \
                mock.patch.object(app, 'time', clock), mock.patch.object(app, 'REPAINT_SECONDS', 1):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_background_stock()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/background-stock.json').read_text())
            evidence['files'] = sorted(p.name for p in Path(out, 'app-integration').glob('background-stock-*.ppm'))
        # Pass or fail, every key is back, color-scheme too.
        self.assertEqual(guest.settings, guest.ORIGINAL)
        return guest, '; '.join(failures), evidence

    def test_the_light_and_dark_pictures_pass(self):
        guest, failures, evidence = self.drive()
        self.assertEqual(failures, '')
        self.assertEqual(guest.sampled, ['light', 'dark'])
        self.assertEqual(evidence['pair']['packages']['gnome-backgrounds'], '51.0.1-1')
        self.assertEqual(evidence['pair']['dark']['sha256'], 'dark' * 8)
        self.assertEqual([stage['variant'] for stage in evidence['stages']], ['light', 'dark'])
        for stage in evidence['stages']:
            self.assertGreaterEqual(stage['compared'], app.BACKDROP_POINTS)
            self.assertEqual(stage['wrong'], 0)
        self.assertEqual(evidence['files'], ['background-stock-dark.ppm', 'background-stock-light.ppm'])

    def test_the_magenta_fallback_fails(self):
        _, failures, evidence = self.drive('undecoded')
        self.assertIn('light: ', failures)
        self.assertIn('dark: ', failures)
        for stage in evidence['stages']:
            self.assertEqual(stage['magenta'], stage['compared'])
        self.assertIn('the magenta primary-color', failures)

    def test_the_wrong_variant_fails(self):
        _, failures, _ = self.drive('light-only')
        self.assertNotIn('light: ', failures)
        self.assertRegex(failures, r'^dark: .* show the light picture')
        _, failures, _ = self.drive('swapped')
        self.assertRegex(failures, r'light: .* show the dark picture.*dark: .* show the light picture')

    def test_a_missing_package_fails(self):
        guest, failures, evidence = self.drive('no-package')
        self.assertIn('gnome-backgrounds is not installed', failures)
        self.assertEqual(evidence['stages'], [])
        self.assertEqual(guest.sampled, [])

    def test_no_pass_without_telling_points_or_a_clear_desktop(self):
        self.assertIn('cannot be told apart', self.drive('alike')[1])
        self.assertIn('too little of the desktop', self.drive(window=[0, 32, 1280, 688])[1])
        self.assertIn('overview is open', self.drive('overview')[1])
        self.assertIn('no gsettings', self.drive('set-fails')[1])
        self.assertIn('not the light picture', self.drive('off-place')[1])

    def test_a_patch_is_the_pictures_part_under_the_same_pixels(self):
        # A 4096x4096 picture zoomed on 1280x800: 1280 wide, 240 px cut off its top.
        area = app.picture_area('zoom', None, None, 1.0, (1280, 800), (4096, 4096))
        self.assertEqual(area, (0, -240, 1280, 1280))
        self.assertEqual(app.source_patches(area, (4096, 4096), [(2, 2), (640, 400), (1279, 799)]),
                         (16, 16, [(0, 768), (2041, 2041), (4080, 3318)]))
        # Mutter truncates the scaled side.
        self.assertEqual(app.picture_area('zoom', None, None, 1.0, (1280, 800), (3000, 1777)), (-35, 0, 1350, 800))

    def test_a_patch_averages_the_frames_pixels(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'shot.ppm'
            write_ppm(path, 20, 10, fill=(0, 0, 0), rects=[(8, 0, 1, 10, (250, 100, 50))])
            self.assertEqual(app.patch_mean(app.read_ppm(path), 10, 5), (50, 20, 10))


class PickerGuest:
    """A guest whose compositor and Nautilus picker behave as GNOME's do,
    driven by the same QMP events as the VM. `broken` names one fault."""
    DIALOG = (890, 550)

    def __init__(self, broken=None):
        self.broken, self.plugged, self.scale, self.serial = broken, False, 1.0, 1
        self.locked, self.held, self.pointer = False, set(), [640, 400]
        self.callers, self.dialog, self.focused, self.shots, self.next_id = {}, None, None, [], 10

    # QEMU's side
    def plug(self, connected):
        self.plugged, self.serial, self.scale = connected, self.serial + 1, 1.0

    def outputs(self):
        found = [{'name': 'Virtual-1', 'primary': True, 'rect': [0, 0, 1280, 800]}]
        if self.plugged:
            found.append({'name': 'Virtual-2', 'primary': False,
                          'rect': [1280, 0, round(1920 / self.scale), round(1080 / self.scale)]})
        return found

    def at(self, point):
        return next(o for o in self.outputs() if app.inside(point, o['rect']))

    def frame(self, path):
        pass

    def click(self, x, y):
        # tuna-baseline's Qmp.click: one 1280x800 head's coordinates.
        sw, sh = app.stage_extents({'outputs': self.outputs()})
        self.pointer = [x * sw / 1280, y * sh / 800]
        self.press()

    def press(self):
        point = self.pointer
        if self.locked and self.broken != 'locked input':
            return
        if self.dialog and app.inside(point, self.dialog['rect']):
            return
        for caller in reversed(list(self.callers.values())):
            if app.inside(point, caller['window']['rect']):
                if self.dialog and self.dialog['parent'] is caller and self.broken not in ('modal', 'locked input'):
                    return
                caller['client']['clicks'] += 1
                self.focused = caller['window']['id'] if not self.dialog else self.focused
                if caller['armed']:
                    self.open(caller)
                return

    def open(self, caller):
        self.next_id += 1
        x, y, w, h = caller['window']['rect']
        dw, dh = self.DIALOG
        rect = [x + (w - dw) // 2, y + (h - dh) // 2, dw, dh]
        if self.broken == 'primary dialog':
            rect = [195, 125, dw, dh]
        if self.broken == 'off centre':
            rect[0] += 30
        self.dialog = {'parent': caller, 'rect': rect, 'id': self.next_id, 'command': caller['armed']}
        caller['armed'] = None
        self.focused = self.next_id

    def answer(self, accept):
        dialog, self.dialog = self.dialog, None
        client = dialog['parent']['client']
        name = f"tuna-vm-picker-{dialog['command']['token']}.txt"
        client['responses'].append({'response': 0 if accept else 1,
                                    'uris': [f'file:///home/tuna-test/{name}'] if accept else []})
        self.focused = None if self.broken == 'focus return' else dialog['parent']['window']['id']

    def keys(self, *names, hold_ms=80):
        if self.locked:
            return
        if self.dialog:
            if names in (('esc',), ('ret',)):
                self.answer(names == ('ret',))
            return
        for caller in self.callers.values():
            if caller['window']['id'] == self.focused:
                caller['client']['keys'] += 1

    def cmd(self, command, **args):
        if command == 'screendump':
            return self.screendump(**args)
        assert command == 'input-send-event', command
        event = args['events'][0]
        if event['type'] == 'abs':
            sw, sh = app.stage_extents({'outputs': self.outputs()})
            self.pointer = [args['events'][0]['data']['value'] * sw / 32767,
                            args['events'][1]['data']['value'] * sh / 32767]
        elif event['type'] == 'btn' and not event['data']['down']:
            self.press()
        elif event['type'] == 'key':
            name, down = event['data']['key']['data'], event['data']['down']
            (self.held.add if down else self.held.discard)(name)
            if name == 'print' and down and 'alt' in self.held and (not self.locked or self.broken == 'capture'):
                self.shots.append(f'Screenshot From 2026-12-23 00-00-0{len(self.shots)}.png')

    def screendump(self, filename, format, device, head):
        rects = []
        if not self.locked or self.broken == 'masking':
            # Modal dimming, the compositor's 88/127 of the caller's magenta.
            colour = (177, 0, 177) if self.dialog else (255, 0, 255)
            rects = [(*c['window']['rect'], colour) for c in self.callers.values() if c['client']['role'] != 'bystander']
            if self.dialog:
                rects.append((*self.dialog['rect'], (250, 250, 250)))
        if format == 'ppm':
            assert head == 0
            write_ppm(filename, 1280, 800, rects=rects)
        else:
            Path(filename).write_bytes(b'png')
        return {}

    # the guest agent's side
    def state(self, role, key):
        caller = self.callers[(role, key)]
        windows = [dict(c['window']) for c in self.callers.values()]
        order = [w['id'] for w in windows]
        if self.dialog:
            parent = None if self.broken == 'unparented' else self.dialog['parent']['window']['id']
            windows.append({'id': self.dialog['id'], 'rect': self.dialog['rect'], 'parent_window_id': parent})
            order.insert(0 if self.broken == 'stacking' else len(order), self.dialog['id'])
        return copy.deepcopy({'client': caller['client'], 'window': caller['window'], 'scene': {
            'windows': windows, 'focused': self.focused, 'locked': self.locked, 'stacking': order,
            'outputs': self.outputs()}})

    def run(self, action, *args, timeout=60):
        if action in ('lock-session', 'unlock-session'):
            self.locked = action == 'lock-session'
            return {'requested': action}
        if action == 'app-screenshots-list':
            return {'names': list(self.shots)}
        if action == 'app-scene':
            return {'outputs': self.outputs()}
        if action == 'app-display':
            modes = [{'id': f'{w}x{h}', 'width': w, 'height': h, 'supported_scales': [1.0, 1.25]}
                     for w, h in ((1280, 800), (1920, 1080))]
            return {'serial': self.serial, 'monitors': [
                {'connector': o['name'], 'preferred': [1280, 800] if o['primary'] else [1920, 1080],
                 'mode_details': modes} for o in self.outputs()]}
        if action == 'app-apply-monitors':
            assert int(args[0]) == self.serial and args[1] == '1', args
            self.scale = next(row[2] for row in json.loads(args[2]) if not row[4])
            return {'ok': True}
        role, key = args[:2]
        if action == 'app-picker-start':
            self.next_id += 1
            size = [640, 420] if role == 'bystander' else [1100, 700]
            out = self.at([0, 0] if self.broken == 'caller placement' else self.pointer)
            x, y, w, h = out['rect']
            scale = 1.0 if out['primary'] or self.broken == 'client scale' else self.scale
            self.callers[(role, key)] = {'armed': None, 'window': {
                'id': self.next_id, 'rect': [x + (w - size[0]) // 2, y + (h - size[1]) // 2, *size]}, 'client': {
                'role': role, 'clicks': 0, 'keys': 0, 'responses': [], 'errors': [], 'allocation': size,
                'scale': scale}}
            if role == 'x11':
                self.callers[(role, key)]['window'].update(x11_framed=True, x11_frame_extents=[0, 0, 37, 0])
            self.focused = self.next_id
            return self.state(role, key)
        if action == 'app-picker-state':
            return self.state(role, key)
        if action == 'app-picker-arm':
            self.callers[(role, key)]['armed'] = {'method': args[2], 'token': args[3]}
            return {'destination': f'/home/tuna-test/tuna-vm-picker-{args[3]}.txt'}
        if action == 'app-picker-file':
            return {'exists': True, 'content': f'tuna-vm-picker {key} {args[2]}\n'}
        if action == 'app-picker-stop':
            del self.callers[(role, key)]
            return {'stopped': 1}
        raise AssertionError(action)

    def close(self):
        pass


class Picker(unittest.TestCase):
    def drive(self, call, broken=None):
        guest = PickerGuest(broken)
        with tempfile.TemporaryDirectory() as out, \
                mock.patch.object(app, 'time', Clock()), \
                mock.patch.object(app.Lane, 'set_head',
                                  lambda lane, head, width, height, x=0, y=0: guest.plug(bool(width))):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = call(lane)
            lane.close()
            evidence = {p.name: json.loads(p.read_text()) for p in (Path(out) / 'app-integration').glob('picker*.json')}
        self.assertEqual((guest.callers, guest.plugged, guest.locked), ({}, False, False))
        return failures, evidence

    def outputs(self, broken=None):
        return self.drive(lambda lane: lane.run_picker_outputs(), broken)

    def locked(self, broken=None, method='SaveFile'):
        return self.drive(lambda lane: lane.run_picker_locked('wayland', method), broken)

    def test_the_picker_passes_beside_a_second_output_at_125_percent(self):
        failures, evidence = self.outputs()
        self.assertEqual(failures, [])
        value = evidence['picker-outputs.json']
        self.assertEqual(value['outputs'], {'Virtual-1': [0, 0, 1280, 800], 'Virtual-2': [1280, 0, 1536, 864]})
        for role in ('x11', 'wayland'):
            cases = value[role]['cases']
            self.assertEqual([(c['method'], c['outcome']) for c in cases], list(app.PICKER_CASES))
            for case in cases:
                self.assertTrue(app.contains([1280, 0, 1536, 864], case['dialog']['rect']))
                self.assertGreaterEqual(case['exposed_parent_point'][0], 1280)

    def test_each_multi_output_fault_fails(self):
        for broken, message in (('caller placement', 'caller is at'), ('client scale', 'client scale is 1.0'),
                                ('primary dialog', 'not on the second output'), ('off centre', 'centred'),
                                ('stacking', 'not stacked above'), ('modal', 'exposed parent reached the caller'),
                                ('unparented', 'did not map as the focused child'),
                                ('focus return', 'focus did not return')):
            with self.subTest(broken):
                failures, _ = self.outputs(broken)
                self.assertIn(message, '; '.join(failures))

    def test_a_misplaced_caller_reports_its_size_scale_and_x11_frame(self):
        failures, _ = self.outputs('caller placement')
        placed = 'caller is at [90, 50, 1100, 700], not on the second output [1280, 0, 1536, 864] '
        client = '(allocation [1100, 700], scale 1.0'
        self.assertIn(f'x11: {placed}{client}, x11_framed True, x11_frame_extents [0, 0, 37, 0])', failures)
        self.assertIn(f'wayland: {placed}{client})', failures)

    def test_a_locked_open_or_save_dialog_leaks_nothing(self):
        for method in ('OpenFile', 'SaveFile'):
            failures, evidence = self.locked(method=method)
            self.assertEqual(failures, [])
            value = evidence[f'picker-locked-wayland-{method}.json']
            self.assertGreater(value['caller_pixels_open'], 0)
            self.assertEqual(value['caller_pixels_locked'], 0)

    def test_each_locked_leak_fails(self):
        for broken, message in (('locked input', 'real input reached the caller'),
                                ('capture', 'Alt+Print saved'), ('masking', 'shows the caller')):
            with self.subTest(broken):
                self.assertIn(message, '; '.join(self.locked(broken)[0]))


class MultitaskingGuest(PickerGuest):
    """Two outputs, GNOME Settings' Multitasking page driven by keys, and a
    compositor that follows its keys. `broken` names one fault."""
    SETTINGS, OTHER = 71, 72
    PAGE = (('Displays', 'list item'), ('Hot Corner', 'list item'), ('Window Resize', 'list item'),
            ('Dynamic Workspaces', 'list item'), ('Fixed Number of Workspaces', 'list item'),
            ('Number of Workspaces', 'list item'), ('Number of Workspaces', 'spin button'),
            ('Workspaces on primary display only', 'list item'), ('Workspaces on all displays', 'list item'),
            ('Include apps from all workspaces', 'list item'))

    def __init__(self, broken=None, only_on_primary=True, silent_spin=False, row_stop=True):
        super().__init__(broken)
        # `silent_spin`: the dump marks nothing focused while the number row's
        # text has the keyboard. Without `row_stop` that row is one Tab stop.
        self.silent_spin = silent_spin
        if not row_stop:
            self.PAGE = tuple(row for row in self.PAGE if row != ('Number of Workspaces', 'list item'))
        self.values = {'num-workspaces': 4, 'dynamic-workspaces': True, 'workspaces-only-on-primary': only_on_primary}
        self.windows, self.workspaces, self.active, self.at_row = {}, [0, 1], 0, 0

    def sticky(self, ident):
        on_primary = self.windows[ident]['rect'][0] < 1280
        return self.values['workspaces-only-on-primary'] and not on_primary and self.broken != 'secondary not sticky'

    def layout(self):
        """What the compositor does once a key or a window changed."""
        sticky = {i for i in self.windows if self.sticky(i)}
        for ident in sticky:
            self.windows[ident]['workspace'] = self.active
        if not self.values['dynamic-workspaces']:
            self.workspaces = list(range(self.values['num-workspaces']))
            last = self.workspaces[-1]
            if self.broken != 'window not migrated':
                for window in self.windows.values():
                    window['workspace'] = min(window['workspace'], last)
            self.active = min(self.active, last)
        elif self.broken != 'no compaction':
            used = sorted({w['workspace'] for i, w in self.windows.items() if i not in sticky} | {self.active})
            for ident in self.windows:
                self.windows[ident]['workspace'] = used.index(self.windows[ident]['workspace'])
            self.active = used.index(self.active)
            self.workspaces = list(range(max(2, len(used) + 1)))

    def shown(self, ident):
        return self.windows[ident]['workspace'] == self.active or self.sticky(ident)

    def scene(self):
        return copy.deepcopy({
            'outputs': self.outputs(), 'workspaces': self.workspaces, 'active_workspace': self.active,
            'focused': self.focused, 'workspace_slide': {'in_flight': None},
            'multitasking': {'dynamic_workspaces': self.values['dynamic-workspaces'],
                             'num_workspaces': self.values['num-workspaces'],
                             'workspaces_only_on_primary': self.values['workspaces-only-on-primary']},
            'windows': [{**w, 'on_all_workspaces': self.sticky(i)} for i, w in self.windows.items()]})

    def press(self):
        for ident, window in self.windows.items():
            if app.inside(self.pointer, window['rect']) and self.shown(ident):
                self.focused = ident

    def write(self, name, value):
        if self.broken != 'settings dead':
            self.values[name] = value
        self.layout()

    def step(self, by):
        while True:
            self.at_row = (self.at_row + by) % len(self.PAGE)
            unreachable = self.values['dynamic-workspaces'] or self.broken == 'count unreachable'
            if self.PAGE[self.at_row][0] != 'Number of Workspaces' or not unreachable:
                return

    def keys(self, *names, hold_ms=80):
        if names[0] == 'meta_l':
            before = self.active
            target = {'pgdn': min(self.active + 1, self.workspaces[-1]), 'pgup': max(self.active - 1, 0),
                      'end': self.workspaces[-1]}[names[-1]]
            if 'shift' in names and self.focused:
                self.windows[self.focused]['workspace'] = target
            self.active = target
            if before != target:
                self.focused = next((i for i in self.windows if self.shown(i)), None)
            self.layout()
            return
        if self.focused != self.SETTINGS:
            return
        name, role = self.PAGE[self.at_row]
        if names in (('tab',), ('shift', 'tab')):
            self.step(1 if len(names) == 1 else -1)
        elif names == ('ret',):
            choice = {'Dynamic Workspaces': ('dynamic-workspaces', True),
                      'Fixed Number of Workspaces': ('dynamic-workspaces', False),
                      'Workspaces on primary display only': ('workspaces-only-on-primary', True),
                      'Workspaces on all displays': ('workspaces-only-on-primary', False)}.get(name)
            assert choice, f'Return pressed on {name}'
            self.write(*choice)
        elif names in (('up',), ('down',)):
            assert role == 'spin button', f'{names[0]} pressed on the {name} {role}'
            self.write('num-workspaces', self.values['num-workspaces'] + (1 if names == ('up',) else -1))
        else:
            raise AssertionError(names)

    def screendump(self, filename, format, device, head):
        rects = []
        if head == 1 and self.OTHER in self.windows and (
                self.shown(self.OTHER) and self.broken != 'secondary not drawn' or self.broken == 'secondary left drawn'):
            x, y, w, h = self.windows[self.OTHER]['rect']
            rects = [(round((x - 1280) * self.scale), round(y * self.scale), round(w * self.scale),
                      round(h * self.scale), (200, 160, 120))]
        write_ppm(filename, 1920, 1080, rects=rects) if format == 'ppm' else Path(filename).write_bytes(b'png')
        return {}

    def nodes(self):
        found = [{'role': 'frame', 'name': 'Settings', 'depth': 1, 'focused': False}]
        for index, (name, role) in enumerate(self.PAGE):
            # The label keeps the mnemonic's underscore on some GTK versions.
            focused = index == self.at_row and not (role == 'spin button' and self.silent_spin)
            row = {'role': role, 'name': '', 'depth': 4 if role == 'spin button' else 3, 'focused': focused}
            found.append(row)
            if role == 'spin button' and ('Number of Workspaces', 'list item') not in self.PAGE:
                row.update(name=name, depth=3)
            if role == 'list item':
                found.append({'role': 'label', 'name': '_' + name, 'depth': 4, 'focused': False})
        return found

    def place(self, ident, app_id, size):
        x, y, w, h = self.at(self.pointer)['rect']
        self.windows[ident] = {'id': ident, 'app_id': app_id, 'workspace': self.active,
                               'rect': [x + (w - size[0]) // 2, y + (h - size[1]) // 2, *size]}
        self.focused = ident
        self.layout()

    def run(self, action, *args, timeout=60):
        if action == 'wm-multitasking':
            if args[0] == 'observe':
                return {'boot_id': 'boot-1', 'scene': self.scene()}
            assert args[0] == 'set', args
            self.values[args[1]] = int(args[2]) if args[2].isdigit() else args[2] == 'true'
            self.layout()
            return {args[1]: args[2]}
        if action == 'wm-settings':
            if args[0] == 'open':
                self.place(self.SETTINGS, 'org.gnome.Settings', [980, 640])
            elif args[0] == 'close':
                self.windows.pop(self.SETTINGS, None)
                self.layout()
            return {'nodes': self.nodes()} if args[0] == 'tree' else {}
        if action == 'gates-start':
            assert args[0] == 'modal-parent', args
            self.place(self.OTHER, 'org.tuna.VmGates', [640, 420])
            return {'window': {'id': self.OTHER}}
        if action == 'gates-stop':
            self.windows.pop(self.OTHER, None)
            self.layout()
            return {'confirmed': True}
        return super().run(action, *args, timeout=timeout)


class WorkspacesSettings(unittest.TestCase):
    """V-WORKSPACES-SETTINGS (#337)."""
    def drive(self, broken=None, arrange=None, **options):
        guest = MultitaskingGuest(broken, **options)
        before = dict(guest.values)
        if arrange:
            arrange(guest)
        with tempfile.TemporaryDirectory() as out, \
                mock.patch.object(app, 'time', Clock()), \
                mock.patch.object(app.Lane, 'set_head',
                                  lambda lane, head, width, height, x=0, y=0: guest.plug(bool(width))):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_workspaces_settings()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/workspaces-settings.json').read_text())
        self.assertEqual((guest.windows, guest.plugged, guest.values), ({}, False, before), 'everything is put back')
        return failures, evidence

    def test_the_settings_page_drives_count_migration_and_per_output_workspaces(self):
        for only_on_primary in (True, False):
            with self.subTest(only_on_primary=only_on_primary):
                failures, evidence = self.drive(only_on_primary=only_on_primary)
                self.assertEqual(failures, [])
                self.assertEqual([row['count'] for row in evidence['counts']], [5, 4, 3, 2])
                self.assertEqual([len(row['scene']['workspaces']) for row in evidence['counts']], [5, 4, 3, 2])

    def test_the_count_is_driven_when_the_tree_marks_no_focus_in_its_field(self):
        """Main run 51658806339: Tab and Shift+Tab went round the number row."""
        for row_stop in (True, False):
            with self.subTest(row_stop=row_stop):
                failures, evidence = self.drive(silent_spin=True, row_stop=row_stop)
                self.assertEqual(failures, [])
                self.assertEqual([row['count'] for row in evidence['counts']], [5, 4, 3, 2])
                self.assertNotIn('focus_trail', evidence)

    def test_a_focus_failure_records_the_keys_and_the_last_tree(self):
        failures, evidence = self.drive('count unreachable')
        self.assertIn("never reached 'Number of Workspaces'", '; '.join(failures))
        self.assertEqual(len(evidence['focus_trail']), 80)
        self.assertIn({'key': 'shift+tab', 'title': 'Workspaces on primary display only', 'role': 'list item'},
                      evidence['focus_trail'])
        self.assertEqual(evidence['focus_tree'][0]['name'], 'Settings')

    def test_each_missing_behaviour_fails(self):
        for broken, message in (
                ('settings dead', 'did not reach the compositor'),
                ('window not migrated', 'not the last'),
                ('no compaction', 'did not compact'),
                ('secondary not sticky', 'did not reach the second output'),
                ('secondary not drawn', 'does not show its window'),
                ('secondary left drawn', 'still shows its window')):
            with self.subTest(broken):
                failures, _ = self.drive(broken)
                self.assertIn(message, '; '.join(failures))


    @staticmethod
    def once(guest, name, error, when):
        """`guest.name` raises `error` on its first call whose arguments `when` accepts."""
        real, raised = getattr(guest, name), []

        def call(*args, **kwargs):
            if not raised and when(*args, **kwargs):
                raised.append(True)
                raise error
            return real(*args, **kwargs)
        setattr(guest, name, call)

    def test_an_error_from_qemu_or_the_guest_fails_the_gate_and_puts_everything_back(self):
        """drive() asserts the windows, the second output and the settings."""
        for what, name, error, when in (
                ('screendump', 'screendump', RuntimeError('screendump: error'), lambda **kw: kw['head'] == 1),
                ('send-key', 'keys', RuntimeError('send-key: error'), lambda *names, **kw: names == ('ret',)),
                ('input-send-event', 'cmd', RuntimeError('input-send-event: error'),
                 lambda command, **kw: command == 'input-send-event' and bool(self.settings_are_open)),
                ('evidence frame', 'frame', RuntimeError('screendump: error'), lambda path: True),
                ('SetUIInfo hangs', 'plug', subprocess.TimeoutExpired('gdbus', 10), lambda connected: connected),
                ('short reply', 'keys', IndexError('list index out of range'), lambda *names, **kw: names == ('ret',))):
            with self.subTest(what):
                def arrange(guest):
                    self.settings_are_open = False
                    real = guest.run

                    def run(action, *args, **kwargs):
                        self.settings_are_open |= action == 'wm-settings' and args[0] == 'open'
                        return real(action, *args, **kwargs)
                    guest.run = run
                    self.once(guest, name, error, when)
                failures, _ = self.drive(arrange=arrange)
                self.assertIn(f'{type(error).__name__}: ', '; '.join(failures))

    def test_a_failed_reconnect_in_cleanup_skips_no_later_step(self):
        """The guest agent's call fails, and so does the connection replacing it."""
        for action in ('wm-settings', 'gates-stop', 'wm-multitasking'):
            with self.subTest(action):
                guest = MultitaskingGuest()
                before, real, state = dict(guest.values), guest.run, {'failed': False, 'refuse': False}

                def run(name, *args, **kwargs):
                    cleanup = {'wm-settings': ('close',), 'wm-multitasking': ('set',)}.get(name)
                    if not state['failed'] and name == action and (cleanup is None or args[0] in cleanup):
                        state.update(failed=True, refuse=True)
                        real(name, *args, **kwargs)
                        raise OSError('guest-exec timed out')
                    return real(name, *args, **kwargs)

                def connect():
                    if state['refuse']:
                        state['refuse'] = False
                        raise RuntimeError('guest-sync: error')
                    return guest
                guest.run = run
                with tempfile.TemporaryDirectory() as out, \
                        mock.patch.object(app, 'time', Clock()), \
                        mock.patch.object(app.Lane, 'set_head',
                                          lambda lane, head, width, height, x=0, y=0: guest.plug(bool(width))):
                    lane = app.Lane(guest, connect, out, None, 'unix:path=/unused')
                    failures = lane.run_workspaces_settings()
                    lane.close()
                    self.assertTrue((Path(out) / 'app-integration/workspaces-settings.json').exists())
                self.assertIn('cleanup: RuntimeError: guest-sync', '; '.join(failures))
                self.assertEqual((guest.windows, guest.plugged, guest.values), ({}, False, before))

    def test_one_refused_setting_does_not_stop_the_others_being_restored(self):
        guest = MultitaskingGuest()
        real = guest.run

        def run(name, *args, **kwargs):
            if name == 'wm-multitasking' and args[:2] == ('set', 'num-workspaces'):
                return {'gates_error': 'ValueError: invalid'}
            return real(name, *args, **kwargs)
        guest.run = run
        with tempfile.TemporaryDirectory() as out, \
                mock.patch.object(app, 'time', Clock()), \
                mock.patch.object(app.Lane, 'set_head',
                                  lambda lane, head, width, height, x=0, y=0: guest.plug(bool(width))):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_workspaces_settings()
            lane.close()
        self.assertIn('cleanup: AppError: wm-multitasking: ValueError: invalid', '; '.join(failures))
        self.assertEqual((guest.values['dynamic-workspaces'], guest.values['workspaces-only-on-primary']), (True, True))


class AppsEdgesGuest(MultitaskingGuest):
    """MultitaskingGuest's page with the App Switching and Window Resize
    controls, an Alt+Tab switcher and title bar drags."""
    PAGE = (('Hot Corner', 'list item'), ('Window Resize', 'list item'), ('Window Resize', 'switch'),
            ('Include apps from all workspaces', 'list item'),
            ('Include apps from the current workspace only', 'list item'))

    def __init__(self, broken=None, edge_tiling=True, stored=''):
        super().__init__(broken)
        self.edge_tiling, self.grab, self.switcher = edge_tiling, None, False
        self.stored = {'edge-tiling': '' if edge_tiling else 'false', 'current-workspace-only': stored}
        self.next_other = self.OTHER

    def scene(self):
        preview = None
        if self.grab and self.pointer[0] <= 2 and self.broken != 'no preview' and (
                self.edge_tiling or self.broken == 'preview while off'):
            preview = {'window': self.grab[0], 'rect': [0, 32, 640, 768]}
        base = super().scene()
        base['multitasking']['edge_tiling'] = self.edge_tiling
        return {**base, 'tile_preview': preview, 'interactive_move_window': self.grab and self.grab[0]}

    def cmd(self, command, **args):
        event = args.get('events', [{}])[0]
        if command != 'input-send-event' or event['type'] != 'btn':
            return super().cmd(command, **args)
        if event['data']['down']:
            self.press()
            ident = self.focused
            x, y, width, _ = self.windows[ident]['rect']
            # A title bar, not the click that focuses Settings.
            if ident == self.next_other and self.broken != 'no drag':
                self.grab = (ident, self.pointer[0] - x, self.pointer[1] - y)
        elif self.grab:
            ident, dx, dy = self.grab
            self.grab = None
            rect = self.windows[ident]['rect']
            tiles = self.edge_tiling and self.broken != 'not tiled' or self.broken == 'tiles while off'
            if self.pointer[0] <= 2 and tiles:
                self.windows[ident]['rect'] = [0, 32, 640, 768]
            else:
                self.windows[ident]['rect'] = [round(self.pointer[0] - dx), round(self.pointer[1] - dy), *rect[2:]]

    def keys(self, *names, hold_ms=80):
        # As the image binds them: Super+Tab is switch-applications, Alt+Tab is
        # switch-windows, which lists the current workspace's windows only.
        for modifier, switcher in (('meta_l', 'apps'), ('alt', 'windows')):
            if modifier in self.held:
                self.switcher = switcher if names == ('tab',) else False
                return
        if names == ('ret',) and self.focused == self.SETTINGS:
            name, _ = self.PAGE[self.at_row]
            if name == 'Window Resize':
                if self.broken != 'settings dead':
                    self.edge_tiling = not self.edge_tiling
                    self.stored['edge-tiling'] = str(self.edge_tiling).lower()
                return
            if name.startswith('Include apps'):
                if self.broken != 'switcher ignores':
                    self.stored['current-workspace-only'] = str(name.endswith('only')).lower()
                return
        super().keys(*names, hold_ms=hold_ms)

    def run(self, action, *args, timeout=60):
        if action == 'wm-apps-edges':
            if args[0] == 'get':
                return dict(self.stored)
            self.stored[args[1]] = args[2]
            if args[1] == 'edge-tiling':
                self.edge_tiling = args[2] != 'false'
            return {args[1]: args[2]}
        if action == 'wm-shell-tree':
            assert self.switcher and self.held & {'alt', 'meta_l'}, 'the switcher is read while it is up'
            current = self.switcher == 'windows' or self.stored['current-workspace-only'] == 'true'
            names = {self.SETTINGS: 'Settings', self.next_other: 'Tuna VM gates modal-parent'}
            return {'nodes': [{'role': 'list item', 'name': names[i]} for i in self.windows
                              if not current or self.windows[i]['workspace'] == self.active]}
        return super().run(action, *args, timeout=timeout)


class AppsEdgesSettings(unittest.TestCase):
    """V-MULTITASKING-SETTINGS-APPS-EDGES (#337)."""
    def drive(self, broken=None, **options):
        guest = AppsEdgesGuest(broken, **options)
        before = (dict(guest.stored), guest.edge_tiling)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_apps_edges_settings()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/multitasking-apps-edges.json').read_text())
        self.assertEqual((guest.windows, guest.held, (guest.stored, guest.edge_tiling)), ({}, set(), before),
                         'everything is put back')
        return failures, evidence

    def test_the_page_drives_app_inclusion_and_edge_tiling(self):
        for options in ({}, {'edge_tiling': False, 'stored': 'true'}):
            with self.subTest(options):
                failures, evidence = self.drive(**options)
                self.assertEqual(failures, [])
                self.assertEqual([len(step['items']) for step in evidence['app_switching']], [2, 1, 2])
                self.assertEqual(evidence['edge_tiling_on']['after'], [0, 32, 640, 768])
                self.assertEqual(evidence['edge_tiling_off']['after'][2:], evidence['edge_tiling_off']['before'][2:])

    def test_a_wrong_app_list_names_the_chosen_row_and_the_stored_value(self):
        failures, _ = self.drive('switcher ignores')
        self.assertIn("(chose 'Include apps from the current workspace only', "
                      "stored current-workspace-only '')", '; '.join(failures))

    def test_each_missing_behaviour_fails(self):
        for broken, message in (
                ('settings dead', 'did not reach the compositor'),
                ('switcher ignores', 'the app switcher lists'),
                ('preview while off', 'a tile preview showed with edge tiling off'),
                ('tiles while off', 'not dropped floating'),
                ('no preview', 'no tile preview'),
                ('not tiled', 'not tiled on the left half'),
                ('no drag', 'the window is not being moved')):
            with self.subTest(broken):
                failures, evidence = self.drive(broken)
                self.assertIn(message, '; '.join(failures))
                self.assertIn('failure_scene', evidence)
                self.assertIn('focus_tree', evidence)


class TeardownGuest(PickerGuest):
    """PickerGuest whose Nautilus is a process of its own: started on demand,
    and, like its callers, killable while a dialog is open."""
    NAUTILUS = {'uid': 1000, 'exe': '/usr/bin/nautilus', 'exe_uid': 0, 'exe_mode': 0o755, 'sha256': 'aa',
                'package': 'nautilus 51.0-1'}

    def __init__(self, broken=None):
        super().__init__(broken)
        self.provider, self.spawned, self.compositor, self.kills = None, 0, 700, []

    def of(self, role):
        return next((c for (r, _), c in self.callers.items() if r == role), None)

    def open(self, caller):
        if self.broken == 'never restarts' and self.spawned:
            caller['armed'] = None
            return
        if self.provider is None:
            if not (self.broken == 'same process' and self.spawned):
                self.spawned += 1
            self.provider = dict(self.NAUTILUS, pid=900 + self.spawned, start_ticks=5000 + self.spawned)
            if self.spawned > 1 and self.broken == 'other binary':
                self.provider['sha256'] = 'bb'
            if self.broken == 'foreign provider':
                self.provider['exe'] = '/home/tuna-test/nautilus'
        super().open(caller)

    def press(self):
        super().press()
        if self.broken == 'bystander input' and self.kills and self.of('bystander'):
            self.of('bystander')['client']['clicks'] += 1

    def keys(self, *names, hold_ms=80):
        super().keys(*names)
        if self.broken == 'lost key' and self.kills:
            for caller in self.callers.values():
                caller['client']['keys'] = 0

    def close_dialog(self):
        dialog, self.dialog = self.dialog, None
        return dialog

    def kill_provider(self):
        self.provider = None
        if self.broken == 'dialog survives':
            return
        dialog = self.close_dialog()
        client = dialog['parent']['client']
        answer = {'response': 0 if self.broken == 'answers 0' else 2,
                  'uris': ['file:///home/tuna-test/x'] if self.broken == 'answers a URI' else []}
        client['responses'].extend([answer] * {'no response': 0, 'two responses': 2}.get(self.broken, 1))
        if not self.of('bystander'):
            return  # the lane's own cleanup, after the fixtures were stopped
        self.focused = {'focus elsewhere': self.of('bystander')['window']['id'], 'no focus': None,
                        'dead focus': dialog['id']}.get(self.broken, dialog['parent']['window']['id'])

    def drop_caller(self, role, key):
        """The caller's window goes, and the portal closes its dialog."""
        gone = self.callers.pop((role, key))
        ident = gone['window']['id']
        # Only a live provider closes it.
        if self.dialog and self.dialog['parent'] is gone and self.provider and self.broken != 'orphan dialog':
            ident = self.close_dialog()['id']
        if self.focused not in (None, *(c['window']['id'] for c in self.callers.values())):
            left = [c['window']['id'] for c in self.callers.values()]
            self.focused = ident if self.broken == 'dead focus after caller' else left[-1] if left else None

    def scene(self):
        windows = [dict(c['window']) for c in self.callers.values()]
        if self.dialog:
            windows.append({'id': self.dialog['id'], 'rect': self.dialog['rect'],
                            'parent_window_id': self.dialog['parent']['window']['id']})
        return copy.deepcopy({'windows': windows, 'focused': self.focused, 'locked': False})

    def run(self, action, *args, timeout=60):
        if action == 'app-scene':
            return self.scene()
        if action == 'app-picker-provider':
            return copy.deepcopy({'provider': self.provider, 'compositor': {'pid': self.compositor, 'start_ticks': 1}})
        if action == 'app-picker-provider-kill':
            assert args == (str(self.provider['pid']), str(self.provider['start_ticks'])), args
            self.kills.append('provider')
            self.kill_provider()
            return {'killed': int(args[0])}
        if action == 'app-picker-kill':
            role, key = args
            self.kills.append(role)
            if self.broken == 'compositor restarts':
                self.compositor += 1
            if self.broken != 'caller window stays':
                self.drop_caller(role, key)
            return {'killed': 1}
        if action == 'app-picker-start' and self.broken == 'no second caller' and args[0] in self.kills:
            return {'app_error': 'RuntimeError: did not map'}
        if action == 'app-picker-stop':
            if (args[0], args[1]) not in self.callers:
                return {'app_error': 'FileNotFoundError: no state file'}
            self.drop_caller(*args)
            return {'stopped': 1}
        return super().run(action, *args, timeout=timeout)


class PickerTeardown(unittest.TestCase):
    """V-PICKER-TEARDOWN: Nautilus or its caller killed under an open dialog."""
    ROOT = Path(__file__).resolve().parents[2]

    def play(self, broken=None):
        guest = TeardownGuest(broken)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_picker_teardown()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/picker-teardown.json').read_text())
        return failures, evidence, guest

    def test_provider_and_caller_exits_leave_a_working_desktop(self):
        failures, evidence, guest = self.play()
        self.assertEqual(failures, [])
        self.assertEqual([(r['role'], r['case'], r['result']) for r in evidence['cases']],
                         [(role, case, 'passed') for role in ('x11', 'wayland') for case in app.TEARDOWN_CASES])
        self.assertEqual(guest.kills, ['provider', 'x11', 'provider', 'wayland'])
        self.assertEqual((guest.callers, guest.dialog), ({}, None))
        for role in ('x11', 'wayland'):
            before, after = evidence[role]['provider_before'], evidence[role]['provider_after']
            self.assertNotEqual(before['pid'], after['pid'])
            self.assertEqual(evidence[role]['provider-exit']['responses'], [{'response': 2, 'uris': []}])

    def test_each_broken_contract_fails_its_case(self):
        for broken, case, message in (
                ('dialog survives', 'provider-exit', 'dialog is still open'),
                ('no response', 'provider-exit', '0 Responses'),
                ('two responses', 'provider-exit', '2 Responses'),
                ('answers 0', 'provider-exit', 'answered 0'),
                ('answers a URI', 'provider-exit', 'file:///home/tuna-test/x'),
                ('focus elsewhere', 'provider-exit', 'not the caller'),
                ('no focus', 'provider-exit', 'not the caller'),
                ('dead focus', 'provider-exit', 'no longer exists'),
                ('bystander input', 'provider-exit', 'bystander received input'),
                ('lost key', 'provider-exit', 'did not reach the caller'),
                ('foreign provider', 'provider-exit', 'not the installed'),
                ('same process', 'provider-restart', 'same provider process'),
                ('other binary', 'provider-restart', 'sha256'),
                ('never restarts', 'provider-restart', 'focused child'),
                ('caller window stays', 'caller-exit', 'still mapped'),
                ('orphan dialog', 'caller-exit', 'still mapped'),
                ('dead focus after caller', 'caller-exit', 'no longer exists'),
                ('compositor restarts', 'caller-exit', 'compositor'),
                ('no second caller', 'new-caller', 'did not map')):
            with self.subTest(broken):
                failures, evidence, _ = self.play(broken)
                self.assertIn(message, '; '.join(failures))
                rows = {r['case']: r for r in evidence['cases'] if r['role'] == 'x11'}
                self.assertEqual(rows[case]['result'], 'failed', rows)
                self.assertIn(message, rows[case]['reason'])

    def test_a_case_never_reached_is_unmeasured_and_fails_the_gate(self):
        failures, evidence, guest = self.play('same process')
        rows = {r['case']: r for r in evidence['cases'] if r['role'] == 'wayland'}
        self.assertEqual([rows[c]['result'] for c in app.TEARDOWN_CASES],
                         ['passed', 'failed', 'unmeasured', 'unmeasured'])
        self.assertIn('provider-restart failed', rows['new-caller']['reason'])
        self.assertIn('wayland new-caller: unmeasured', '; '.join(failures))
        # The failed case's dialog, caller and bystander are gone again.
        self.assertEqual((guest.callers, guest.dialog), ({}, None))

    def test_the_verdict_needs_every_case_to_pass(self):
        rows = [{'role': r, 'case': c, 'result': 'passed'} for r in ('x11', 'wayland') for c in app.TEARDOWN_CASES]
        self.assertEqual(app.teardown_problems(rows), [])
        self.assertIn('wayland new-caller: unmeasured', app.teardown_problems(rows[:-1])[0])
        self.assertEqual(app.teardown_problems([dict(rows[0], result='failed', reason='why'), *rows[1:]]),
                         ['x11 provider-exit: failed (why)'])

    def test_a_dialog_nothing_closes_is_reported_as_left_behind(self):
        failures, _, _ = self.play('dialog survives')
        self.assertIn('left behind', '; '.join(failures))

    # The guest's side, on real processes.
    def victim(self, *argv):
        process = subprocess.Popen(['sleep', '60', *argv])
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        return process

    def test_the_guest_kills_only_the_recorded_provider(self):
        probe = ProtocolClients.guest_probe(self)
        victim = self.victim()
        row = {'pid': victim.pid, 'start_ticks': 7}
        probe['picker_provider'] = lambda: {'provider': row}
        for pid, ticks in ((victim.pid, 8), (victim.pid + 1, 7)):
            with self.assertRaisesRegex(RuntimeError, 'changed'):
                probe['picker_provider_kill'](str(pid), str(ticks))
        # Gone, or its number now names a thread of another process.
        for error in (ProcessLookupError, FileNotFoundError):
            with mock.patch('os.pidfd_open', side_effect=error), self.assertRaisesRegex(RuntimeError, 'changed'):
                probe['picker_provider_kill'](str(victim.pid), '7')
        with self.assertRaises(ValueError):
            probe['picker_provider_kill']('-1', '7')
        self.assertIsNone(victim.poll())
        self.assertEqual(probe['picker_provider_kill'](str(victim.pid), '7'), {'killed': victim.pid})
        self.assertEqual(victim.wait(), -9)
        probe['picker_provider'] = lambda: {'provider': None}
        with self.assertRaisesRegex(RuntimeError, 'changed'):
            probe['picker_provider_kill'](str(victim.pid), '7')

    def test_the_guest_reads_the_provider_from_its_bus_name(self):
        probe = ProtocolClients.guest_probe(self)
        self.assertEqual(probe['PICKER_SERVICES'], {'provider': 'org.gnome.Nautilus'})
        probe['as_user'] = lambda *command: mock.Mock(stdout=json.dumps({'provider': 41}))
        probe['ime_pids'] = lambda match: [42]
        probe['process_identity'] = lambda pid: {'pid': pid, 'uid': probe['OWNER'].pw_uid}
        report = probe['picker_provider']()
        self.assertEqual((report['provider']['pid'], report['compositor']['pid']), (41, 42))
        probe['process_identity'] = lambda pid: {'pid': pid, 'uid': 0}
        with self.assertRaisesRegex(RuntimeError, 'session user'):
            probe['picker_provider']()

    def test_the_guest_says_why_a_caller_exited_on_its_own(self):
        """Run 52911900527 said only "No such file or directory: '/proc/28268'"."""
        probe = ProtocolClients.guest_probe(self)
        key, victim = 'cd' * 8, self.victim()
        victim.kill()
        victim.wait()
        with tempfile.TemporaryDirectory() as runtime:
            path = Path(runtime, f'tuna-vm-picker-x11-{key}.json')
            path.touch(0o600)
            path.write_text(json.dumps({'pid': victim.pid}))
            probe['RUNTIME'] = Path(runtime)
            for said, reported in ((None, 'wrote nothing'), ('Error flushing display: Broken pipe\n', 'Broken pipe')):
                if said:
                    path.with_suffix('.log').write_text(said)
                for action in ('state', 'stop'):
                    with self.assertRaisesRegex(RuntimeError, f'x11 picker client .* exited on its own: .*{reported}'):
                        probe['picker'](action, 'x11', key)

    def test_the_guest_says_where_a_caller_crashed(self):
        """Run 53078668696 said only "Segmentation fault (core dumped)"."""
        probe = ProtocolClients.guest_probe(self)
        record = ('           PID: 41 (python3)\n        Signal: 11 (SEGV)\n'
                  '                Stack trace of thread 41:\n                #0  0x01 gdk_x (libgtk-4.so.1 + 0x1)\n')
        answers = [mock.Mock(returncode=1, stdout='', stderr='No coredumps found.'),
                   mock.Mock(returncode=0, stdout=record, stderr='')]
        with mock.patch('subprocess.run', side_effect=answers) as run, mock.patch('time.sleep'):
            trace = probe['crash_trace'](41)
        self.assertIn('Stack trace of thread 41: | #0  0x01 gdk_x (libgtk-4.so.1 + 0x1)', trace)
        self.assertEqual(run.call_args.args[0][-1], '41')
        with mock.patch('subprocess.run', side_effect=FileNotFoundError('coredumpctl')):
            self.assertIn('no crash record', probe['crash_trace'](41))

    def test_the_guest_kills_a_caller_by_its_own_state_file(self):
        probe = ProtocolClients.guest_probe(self)
        key, victim = 'ab' * 8, self.victim()
        with tempfile.TemporaryDirectory() as runtime:
            path = Path(runtime, f'tuna-vm-picker-x11-{key}.json')
            path.write_text('{}')
            path.with_suffix('.cmd').write_text('{}')
            probe['RUNTIME'] = Path(runtime)
            probe['owned_json'] = lambda _: {'pid': victim.pid}
            checked = []
            probe['client_pid'] = lambda pid, name: checked.append((pid, name)) or pid
            with self.assertRaisesRegex(ValueError, 'bystander'):
                Path(runtime, f'tuna-vm-picker-bystander-{key}.json').write_text('{}')
                probe['picker']('kill', 'bystander', key)
            self.assertIsNone(victim.poll())
            # As its runuser parent does in the guest, reap it once it is killed.
            reaper = threading.Thread(target=victim.wait)
            reaper.start()
            self.assertEqual(probe['picker']('kill', 'x11', key), {'killed': victim.pid})
            reaper.join()
            self.assertEqual(victim.returncode, -9)
            self.assertIn((victim.pid, 'tuna-vm-picker'), checked)
            self.assertFalse(path.exists() or path.with_suffix('.cmd').exists())


class ImeGuest:
    """One GTK text field behind the installed IBus and the proof engine,
    typed at through QMP. `broken` names one missing behaviour."""
    LAYER = {'namespace': app.CANDIDATES_LAYER}

    def __init__(self, broken=None):
        self.broken, self.started, self.engine_on, self.held = broken, False, False, set()
        self.rect, self.pointer, self.drag = [400, 300, 480, 160], [0, 0], None
        self.text, self.buffer, self.leaked, self.clicked = '', '', '', []
        self.caret, self.frames = None, []

    # the engine and the field
    def cursor(self):
        if self.caret is None or self.broken != 'stale caret':
            self.caret = [self.rect[0] + 20 + 8 * len(self.text + self.buffer), self.rect[1] + 60, 0, 18]
        if self.broken == 'window-relative caret':
            return [20, 60, 0, 18]
        return self.caret

    def popup(self):
        if self.buffer != 'ni' or self.broken == 'no candidates':
            return None
        x, y, _, h = self.cursor()
        off = 80 if self.broken == 'misplaced candidates' else 0
        return {**self.LAYER, 'rect': [x - 6 + off, y + h, 120, 110]}

    def commit(self, text):
        self.text, self.buffer = self.text + text, ''

    def keys(self, *names, hold_ms=80):
        (name,) = names
        if self.broken == 'bypassed':
            self.text += name if len(name) == 1 else ''
        elif len(name) == 1:
            self.buffer += name
        elif name == 'spc':
            self.commit({'nihao': '你好'}[self.buffer])
        elif name == 'f2':
            seen = '|' + self.text + '|' + str(len(self.text))
            self.text = (self.text if self.broken == 'no deletion' else self.text[:-1]) + seen

    def cmd(self, command, **args):
        event = args['events'][0]
        if event['type'] == 'abs':
            ax, ay = (e['data']['value'] for e in args['events'])
            self.pointer = [ax * 1280 / 32767, ay * 800 / 32767]
        elif event['type'] == 'key':
            name, down = event['data']['key']['data'], event['data']['down']
            (self.held.add if down else self.held.discard)(name)
        elif event['data']['down']:
            self.drag = list(self.pointer) if 'meta_l' in self.held else None
            self.click()
        elif self.drag is not None:
            if self.broken != 'unmovable':
                self.rect[0] += round(self.pointer[0] - self.drag[0])
                self.rect[1] += round(self.pointer[1] - self.drag[1])
            self.drag = None

    def click(self):
        popup = self.popup()
        if popup is None or not app.inside(self.pointer, popup['rect']) or self.broken == 'dead candidates':
            return
        row = int((self.pointer[1] - popup['rect'][1] - 10) // 30)
        self.clicked.append([row, 1, 0])
        self.commit('你尼泥'[row])

    def frame(self, path):
        self.frames.append(Path(path).name)

    def state(self):
        window = {'id': 7, 'rect': list(self.rect), 'x11_window_id': None}
        popup = self.popup()
        preedit = '' if self.broken == 'no preedit' else self.buffer
        bytes_seen = self.broken == 'byte offsets'
        at = len(self.text.encode() if bytes_seen else self.text)
        return {'client': {'text': self.text, 'preedit': preedit}, 'window': window,
                'scene': {'windows': [window], 'focused': 7, 'layers': [popup] if popup else [],
                          'outputs': [{'name': 'Virtual-1', 'primary': True, 'rect': [0, 0, 1280, 800]}],
                          'interactive_move_window': None},
                'engine': {'surrounding': [self.text, at, at], 'cursor': list(self.cursor()),
                           'clicked': list(self.clicked)}}

    def run(self, action, *args, timeout=60):
        if action == 'app-ime-start':
            self.engine_on = True
            if self.broken == 'no engine':
                return {'app_error': 'RuntimeError: the proof engine did not become the global engine'}
            self.started = True
            identity = {name: {'uid': 1000, 'exe': exe, 'exe_uid': 0, 'exe_mode': 0o755, 'package': f'{package} 1-1'}
                        for name, (exe, package) in app.IME_BINARIES.items()}
            if self.broken == 'foreign daemon':
                identity['daemon']['exe'] = '/usr/local/bin/ibus-daemon'
            return {**self.state(), 'identity': identity, 'previous_engine': None}
        if action == 'app-ime-state':
            return self.state()
        if action == 'app-ime-stop':
            self.engine_on = self.started = False
            return {'stopped': True, 'engine': 'xkb:us::eng'}
        if action == 'app-scene':
            return self.state()['scene']
        if action == 'gates-a11y':
            if self.popup() is None:
                return {'nodes': []}
            return {'nodes': [{'name': c, 'toplevel': app.CANDIDATES_TITLE, 'extents': [30, 10 + 30 * i, 60, 30]}
                              for i, c in enumerate('你尼泥')]}
        raise AssertionError(action)

    def close(self):
        pass


class Ime(unittest.TestCase):
    def drive(self, broken=None):
        guest = ImeGuest(broken)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_ime()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/ime.json').read_text())
        # The engine never outlives the gate, whatever failed.
        self.assertFalse(guest.started or guest.engine_on)
        return failures, evidence, guest

    def test_the_installed_input_method_composes_in_a_gtk_field(self):
        failures, evidence, guest = self.drive()
        self.assertEqual(failures, [])
        self.assertEqual(guest.text, '你|你好|2尼')
        self.assertEqual(guest.clicked, [[1, 1, 0]])
        self.assertEqual(guest.frames, ['ime-preedit.png', 'ime-candidates.png'])
        self.assertEqual(guest.rect[:2], [400 + app.IME_MOVE[0], 300 + app.IME_MOVE[1]])
        self.assertEqual(evidence['preedit']['client'], {'text': '', 'preedit': 'nihao'})

    def test_each_missing_behaviour_fails(self):
        for broken, message in (('no engine', 'global engine'), ('foreign daemon', 'not the installed'),
                                ('bypassed', 'preedit'), ('no preedit', 'preedit'),
                                ('byte offsets', 'surrounding'), ('no deletion', 'F2'),
                                ('window-relative caret', 'outside the window'),
                                ('unmovable', 'did not move'), ('stale caret', 'did not follow'),
                                ('no candidates', 'candidate popup'),
                                ('misplaced candidates', 'not under the text cursor'),
                                ('dead candidates', 'clicking')):
            with self.subTest(broken):
                self.assertIn(message, '; '.join(self.drive(broken)[0]))

    def test_the_guest_reads_the_engine_log_by_its_last_values(self):
        probe = {'__name__': 'probe', '__file__': 'probe'}
        source = Path(__file__).resolve().parents[2] / 'packaging/marlin/vm-lane/tuna-vm-app-integration'
        with mock.patch('pwd.getpwnam', return_value=mock.Mock(pw_uid=1000)):
            exec(compile(source.read_text(), str(source), 'exec'), probe)
        prefix = 'tuna-ibus-test-engine: '
        log = ''.join(prefix + line + '\n' for line in (
            'properties registered', 'ready', 'surrounding  0 0', 'cursor 1 2 0 18', 'surrounding 你 好 3 2',
            'cursor -5 7 0 18', 'candidate clicked 1 1 0')) + prefix + 'cursor 9 9'
        self.assertEqual(probe['ime_engine_events'](log), {
            'ready': True, 'surrounding': ['你 好', 3, 2], 'cursor': [-5, 7, 0, 18], 'clicked': [[1, 1, 0]]})
        self.assertEqual(probe['ime_engine_events'](''), {
            'ready': False, 'surrounding': None, 'cursor': None, 'clicked': []})

    def test_the_vm_image_ships_the_engine_and_not_an_ibus_of_its_own(self):
        root = Path(__file__).resolve().parents[2]
        layer = (root / 'packaging/marlin/vm-lane/Containerfile').read_text()
        self.assertIn('COPY scripts/lib/tuna-ibus-test-engine.py /usr/libexec/tuna-ibus-test-engine\n', layer)
        installs = [line for line in layer.splitlines() if 'pacman -S' in line]
        self.assertTrue(installs)
        self.assertFalse(any('ibus' in line for line in installs))


class ProbeGuest:
    """A session whose protocol-probe runs answer as `answers` says; a probe
    without an entry passes."""
    def __init__(self, answers=None):
        self.answers, self.ran, self.connections = answers or {}, [], 0

    def connect(self):
        self.connections += 1
        return self

    def run(self, action, *args, timeout=60):
        if action != 'app-protocol-client':
            raise AssertionError(action)
        name, = args
        self.ran.append(name)
        answer = self.answers.get(name, {'probe': name, 'exit': 0, 'stdout': f'ok {name} works\n', 'stderr': ''})
        if isinstance(answer, Exception):
            raise answer
        return answer

    def close(self):
        pass


class ProtocolClients(unittest.TestCase):
    """V-PROTOCOL-CLIENTS: protocol-probe in the installed session."""
    ROOT = Path(__file__).resolve().parents[2]
    ORDER = ['xdg-foreign-v1', 'frame-pacing', 'idle-inhibit', 'xdg-dialog', 'activation']

    def drive(self, answers=None):
        guest = ProbeGuest(answers)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            # No QMP at all: a probe that needed input here would raise.
            lane = app.Lane(None, guest.connect, out, None, 'unix:path=/unused')
            failures = lane.run_protocol_clients()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/protocol-clients.json').read_text())
        # Whatever failed, every probe ran once, activation last.
        self.assertEqual(guest.ran, self.ORDER)
        self.assertEqual(list(evidence), self.ORDER)
        return failures, evidence, guest

    def test_all_five_pass(self):
        failures, evidence, _ = self.drive()
        self.assertEqual(failures, [])
        self.assertEqual(evidence['activation']['stdout'], 'ok activation works\n')

    def test_failing_probes_are_named_and_the_others_still_run(self):
        failures, evidence, _ = self.drive({
            'frame-pacing': {'probe': 'frame-pacing', 'exit': 1, 'stdout': 'ok first half\n',
                             'stderr': 'noise\nFAIL behind fifo barriers\n'},
            'xdg-dialog': {'probe': 'xdg-dialog', 'exit': 101, 'stdout': '', 'stderr': 'thread main panicked\n'}})
        self.assertEqual(len(failures), 2)
        self.assertEqual(failures[0], 'frame-pacing: exit 1: FAIL behind fifo barriers')
        self.assertIn('xdg-dialog: exit 101: no FAIL line', failures[1])
        self.assertIn('panicked', failures[1])
        self.assertEqual(evidence['frame-pacing']['exit'], 1)

    def test_a_timeout_an_agent_error_and_a_missing_binary_fail(self):
        failures, evidence, guest = self.drive({
            'xdg-foreign-v1': {'probe': 'xdg-foreign-v1', 'exit': 124, 'stdout': 'ok one\n', 'stderr': ''},
            'idle-inhibit': TimeoutError('guest lifecycle timed out'),
            'activation': {'app_error': 'RuntimeError: /usr/libexec/tuna-vm-protocol-probe is not installed'}})
        self.assertEqual([failure.split(':')[0] for failure in failures],
                         ['xdg-foreign-v1', 'idle-inhibit', 'activation'])
        self.assertIn('timed out', failures[0])
        self.assertIn('timed out', failures[1])
        self.assertIn('is not installed', failures[2])
        self.assertIn('timed out', evidence['idle-inhibit']['error'])
        # The channel a timeout poisoned was replaced for the next probe.
        self.assertEqual(guest.connections, 2)

    def test_exit_0_without_an_ok_line_fails(self):
        for stdout in ('', 'okay\n', 'not ok 1\n'):
            with self.subTest(stdout):
                failures, _, _ = self.drive({'idle-inhibit': {'probe': 'idle-inhibit', 'exit': 0,
                                                              'stdout': stdout, 'stderr': ''}})
                self.assertEqual(failures, ["idle-inhibit: exit 0 without an 'ok ' line"])

    def guest_probe(self):
        probe = {'__name__': 'probe', '__file__': 'probe'}
        source = self.ROOT / 'packaging/marlin/vm-lane/tuna-vm-app-integration'
        with mock.patch('pwd.getpwnam', return_value=mock.Mock(pw_uid=os.getuid(), pw_name='tuna-test',
                                                               pw_dir='/home/tuna-test')):
            exec(compile(source.read_text(), str(source), 'exec'), probe)
        return probe

    def test_the_guest_refuses_a_probe_outside_its_allowlist(self):
        probe = self.guest_probe()
        self.assertEqual(list(probe['PROTOCOL_PROBES']), self.ORDER)
        self.assertEqual(list(app.PROTOCOL_PROBES), self.ORDER)
        started = mock.Mock()
        probe['as_user'] = started
        for name in ('viewporter', 'text-input-v2', '', 'activation --state /etc/shadow', '../activation'):
            with self.subTest(name), self.assertRaisesRegex(ValueError, 'unknown protocol probe'):
                probe['protocol_client'](name)
        started.assert_not_called()

    def test_the_guest_runs_the_probe_as_the_owner_on_the_login_display(self):
        probe = self.guest_probe()
        probe['systemd_env'] = lambda: {'WAYLAND_DISPLAY': 'wayland-7', 'DISPLAY': ':0'}
        probe['ime_pids'] = lambda match: []
        with tempfile.NamedTemporaryFile() as binary:
            os.chmod(binary.name, 0o755)
            probe['PROTOCOL_PROBE'] = binary.name
            for name in self.ORDER:
                with self.subTest(name), mock.patch('subprocess.run', return_value=mock.Mock(
                        returncode=1, stdout='ok a\n' + 'x' * 9000, stderr='FAIL b\n' + 'y' * 9000)) as run:
                    result = probe['protocol_client'](name)
                argv = run.call_args.args[0]
                self.assertEqual(argv[:4], ['runuser', '-u', 'tuna-test', '--'])
                self.assertIn('WAYLAND_DISPLAY=wayland-7', argv)
                self.assertIn(f"XDG_RUNTIME_DIR={probe['RUNTIME']}", argv)
                state = [] if name == 'frame-pacing' else ['--state', str(probe['SCENE'])]
                command = argv[argv.index('timeout'):]
                self.assertRegex(command[1], '^--kill-after=')
                self.assertEqual(command[3:], [binary.name, name, *state])
                self.assertEqual((result['probe'], result['exit']), (name, 1))
                self.assertTrue(result['stdout'].startswith('ok a\n') and result['stderr'].startswith('FAIL b\n'))
                # qemu-ga truncates a large answer, which would hide the verdict.
                self.assertLess(len(json.dumps(result)), 10000)
            probe['systemd_env'] = lambda: {}
            with self.assertRaisesRegex(RuntimeError, 'WAYLAND_DISPLAY'):
                probe['protocol_client']('activation')
        with self.assertRaisesRegex(RuntimeError, 'is not installed'):
            probe['protocol_client']('activation')

    def test_a_probe_that_hangs_is_killed_and_leaves_no_process(self):
        probe = self.guest_probe()
        probe['user_env'] = lambda: {'WAYLAND_DISPLAY': 'wayland-0'}
        probe['PROTOCOL_TIMEOUT'] = 1
        with tempfile.TemporaryDirectory() as directory:
            # A real executable of its own, deaf to SIGTERM.
            binary, source = Path(directory, 'probe'), Path(directory, 'probe.c')
            source.write_text('#include <signal.h>\n#include <stdio.h>\n#include <unistd.h>\n'
                              'int main(void) { signal(SIGTERM, SIG_IGN); puts("ok one"); fflush(stdout);'
                              ' for (;;) pause(); }\n')
            subprocess.run(['cc', str(source), '-o', str(binary)], check=True)
            probe['PROTOCOL_PROBE'] = str(binary)
            probe['PROTOCOL_KILL_AFTER'] = 1
            real = subprocess.run

            def unprivileged(argv, **kwargs):
                return real(argv[argv.index('timeout'):], **kwargs)
            with mock.patch('subprocess.run', unprivileged):
                result = probe['protocol_client']('activation')
            self.assertIn(result['exit'], (124, 137, -9))
            self.assertEqual(result['stdout'], 'ok one\n')
            self.assertEqual(probe['ime_pids'](lambda proc: os.readlink(proc / 'exe') == str(binary)), [])

    def test_the_client_is_built_and_installed_for_the_integration_leg_only(self):
        import yaml
        jobs = yaml.safe_load((self.ROOT / '.github/workflows/ci.yml').read_text())['jobs']
        arch = jobs['arch-package']['steps']
        makepkg = next(i for i, step in enumerate(arch) if 'makepkg -f' in str(step.get('run', '')))
        build = next(i for i, step in enumerate(arch) if '--example protocol-probe' in str(step.get('run', '')))
        self.assertGreater(build, makepkg)
        self.assertIn('cargo build --locked --release -p tuna-compositor --example protocol-probe '
                      '--example shortcut-inhibit-client', arch[build]['run'])
        upload = next(step for step in arch if step.get('with', {}).get('name') == 'native-protocol-probe')
        for step in (arch[build], upload):
            self.assertEqual(step['if'], "contains(fromJSON(needs.select-lanes.outputs.lanes), 'marlin-vm')")
        self.assertEqual(upload['with']['if-no-files-found'], 'error')
        # upload-artifact keeps paths below the files' common directory, so
        # both land at the artifact's root, where the overlay copies from.
        paths = upload['with']['path'].split()
        self.assertEqual(paths, ['target/ci-arch/release/examples/protocol-probe',
                                 'target/ci-arch/release/examples/shortcut-inhibit-client'])
        root = os.path.commonpath([os.path.dirname(path) for path in paths])
        overlay = (self.ROOT / 'packaging/marlin/vm-lane/Containerfile.protocol-clients').read_text()
        self.assertEqual(re.findall(r'^COPY \S+ native-protocol-probe/(\S+) ', overlay, re.M),
                         [os.path.relpath(path, root) for path in paths])
        # Never in the package or its artifact.
        for client in ('protocol-probe', 'shortcut-inhibit-client'):
            self.assertNotIn(client, (self.ROOT / 'packaging/arch/PKGBUILD').read_text())

        downloads = [(name, step) for name, job in jobs.items() for step in job.get('steps', ())
                     if step.get('with', {}).get('name') == 'native-protocol-probe' and name != 'arch-package']
        self.assertEqual([(name, step['if']) for name, step in downloads],
                         [('marlin-vm', "matrix.profile == 'integration'")])
        steps = jobs['marlin-vm']['steps']
        ids = [step.get('id') for step in steps]
        self.assertLess(ids.index('build-fixture'), ids.index('gdm51-overlay'))
        fixture = steps[ids.index('build-fixture')]['run']
        # Run the shared step itself with a podman that only records.
        for profile, built in (('integration', True), ('lifecycle', False), ('autotz', False), ('suite-search', False),
                               ('colour', False), ('explicit-sync', False), (None, False)):
            with self.subTest(profile), tempfile.TemporaryDirectory() as directory:
                work = Path(directory)
                (work / 'bin').mkdir()
                (work / 'scripts').mkdir()
                for name, body in (('bin/sudo', 'echo "$@" >> "$LOG"'), ('scripts/tuna-explicit-sync-stage', ':')):
                    (work / name).write_text(f'#!/bin/sh\n{body}\n')
                    (work / name).chmod(0o755)
                (work / 'base-digest').write_text('sha256:0\n')
                (work / 'p.pkg.tar.zst').write_text('')
                env = {**os.environ, 'PATH': f"{work / 'bin'}:{os.environ['PATH']}", 'LOG': str(work / 'log'),
                       'PRODUCT_PACKAGE': 'p.pkg.tar.zst'}
                env.pop('MATRIX_PROFILE', None)
                if profile:
                    env['MATRIX_PROFILE'] = profile
                subprocess.run(['bash', '-e', '-c', fixture.replace('/mnt/vm', str(work))], cwd=work, env=env,
                               check=True, capture_output=True, timeout=30)
                log = (work / 'log').read_text()
                self.assertEqual('Containerfile.protocol-clients' in log, built)
                self.assertEqual('podman tag localhost/marlin-tuna-vm-protocol-clients:ci '
                                 'localhost/marlin-tuna-vm:ci' in log, built)

    def test_the_overlay_adds_the_clients_to_the_unchanged_product(self):
        overlay = (self.ROOT / 'packaging/marlin/vm-lane/Containerfile.protocol-clients').read_text()
        self.assertIn('\nCOPY --chmod=0755 native-protocol-probe/protocol-probe /usr/libexec/tuna-vm-protocol-probe\n',
                      overlay)
        self.assertIn('\nCOPY --chmod=0755 native-protocol-probe/shortcut-inhibit-client '
                      '/usr/libexec/tuna-vm-shortcut-inhibit-client\n', overlay)
        self.assertIn('sha256sum --check /usr/share/tuna-vm/shipped-payload.sha256', overlay)
        self.assertIn('test "$(pacman -Q tuna-desktop)" = "$(cat /usr/share/tuna-vm/shipped-package.txt)"', overlay)
        check = re.search(r'^RUN (.*?)\nLABEL', overlay, re.M | re.S).group(1).replace('\\\n', ' ')
        clients = ('/usr/libexec/tuna-vm-protocol-probe', '/usr/libexec/tuna-vm-shortcut-inhibit-client')
        good = 'libc.so.6 => /usr/lib/libc.so.6'
        # (what ldd says of one client, its status, that client's mode)
        cases = [(good, 0, 0o755, True), ('libdrm.so.2 => not found', 0, 0o755, False),
                 ('not a dynamic executable', 1, 0o755, False), (good, 0, 0o644, False)]
        for broken in range(len(clients)):
            for ldd, status, mode, passes in cases:
                with self.subTest(client=clients[broken], ldd=ldd, mode=mode), \
                        tempfile.TemporaryDirectory() as directory:
                    script = check
                    for index, client in enumerate(clients):
                        binary = Path(directory, f'client-{index}')
                        binary.write_text('')
                        binary.chmod(mode if index == broken else 0o755)
                        script = script.replace(client, str(binary))
                    script = (f'sha256sum() {{ :; }}; pacman() {{ :; }}; cat() {{ :; }}; '
                              f"ldd() {{ case $1 in *client-{broken}) echo '{ldd}'; return {status};; esac; "
                              f"echo '{good}'; }}; " + script)
                    done = subprocess.run(['sh', '-c', script], capture_output=True, text=True, timeout=30)
                    self.assertEqual(done.returncode == 0, passes, done.stderr)


class HeldClientGuest:
    """A login session for V-SHORTCUT-INHIBIT and V-VIEWPORTER: a consent
    question, PermissionStore, Super's overview and one focused client window,
    driven by the same QMP keys as the VM. `broken` names one fault."""
    APPS = {'allow': 'org.tuna.VmConsentAllow', 'deny': 'org.tuna.VmConsentDeny'}
    NAMES = {'allow': 'Tuna VM consent allow', 'deny': 'Tuna VM consent deny'}
    GREEN, RED = (51, 209, 122), (224, 27, 36)

    def __init__(self, broken=None, scale=1.0):
        self.broken, self.scale = broken, scale
        self.clients, self.order, self.store = {}, [], {}
        self.question = self.focus = None
        self.overview, self.pointer, self.asked, self.frames = False, [640, 400], [], []
        self.entries, self.taps = set(), []

    # ---- the session
    def top(self):
        return self.clients[self.order[-1]] if self.order else None

    def decide(self, client, allow, remember=True):
        if remember:
            self.store[self.APPS[client['role']] + '.desktop'] = ['GRANTED' if allow else 'DENIED']
        if (allow and self.broken != 'never active') or (not allow and self.broken == 'deny grants'):
            client['active'] = True
            client['output'].append('ACTIVE')

    def keys(self, *codes, hold_ms=80):
        if self.question is not None:
            client = self.clients[self.question]
            if codes == ('tab',):
                self.focus = 1 - self.focus
            elif codes in (('ret',), ('esc',)):
                allow = codes == ('ret',) and self.focus == 1
                self.question = None
                self.decide(client, allow)
            return
        client = self.top()
        if codes == ('meta_l',):
            self.taps.append((client or {}).get('role'))
            if client and client['active'] and self.broken != 'super leaks':
                return
            if self.broken != 'no overview':
                self.overview = not self.overview
        elif codes == ('esc',):
            if self.broken != 'stuck overview':
                self.overview = False
        elif codes == ('meta_l', 'esc') and client and client['active'] and self.broken != 'no escape':
            client['active'] = False
            client['output'].append('INACTIVE')

    def cmd(self, command, **args):
        if command == 'screendump':
            return self.screendump(**args)
        for event in args['events']:
            axis, value = event['data']['axis'], event['data']['value']
            size = (1280, 800)[axis == 'y'] / self.scale
            self.pointer[axis == 'y'] = round(value * size / 32767)

    def rect(self):
        size = (320, 200) if self.broken == 'wrong size' else (480, 300)
        return [101, 90, *size]

    def screendump(self, filename, format, device, head):
        assert (format, device, head) == ('ppm', 'tuna-gpu', 0)
        if self.broken == 'no frame':
            raise RuntimeError('screendump refused')
        rects = []
        if self.clients:
            x, y, w, h = self.rect()
            half = w // 2 if self.broken == 'uncropped' else 0
            edge = w - 40 if self.broken == 'wrong right edge' else w
            for left, right, colour in ((0, half, self.RED), (half, edge, self.GREEN), (edge, w, self.RED)):
                rects.append((round((x + left) * self.scale), round(y * self.scale),
                              round((right - left) * self.scale), round(h * self.scale), colour))
        write_ppm(filename, 1280, 800, rects=rects)

    def frame(self, path):
        self.frames.append(Path(path).name)

    # ---- the guest agent
    def scene(self):
        windows = [{'id': c['id'], 'app_id': c['app_id'], 'rect': self.rect()} for c in self.clients.values()]
        focused = None if self.question or self.overview or not windows else windows[-1]['id']
        return {'windows': windows, 'focused': focused, 'overview_open': self.overview,
                'layers': [{'namespace': app.CONSENT_LAYER}] if self.question else [],
                'pointer_position': list(self.pointer),
                'outputs': [{'name': 'Virtual-1', 'primary': True,
                             'rect': [0, 0, round(1280 / self.scale), round(800 / self.scale)]}]}

    def run(self, action, *args, timeout=60):
        if action == 'app-scene':
            return self.scene()
        if action == 'app-display':
            return {'monitors': [{'connector': 'Virtual-1', 'current': [1280, 800]}],
                    'logical': [logical(0, 0, ['Virtual-1'], True, scale=self.scale)]}
        if action == 'gates-a11y':
            if self.question is None:
                return {'nodes': []}
            role = self.clients[self.question]['role']
            who = 'this app' if self.broken == 'unnamed' else self.NAMES[role]
            rows = [(f'Allow {who} to inhibit shortcuts?', False), ('Deny', self.focus == 0), ('Allow', self.focus == 1)]
            return {'nodes': [{'name': n, 'depth': 4, 'focused': f, 'toplevel': app.CONSENT_TITLE} for n, f in rows]}
        if action == 'app-client-permissions':
            return {'permissions': dict(self.store)}
        role, key = args[:2]
        if action == 'app-client-start':
            if self.broken == 'missing client':
                return {'app_error': 'RuntimeError: the client is not installed'}
            self.entries.add(role)
            self.order.append(key)
            self.clients[key] = {'role': role, 'id': len(self.order), 'active': False, 'output': [],
                                 'app_id': self.APPS.get(role, 'tuna-probe-viewport')}
            if role == 'viewporter':
                self.clients[key]['output'] = (['FAIL bad_value was not raised'] if self.broken == 'probe fails'
                                               else ['ok three errors', 'ready'])
            return {'role': role}
        if action == 'app-client-stop':
            if self.broken == 'stop fails':
                raise TimeoutError('guest lifecycle timed out')
            if self.broken != 'window stays':
                self.clients.pop(key, None)
                self.order = [k for k in self.order if k != key]
            if self.question == key:
                self.question = None
            if 'keep' not in args:
                self.entries.discard(role)
                self.store.pop(self.APPS.get(role, '') + '.desktop', None)
            return {'stopped': key}
        client = self.clients[key]
        if action == 'app-client-request':
            client['output'].append('INACTIVE')
            stored = None if self.broken == 'forgets' else self.store.get(client['app_id'] + '.desktop')
            if self.broken == 'auto grant':
                client['output'].append('ACTIVE')
            if stored:
                self.decide(client, stored == ['GRANTED'], remember=False)
            else:
                self.question, self.focus = key, 0
                self.asked.append(client['role'])
            if self.broken == 'wrong store':
                self.store['org.tuna.VmConsentAllow.desktop'] = ['DENIED']
            return {'requested': key}
        assert action == 'app-client-state', action
        scene = self.scene()
        return {'alive': True, 'output': list(client['output']), 'scene': scene,
                'window': next(w for w in scene['windows'] if w['id'] == client['id'])}

    def close(self):
        pass


class HeldClients(unittest.TestCase):
    """V-SHORTCUT-INHIBIT and V-VIEWPORTER on the simulated session."""
    def drive(self, gate, evidence, **options):
        guest = HeldClientGuest(**options)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = getattr(lane, gate)()
            lane.close()
            steps = json.loads((Path(out) / 'app-integration' / evidence).read_text())
        return failures, steps, guest

    def consent(self, broken=None):
        return self.drive('run_shortcut_inhibit', 'shortcut-inhibit.json', broken=broken)

    def viewport(self, broken=None, scale=1.0):
        return self.drive('run_viewporter', 'viewporter.json', broken=broken, scale=scale)

    def assert_quiet(self, guest):
        """What V-PROTOCOL-CLIENTS' idle-inhibit check needs."""
        self.assertEqual((guest.clients, guest.question, guest.overview, guest.entries, guest.store),
                         ({}, None, False, set(), {}))

    def test_consent_is_asked_once_and_the_answer_decides_who_gets_super(self):
        failures, steps, guest = self.consent()
        self.assertEqual(failures, [])
        self.assertEqual(guest.asked, ['allow', 'deny'])
        # Allow: held by the client, then again after Super+Escape; Deny: once.
        self.assertEqual(guest.taps, ['allow', 'allow', 'deny'])
        self.assertEqual(steps['permissions'], {'org.tuna.VmConsentAllow.desktop': ['GRANTED'],
                                                'org.tuna.VmConsentDeny.desktop': ['DENIED']})
        # What did not happen was watched for, and that is on record.
        for role, watched in (('allow', ('before_answer', 'super_while_active')),
                              ('deny', ('before_answer', 'after_deny', 'remembered_quiet'))):
            for name in watched:
                self.assertGreaterEqual(len(steps[role][name]), 3, name)
        self.assertIn('shortcut-inhibit-allow-question.png', guest.frames)
        self.assert_quiet(guest)

    def test_each_broken_consent_contract_fails(self):
        for broken, message in (('auto grant', 'before the answer'), ('super leaks', 'reached the shell'),
                                ('no escape', 'Super+Escape'), ('deny grants', 'Deny'),
                                ('forgets', 'asked again'), ('unnamed', 'does not name'),
                                ('never active', 'Allow did not'), ('no overview', 'did not open the overview'),
                                ('wrong store', 'PermissionStore'), ('missing client', 'not installed')):
            with self.subTest(broken):
                failures, steps, guest = self.consent(broken)
                self.assertIn(message, '; '.join(failures))
                self.assertTrue(steps['allow'] and steps['deny'])
                self.assert_quiet(guest)

    def test_a_failed_allow_still_measures_deny(self):
        # `super leaks` leaves the overview open, `unnamed` the question.
        for broken, roles in (('no escape', ['allow']), ('super leaks', ['allow']), ('unnamed', ['allow', 'deny'])):
            with self.subTest(broken):
                failures, steps, guest = self.consent(broken)
                self.assertEqual(guest.asked, ['allow', 'deny'])
                self.assertEqual([f.split(':')[0] for f in failures if not f.startswith('PermissionStore')], roles)
                self.assertIn('before_answer', steps['deny'])

    def test_a_cleanup_that_fails_fails_the_gate(self):
        for broken, message in (('stop fails', 'timed out'), ('window stays', 'left behind'),
                                ('stuck overview', 'overview')):
            with self.subTest(broken):
                self.assertIn(message, '; '.join(self.consent(broken)[0]))
        for broken, message in (('stop fails', 'timed out'), ('window stays', 'left behind')):
            with self.subTest(broken):
                self.assertIn(message, '; '.join(self.viewport(broken)[0]))

    def test_the_viewport_shows_the_cropped_half_at_every_output_scale(self):
        for scale in (1.0, 1.25, 2.0):
            with self.subTest(scale):
                failures, steps, guest = self.viewport(scale=scale)
                self.assertEqual(failures, [])
                self.assertEqual(steps['pixels'], {place: [51, 209, 122] for place in ('left', 'middle', 'right')})
                self.assertFalse(app.inside(guest.pointer, guest.rect()))
                self.assert_quiet(guest)

    def test_each_broken_viewport_fails(self):
        for broken, message in (('uncropped', 'left'), ('wrong right edge', 'right'), ('wrong size', '480x300'),
                                ('missing client', 'not installed'), ('probe fails', 'bad_value was not raised'),
                                ('no frame', 'screendump')):
            with self.subTest(broken):
                failures, steps, guest = self.viewport(broken)
                self.assertIn(message, '; '.join(failures))
                self.assertTrue(steps)
                self.assert_quiet(guest)


class HeldClientHelper(unittest.TestCase):
    """The guest side: tuna-vm-app-integration's app-client-* actions."""
    KEY = '0123456789abcdef'

    def setUp(self):
        self.probe = ProtocolClients.guest_probe(self)
        self.probe['__file__'] = '/usr/libexec/tuna-vm-app-integration'
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.probe['RUNTIME'] = self.work
        self.probe['OWNER'].pw_gid, self.probe['OWNER'].pw_dir = os.getgid(), str(self.work)
        self.probe['user_env'] = lambda: {'WAYLAND_DISPLAY': 'wayland-0'}
        self.probe['scene'] = lambda: {'windows': []}
        self.users = []

        def as_user(*command, **kwargs):
            self.users.append(command)
            if command[0] == 'sh':
                return subprocess.run(command, check=True)
            return mock.Mock(stdout='{"permissions": {}}')
        self.probe['as_user'] = as_user

    ROOT = ProtocolClients.ROOT

    def test_only_the_fixed_clients_and_actions_run(self):
        spawned = self.probe['spawn_user'] = mock.Mock()
        self.assertEqual(sorted(self.probe['HELD_CLIENTS']), ['allow', 'deny', 'viewporter'])
        for role in ('xdg-dialog', '', 'allow deny', '../allow', 'org.tuna.VmConsentAllow'):
            for action in ('start', 'state', 'request', 'stop'):
                with self.subTest(role=role, action=action), self.assertRaisesRegex(ValueError, 'unknown held client'):
                    self.probe['held_client'](action, role, self.KEY)
        with self.assertRaisesRegex(ValueError, 'nonce'):
            self.probe['held_client']('start', 'allow', '../../etc')
        with self.assertRaisesRegex(ValueError, 'action'):
            self.probe['held_client']('exec', 'allow', self.KEY)
        with self.assertRaisesRegex(ValueError, 'action'):
            self.probe['held_client']('stop', 'allow', self.KEY, 'everything')
        with self.assertRaisesRegex(ValueError, 'asks for nothing'):
            self.probe['held_client']('request', 'viewporter', self.KEY)
        spawned.assert_not_called()

    def test_a_missing_binary_starts_nothing(self):
        spawned = self.probe['spawn_user'] = mock.Mock()
        for role in ('viewporter', 'allow', 'deny'):
            with self.subTest(role), self.assertRaisesRegex(RuntimeError, 'is not installed'):
                self.probe['held_client']('start', role, self.KEY)
        spawned.assert_not_called()

    def test_the_consent_client_waits_for_its_trigger_and_stop_leaves_nothing(self):
        binary, source = self.work / 'client', self.work / 'client.c'
        source.write_text('#include <stdio.h>\n#include <unistd.h>\n'
                          'int main(int c, char **v) { printf("app %s\\n", v[1]); fflush(stdout);'
                          ' while (access(v[2], F_OK)) usleep(1000);'
                          ' for (int i = 0; i < 3000; i++) puts("INACTIVE"); printf("half"); fflush(stdout);'
                          ' for (;;) pause(); }\n')
        subprocess.run(['cc', str(source), '-o', str(binary)], check=True)
        self.probe['HELD_CLIENTS'] = {role: str(binary) for role in ('allow', 'deny', 'viewporter')}
        children = []

        def spawn(*command, stdout, stderr):
            children.append(subprocess.Popen(command, stdout=stdout, stderr=stderr))
            self.addCleanup(children[-1].kill)
            return children[-1].pid
        self.probe['spawn_user'] = spawn

        def state(done):
            for _ in range(500):
                value = self.probe['held_client']('state', 'allow', self.KEY)
                if done(value):
                    return value
                threading.Event().wait(0.01)
            self.fail(f'no such state: {value}')
        self.probe['held_client']('start', 'allow', self.KEY)
        # Bounded by `timeout`, whatever becomes of the lane.
        self.assertEqual(children[0].args[0], 'timeout')
        entry = self.work / '.local/share/applications/org.tuna.VmConsentAllow.desktop'
        self.assertIn('Name=Tuna VM consent allow\n', entry.read_text())
        self.assertIn('NoDisplay=true\n', entry.read_text())
        waiting = state(lambda v: v['output'])
        self.assertEqual((waiting['output'], waiting['alive']), (['app org.tuna.VmConsentAllow'], True))
        with self.assertRaises(FileExistsError):
            self.probe['held_client']('start', 'allow', self.KEY)
        self.probe['held_client']('request', 'allow', self.KEY)
        answered = state(lambda v: len(v['output']) > 1)
        # Bounded, and no half line.
        self.assertLess(len(json.dumps(answered)), 10000)
        self.assertEqual(set(answered['output'][1:]), {'INACTIVE'})
        # `keep` leaves the app and its decision for the next client.
        self.probe['held_client']('stop', 'allow', self.KEY, 'keep')
        children[0].wait(10)
        self.assertTrue(entry.exists())
        self.assertFalse([c for c in self.users if 'user-consent-forget' in c])
        self.assertEqual(sorted(p.name for p in self.work.glob('tuna-vm-client-*')), [])
        self.probe['held_client']('stop', 'allow', self.KEY)
        self.assertFalse(entry.exists())
        self.assertEqual([c[2:] for c in self.users if 'user-consent-forget' in c],
                         [('user-consent-forget', 'org.tuna.VmConsentAllow.desktop')])

    def test_only_the_proof_apps_permissions_are_read_or_deleted(self):
        calls, table = [], {'org.tuna.VmConsentAllow.desktop': ['GRANTED'], 'org.example.Editor.desktop': ['DENIED']}

        class RemoteError(Exception):
            pass

        class Bus:
            def call_sync(self, name, path, interface, method, arguments, *rest):
                calls.append((name, method, arguments))
                if method == 'DeletePermission':
                    table.pop(arguments[1][2])
                return mock.Mock(unpack=lambda: (dict(table), 0))
        gio = mock.Mock(bus_get_sync=lambda *_: Bus())
        gio.DBusError.get_remote_error = lambda error: error.args[0]
        glib = mock.Mock(Variant=lambda signature, values: (signature, values), Error=RemoteError)
        modules = {'gi': mock.Mock(), 'gi.repository': mock.Mock(Gio=gio, GLib=glib)}
        store = 'org.freedesktop.impl.portal.PermissionStore'
        with mock.patch.dict(sys.modules, modules):
            self.assertEqual(self.probe['user_consent_permissions'](),
                             {'permissions': {'org.tuna.VmConsentAllow.desktop': ['GRANTED']}})
            self.assertEqual(calls, [(store, 'Lookup', ('(ss)', ('gnome', 'shortcuts-inhibitor')))])
            for other in ('org.example.Editor.desktop', 'org.tuna.VmConsentAllow', ''):
                with self.subTest(other), self.assertRaisesRegex(ValueError, 'not a proof app'):
                    self.probe['user_consent_permissions'](other)
            self.assertEqual(self.probe['user_consent_permissions']('org.tuna.VmConsentAllow.desktop'),
                             {'permissions': {}})
            self.assertEqual(table, {'org.example.Editor.desktop': ['DENIED']})
            # Nothing stored yet is an answer; any other D-Bus error is not.
            for name, answered in (('org.freedesktop.portal.Error.NotFound', True),
                                   ('org.freedesktop.DBus.Error.NoReply', False)):
                with mock.patch.object(Bus, 'call_sync', side_effect=RemoteError(name)):
                    if answered:
                        self.assertEqual(self.probe['user_consent_permissions'](), {'permissions': {}})
                    else:
                        self.assertRaises(RemoteError, self.probe['user_consent_permissions'])

    def test_the_scene_says_whether_the_overview_is_open(self):
        probe = ProtocolClients.guest_probe(self)
        probe['SCENE'] = self.work / 'state.json'
        probe['SCENE'].write_text('{"overview_open": true}')
        self.assertIs(probe['scene']()['overview_open'], True)


class X11Guest:
    """One X11 and one Wayland app under a GNOME-like window manager, driven
    by the same QMP events as the VM. `broken` names one missing behaviour."""
    def __init__(self, broken=None):
        self.broken, self.held, self.pointer = broken, set(), [0, 0]
        self.apps, self.recent, self.clipboard, self.shots, self.drag = {}, [], {}, [], None

    def app(self):
        return next((a for a in self.apps.values() if a['id'] == self.recent[-1] or a['dialog_id'] == self.recent[-1]))

    def scene(self):
        windows = []
        for a in self.apps.values():
            windows.append({'id': a['id'], 'rect': list(a['rect']), 'x11_window_id': a['xid']})
            if a['dialog'] is not None:
                x, y, w, h = a['rect']
                off = 40 if self.broken == 'uncentred dialog' else 0
                windows.append({'id': a['dialog_id'], 'rect': [x + (w - 200) // 2 + off, y + (h - 120) // 2, 200, 120],
                                'x11_window_id': a['dialog']['xid'],
                                'parent_window_id': None if self.broken == 'orphan dialog' else a['id']})
        return {'windows': windows, 'focused': self.recent[-1], 'stacking': list(self.recent),
                'outputs': [{'name': 'Virtual-1', 'primary': True, 'rect': [0, 0, 1280, 800]}],
                'interactive_move_window': None}

    def state(self, role):
        a = self.apps[role]
        client = {k: copy.deepcopy(a[k]) for k in ('xid', 'size', 'keys', 'copied', 'pasted', 'dialog')}
        window = next(w for w in self.scene()['windows'] if w['id'] == a['id'])
        return {'client': client, 'window': window, 'scene': self.scene()}

    def run(self, action, *args, timeout=60):
        if action == 'app-x11-app-start':
            role, x11 = args[0], args[0] == 'x11'
            if self.broken == 'no x11 app' and x11:
                return {'app_error': 'RuntimeError: the x11 app did not map and take focus'}
            ident = 10 if x11 else 20
            self.apps[role] = {'role': role, 'id': ident, 'dialog_id': ident + 1, 'rect': [400, 200, 360, 240],
                               'xid': 0x400 if x11 else None, 'size': [360, 240], 'keys': 0, 'copied': None,
                               'pasted': [], 'dialog': None}
            self.recent.append(ident)
            return self.state(role)
        if action == 'app-x11-app-state':
            return self.state(args[0])
        if action == 'app-x11-app-stop' and args[0] not in self.apps:
            return {'app_error': 'FileNotFoundError: no state file'}
        if action == 'app-x11-app-stop':
            self.recent.remove(self.apps.pop(args[0])['id'])
            return {'stopped': 1}
        if action == 'app-scene':
            return self.scene()
        if action == 'app-screenshots-list':
            return {'names': list(self.shots)}
        if action == 'app-screenshots-take':
            self.shots.remove(args[0])
            whole = self.broken == 'whole screen capture'
            pixels = [[255, 0, 255, 255]] * 5
            return {'size': [1280, 800] if whole else self.app()['rect'][2:],
                    'pixels': [[40, 40, 40, 255], *pixels[1:]] if whole else pixels}
        raise AssertionError(action)

    def close(self):
        pass

    def keys(self, *names, hold_ms=80):
        a = self.app()
        if names == ('alt', 'tab'):
            self.recent.insert(0, self.recent.pop())
        elif a['dialog'] is not None:
            a['dialog']['keys'] += 1
            if self.broken == 'parent takes keys':
                a['keys'] += 1
            if names == ('esc',):
                a['dialog'] = None
                self.recent.remove(a['dialog_id'])
        elif names == ('d',):
            a['keys'] += 1
            a['dialog'] = {'xid': 0x500, 'keys': 0}
            self.recent.append(a['dialog_id'])
        elif names == ('c',):
            a['keys'] += 1
            a['copied'] = f"{a['role']} {a['keys']}"
            for role in self.apps:
                if role == a['role'] or self.broken != 'no bridge':
                    self.clipboard[role] = a['copied']
        elif names == ('v',):
            a['keys'] += 1
            a['pasted'].append(self.clipboard.get(a['role']))

    def frame(self, path):
        pass

    def cmd(self, command, **args):
        if command == 'screendump':
            x, y, w, h = self.apps['x11']['rect']
            painted = (x, y, w - 60, h) if self.broken == 'unpainted growth' else (x, y, w, h)
            write_ppm(args['filename'], 1280, 800, rects=[(*painted, (255, 0, 255))])
            return
        event = args['events'][0]
        if event['type'] == 'abs':
            ax, ay = (e['data']['value'] for e in args['events'])
            self.pointer = [ax * 1280 / 32767, ay * 800 / 32767]
        elif event['type'] == 'key':
            name, down = event['data']['key']['data'], event['data']['down']
            (self.held.add if down else self.held.discard)(name)
            if name == 'print' and down and 'alt' in self.held and self.broken != 'no capture':
                self.shots.append('Screenshot From 2026-12-22 10-00-00.png')
        elif event['data']['button'] == 'middle' and 'meta_l' in self.held:
            if event['data']['down']:
                self.drag = list(self.pointer)
            elif self.broken != 'no resize':
                a = self.app()
                a['rect'][2] += round(self.pointer[0] - self.drag[0])
                a['rect'][3] += round(self.pointer[1] - self.drag[1])
                if self.broken != 'client keeps its size':
                    a['size'] = a['rect'][2:]


class X11Apps(unittest.TestCase):
    def drive(self, broken=None):
        guest = X11Guest(broken)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_x11_apps()
            lane.close()
            self.assertTrue((Path(out) / 'app-integration/x11-apps.json').exists())
        self.assertEqual(guest.apps, {})
        self.assertEqual(set(failures), set(app.X11_APP_GATES))
        return {gate for gate, problems in failures.items() if problems}, failures

    def test_a_working_session_passes_all_four_gates(self):
        self.assertEqual(self.drive()[0], set(), self.drive()[1])

    def test_each_missing_behaviour_fails_its_own_gate_alone(self):
        for broken, gate in (('no resize', 'V-X11-RESIZE'), ('client keeps its size', 'V-X11-RESIZE'),
                             ('unpainted growth', 'V-X11-RESIZE'), ('orphan dialog', 'V-X11-DIALOG'),
                             ('uncentred dialog', 'V-X11-DIALOG'), ('parent takes keys', 'V-X11-DIALOG'),
                             ('no bridge', 'V-X11-CLIPBOARD'), ('no capture', 'V-X11-CAPTURE'),
                             ('whole screen capture', 'V-X11-CAPTURE')):
            with self.subTest(broken=broken):
                self.assertEqual(self.drive(broken)[0], {gate})

    def test_an_x11_app_that_never_starts_fails_every_gate(self):
        self.assertEqual(self.drive('no x11 app')[0], set(app.X11_APP_GATES))


class ShortcutGuest:
    """The portal, GNOME Settings' provider dialog and the keyboard as
    V-GLOBAL-SHORTCUTS meets them. Each flag breaks one contract."""
    IDS = {'native': 'org.tuna.VmShortcutsNative', 'flatpak': 'org.tuna.VmShortcuts'}
    BINARIES = {'frontend': 'xdg-desktop-portal', 'backend': 'xdg-desktop-portal-gnome',
                'provider': 'gnome-control-center-global-shortcuts-provider'}

    def __init__(self, **faults):
        self.faults, self.store, self.clients = faults, {}, {}
        self.dialog = self.consent = None
        self.granted, self.generation, self.held, self.dialogs = False, 1, [], 0

    # ---- QEMU
    def frame(self, path):
        pass

    def keys(self, *codes):
        if self.consent is not None:
            if codes == ('tab',):
                self.consent = (self.consent + 1) % 2
            elif codes == ('ret',):
                self.granted, self.consent = self.consent == 1, None
            return
        dialog = self.dialog
        if dialog is None:
            return
        if codes == ('esc',):
            self.dialog = None
            self.answer(dialog, None)
        elif codes == ('tab',):
            dialog['focus'] = (dialog['focus'] + 1) % len(self.stops())
        elif codes == ('ret',):
            stop = self.stops()[dialog['focus']]
            if stop == 'row':
                dialog.update(editing='keys', focus=0)
                if not self.granted:
                    self.consent = 0
            elif stop == 'Done':
                dialog.update(editing=None, focus=0, trigger=dialog['new'])
            elif stop == 'Add':
                self.dialog = None
                self.answer(dialog, dialog['trigger'])
        elif dialog['editing'] == 'keys' and codes[:2] == ('ctrl', 'alt'):
            dialog.update(editing='done', new='<Control><Alt>' + codes[2])

    def cmd(self, command, **arguments):
        (event,) = arguments['events']
        name, down = event['data']['key']['data'], event['data']['down']
        if down:
            self.held.append(name)
        else:
            self.held.remove(name)
        chord = {'ctrl', 'alt'} < set(self.held) or (not down and {'ctrl', 'alt'} == set(self.held))
        for client in self.clients.values():
            if chord and client.get('trigger') == '<Control><Alt>' + name and not client.get('stale'):
                self.emit(client, {'event': 'Activated' if down else 'Deactivated', 'id': 'tuna-vm',
                                   'session': client['session']})

    # ---- the provider's dialog
    def stops(self):
        return {None: ('Cancel', 'Add', 'row'), 'keys': ('Cancel',), 'done': ('Cancel', 'Done')}[
            self.dialog['editing']]

    def open(self, client, trigger):
        self.dialogs += 1
        self.dialog = {'client': client, 'trigger': trigger, 'editing': None, 'focus': 0}

    def answer(self, dialog, trigger):
        client = dialog['client']
        bound = any(e['event'] == 'bound' for e in client['events'])
        if trigger is None:
            self.emit(client, {'event': 'bound', 'response': 2, 'shortcuts': []})
            if self.faults.get('cancel_persists'):
                self.store[client['app']] = '<Control><Alt>y'
            return
        self.store[client['app']] = trigger
        if not (bound and self.faults.get('rebind_ignored')):
            client['trigger'] = trigger
        self.emit(client, {'event': 'changed' if bound else 'bound', 'response': 0,
                           'shortcuts': [self.shortcut(trigger)]})

    @staticmethod
    def shortcut(trigger):
        return {'id': 'tuna-vm', 'description': 'Tuna VM shortcut', 'trigger': 'Press ' + trigger}

    @staticmethod
    def emit(client, event):
        client['events'].append(event)

    def nodes(self):
        row = [{'role': 'button', 'name': s, 'depth': 3} if s != 'row'
               else {'role': 'list item', 'name': '', 'depth': 3} for s in self.stops()]
        for index, node in enumerate(row):
            node['focused'] = index == self.dialog['focus'] and self.consent is None
        nodes = []
        for node in row:
            nodes.append(node)
            if node['role'] == 'list item':
                nodes.append({'role': 'label', 'name': 'Tuna VM shortcut', 'depth': 5, 'focused': False})
        if self.dialog['editing'] == 'keys':
            nodes.append({'role': 'label', 'name': 'Enter new keyboard shortcut for “Tuna VM shortcut”',
                          'depth': 5, 'focused': False})
        return nodes

    # ---- the guest agent
    def scene(self):
        windows = [{'id': 7, 'app_id': 'org.gnome.Settings.GlobalShortcutsProvider',
                    'rect': [400, 200, 480, 300]}] if self.dialog else []
        return {'windows': windows, 'focused': 7 if self.dialog and self.consent is None else None,
                'layers': [{'namespace': 'tuna-shortcut-consent', 'rect': [0, 0, 1280, 800]}]
                if self.consent is not None else []}

    def identity(self):
        return {name: {'uid': 1000, 'pid': 100 * self.generation + n, 'exe': f'/usr/lib/{binary}',
                       'exe_uid': 0, 'exe_mode': 0o755, 'package': f'{binary} 51.0-1', 'start_ticks': self.generation}
                for n, (name, binary) in enumerate(self.BINARIES.items())}

    def run(self, action, *args, timeout=60):
        action = action.removeprefix('app-shortcuts-')
        if action == 'install':
            return {'installed': 'org.tuna.VmShortcuts'}
        if action == 'restart':
            self.generation += not self.faults.get('restart_keeps_processes')
            for client in self.clients.values():
                client['stale'] = True
            return {}
        if action == 'identity':
            return self.identity()
        if action == 'tree':
            return {'nodes': self.nodes()}
        if action == 'gates-a11y':
            return {'nodes': [{'role': 'button', 'name': n, 'toplevel': 'Allow inhibiting shortcuts', 'depth': 4,
                               'focused': i == self.consent} for i, n in enumerate(('Deny', 'Allow'))]}
        if action == 'app-scene':
            return self.scene()
        role, key = args[:2]
        if action == 'start':
            client = self.clients[key] = {'role': role, 'events': [], 'app': self.IDS.get(role)}
            if role == 'unidentified' and not self.faults.get('unidentified_admitted'):
                self.emit(client, {'event': 'refused', 'stage': 'CreateSession', 'error':
                                   'GDBus.Error:org.freedesktop.portal.Error.NotAllowed: An app id is required'})
                return {}
            client['session'] = '/session/' + key
            self.emit(client, {'event': 'session', 'response': 0, 'session': client['session']})
            stored = self.store.get(client['app'])
            if stored and not self.faults.get('forgets'):
                client['trigger'] = stored
                self.emit(client, {'event': 'bound', 'response': 0, 'shortcuts': [self.shortcut(stored)]})
            elif role != 'unidentified':
                self.open(client, '<Control><Alt>' + args[2])
            return {}
        client = self.clients[key]
        if action == 'configure':
            self.open(client, client['trigger'])
            return {}
        if action == 'stop':
            del self.clients[key]
            return {}
        assert action == 'state', action
        app_id = client['app'] if not self.faults.get('shared_identity') else self.IDS['native']
        stored = self.store.get(app_id)
        return {'events': copy.deepcopy(client['events']), 'alive': True,
                'sandboxed': role == 'flatpak' and not self.faults.get('unsandboxed'),
                'persisted': f"[('tuna-vm', {{'shortcuts': <['{stored}']>}})]" if stored else '@a(sa{sv}) []'}

    def close(self):
        pass


MOUNT = '/run/user/1000/doc'
# Where a Flatpak app finds the same documents.
SANDBOX_MOUNT = '/run/flatpak/doc'


class DocumentVerdicts(unittest.TestCase):
    """V-PICKER-FLATPAK's pure checks, each with inputs that must fail."""
    def test_a_grant_is_one_file_in_its_own_document_directory(self):
        self.assertEqual(app.document_id(f'file://{MOUNT}/3fa9/a%2Db.txt', MOUNT, 'a-b.txt'), '3fa9')
        for uri in ('file:///home/tuna-test/a-b.txt', f'file://{MOUNT}/a-b.txt', f'file://{MOUNT}/3fa9/other.txt',
                    f'file://{MOUNT}/3fa9/x/a-b.txt', f'file://{MOUNT}/../a-b.txt', f'file://{MOUNT}2/3fa9/a-b.txt',
                    f'https://{MOUNT}/3fa9/a-b.txt', f'file://host{MOUNT}/3fa9/a-b.txt', ''):
            self.assertIsNone(app.document_id(uri, MOUNT, 'a-b.txt'), uri)

    def test_a_sandboxed_app_is_answered_with_its_own_mount(self):
        # ci.yml run 51476073179: GetMountPoint told a host process MOUNT.
        for doc, name in (('q5W2AG18UeDzVn2PSTfLsA', 'tuna-vm-documents-acb39f43fca85d8e.txt'),
                          ('R6c50RaVo0q1IC0URYMrBw', 'tuna-vm-documents-6ef141abca52bdec.txt')):
            uri = f'file:///run/flatpak/doc/{doc}/{name}'
            self.assertEqual(app.document_id(uri, MOUNT, name), doc)
            self.assertIsNone(app.response_problem('accept', {'response': 0, 'uris': [uri]}, MOUNT, name))
        doc = 'nl_5dRXU-KpEbC2doe5J5w'
        self.assertEqual(app.document_id(f'file://{MOUNT}/{doc}/a.txt', MOUNT, 'a.txt'), doc)
        for uri in (f'file:///run/flatpak/other/{doc}/a.txt', f'file://{SANDBOX_MOUNT}/{doc}/x/a.txt',
                    f'file://{SANDBOX_MOUNT}/{doc}/other.txt', f'file://{SANDBOX_MOUNT}/a.txt',
                    f'file://{SANDBOX_MOUNT}/../a.txt', f'file://{SANDBOX_MOUNT}/{doc}%0A/a.txt',
                    f'file://{SANDBOX_MOUNT}2/{doc}/a.txt', f'file:///x{SANDBOX_MOUNT}/{doc}/a.txt',
                    f'https://{SANDBOX_MOUNT}/{doc}/a.txt', f'file://host{SANDBOX_MOUNT}/{doc}/a.txt',
                    'file:///home/tuna-test/a.txt', 'file:///var/home/tuna-test/a.txt'):
            self.assertIsNone(app.document_id(uri, MOUNT, 'a.txt'), uri)

    def test_a_response_matches_the_users_decision(self):
        good = f'file://{MOUNT}/3fa9/a.txt'

        def problem(outcome, code, *uris):
            return app.response_problem(outcome, {'response': code, 'uris': list(uris)}, MOUNT, 'a.txt')
        self.assertIsNone(problem('cancel', 1))
        self.assertIsNone(problem('accept', 0, good))
        for bad in (('cancel', 0), ('cancel', 2), ('cancel', 1, good), ('accept', 1), ('accept', 0),
                    ('accept', 0, good, good), ('accept', 2, good), ('accept', 0, 'file:///home/tuna-test/a.txt')):
            self.assertIsNotNone(problem(*bad), bad)

    def test_only_the_app_is_granted_the_chosen_file(self):
        def problems(method='OpenFile', path='/home/t/a.txt', apps=None, listed=('3fa9',)):
            apps = {app.DOCUMENTS_APP: ['read', 'write']} if apps is None else apps
            return app.grant_problems(method, '3fa9', '/home/t/a.txt',
                                      {doc: {'path': path, 'apps': apps} for doc in listed}, {})
        self.assertEqual(problems(), [])
        self.assertEqual(problems(apps={app.DOCUMENTS_APP: ['read']}), [])
        for bad in ({'listed': ()}, {'listed': ('3fa9', '4')}, {'path': '/home/t/b.txt'}, {'apps': {}},
                    {'apps': {app.DOCUMENTS_APP: ['write']}},
                    {'method': 'SaveFile', 'apps': {app.DOCUMENTS_APP: ['read']}},
                    {'apps': {app.DOCUMENTS_APP: ['read'], 'org.tuna.VmShortcuts': ['read']}}):
            self.assertTrue(problems(**bad), bad)

    def test_a_denied_read_ran_and_returned_nothing(self):
        denied = {'event': 'probe', 'what': 'sibling', 'stage': 'after', 'error': 'No such file or directory',
                  'content': ''}
        self.assertIsNone(app.unread_problem([denied], 'after', 'sibling'))
        for events in ([], [dict(denied, stage='before')], [dict(denied, error='')], [dict(denied, content='x')]):
            self.assertIsNotNone(app.unread_problem(events, 'after', 'sibling'), events)


class DocumentsGuest:
    """The Flatpak caller, the portal and Nautilus as V-PICKER-FLATPAK meets
    them. Each fault breaks one contract."""
    TARGET, SIBLING = '/home/tuna-test/tuna-vm-documents-{}.txt', '/home/tuna-test/tuna-vm-ungranted-{}.txt'

    def __init__(self, *faults):
        self.faults, self.client, self.dialog, self.typed = faults, None, False, ''
        self.documents, self.files, self.stops, self.count = {}, {}, 0, 0

    def frame(self, path):
        pass

    def close(self):
        pass

    def emit(self, event, **fields):
        self.client['events'].append(dict(fields, event=event))

    def probe(self, stage, what, content=None):
        self.emit('probe', stage=stage, what=what, error='' if content else 'No such file or directory',
                  content=content or '')

    def keys(self, *codes):
        if codes not in (('esc',), ('ret',)):
            self.typed += {'minus': '-', 'dot': '.'}.get(codes[0], codes[0])
        elif self.dialog:
            self.dialog = 'stuck' in self.faults
            self.answer(codes == ('ret',))

    def answer(self, accepted):
        method, target, content = (self.client[k] for k in ('method', 'target', 'content'))
        name = target.rsplit('/', 1)[1]
        if accepted and method == 'OpenFile' and self.typed != name:
            raise AssertionError(f'typed {self.typed}')
        if not accepted:
            if 'cancel grants' in self.faults:
                self.grant(target)
            if 'cancel writes' in self.faults:
                self.files[target] = ''
            self.emit('response', response=1, uris=[])
        else:
            doc = self.grant(target)
            uri = f'file://{SANDBOX_MOUNT}/{doc}/{name}' if 'host uri' not in self.faults else f'file://{target}'
            self.emit('response', response=0, uris=[uri])
            if method == 'OpenFile':
                self.probe('after', 'granted', content if 'wrong bytes' not in self.faults else 'other')
                self.probe('after', 'sibling', 'secret' if 'sibling readable' in self.faults else None)
                self.probe('after', 'sibling-mount', 'secret' if 'folder granted' in self.faults else None)
            else:
                self.emit('written', error='')
                self.files[target] = content if 'write lost' not in self.faults else ''
        self.emit('done')

    def grant(self, path):
        self.count += 1
        apps = {app.DOCUMENTS_APP: ['read', 'write']}
        if 'shared grant' in self.faults:
            apps['org.tuna.VmShortcuts'] = ['read']
        doc = f'nl_5dRXU-KpEbC2doe5J{self.count}w'
        self.documents[doc] = {'path': path, 'apps': apps}
        return doc

    def run(self, action, *args, timeout=60):
        action = action.removeprefix('app-documents-')
        if action == 'install':
            return {'installed': app.DOCUMENTS_APP}
        key = args[0]
        if action == 'start':
            method = args[1]
            self.typed = ''
            self.client = {'method': method, 'target': self.TARGET.format(key), 'content': 'c' + key, 'events': []}
            if method == 'OpenFile':
                self.files[self.client['target']] = self.client['content']
            self.probe('before', 'target', 'c' if 'host readable' in self.faults else None)
            self.probe('before', 'sibling')
            self.emit('ready', handle='wayland:abc')
            return {'target': self.client['target'], 'sibling': self.SIBLING.format(key),
                    'content': self.client['content']}
        if action == 'request':
            if 'refused' in self.faults:
                self.emit('refused', error='NotAllowed')
            else:
                self.dialog = True
            return {}
        if action == 'state':
            caller = {'id': 5, 'app_id': app.DOCUMENTS_APP, 'rect': [90, 66, 1100, 700]}
            windows = [caller]
            if self.dialog:
                windows.append({'id': 6, 'rect': [240 + 30 * ('off centre' in self.faults), 116, 800, 600],
                                'parent_window_id': None if 'no parent' in self.faults else 5})
            focused = 6 if self.dialog else None if 'focus lost' in self.faults and self.client['events'][-1][
                'event'] == 'done' else 5
            return {'events': copy.deepcopy(self.client['events']), 'alive': True, 'window': caller,
                    'sandboxed': 'unsandboxed' not in self.faults, 'scene': {'windows': windows, 'focused': focused}}
        if action == 'result':
            target = self.client['target']
            return {'mount': MOUNT, 'documents': copy.deepcopy(self.documents),
                    'file': {'path': target, 'exists': target in self.files, 'content': self.files.get(target)}}
        assert action == 'stop', action
        self.stops += 1
        self.client, self.dialog = None, False
        self.documents, self.files = {}, {}
        if 'stop fails' in self.faults:
            return {'app_error': 'RuntimeError: the caller did not exit'}
        return {}


class PickerFlatpak(unittest.TestCase):
    def play(self, *faults):
        guest = DocumentsGuest(*faults)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_picker_flatpak()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/picker-flatpak.json').read_text())
        # Every started caller is stopped, whatever failed.
        self.assertEqual(guest.stops, len(app.PICKER_CASES))
        return failures, evidence

    def test_only_the_chosen_document_is_granted(self):
        failures, evidence = self.play()
        self.assertEqual(failures, [])
        self.assertEqual([(c['method'], c['outcome']) for c in evidence['cases']], list(app.PICKER_CASES))

    def test_each_broken_contract_fails(self):
        for fault, message in (('unsandboxed', 'sandbox'), ('host readable', 'before'), ('refused', 'NotAllowed'),
                               ('no parent', 'focused child'), ('off centre', 'centred'), ('stuck', 'focus'),
                               ('cancel grants', 'granted'), ('cancel writes', 'created'),
                               ('host uri', 'accept answered'), ('wrong bytes', 'exact content'),
                               ('sibling readable', 'sibling'), ('folder granted', 'sibling-mount'),
                               ('write lost', 'chosen host path'), ('shared grant', 'VmShortcuts'),
                               ('focus lost', 'focus'), ('stop fails', 'did not exit')):
            with self.subTest(fault=fault):
                self.assertIn(message, '; '.join(self.play(fault)[0]))


class GlobalShortcuts(unittest.TestCase):
    def play(self, **faults):
        guest = ShortcutGuest(**faults)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_shortcuts()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/global-shortcuts.json').read_text())
        self.assertEqual(guest.held, [])
        self.assertEqual(guest.clients, {})
        return failures, evidence, guest

    def test_native_and_flatpak_callers_bind_rebind_and_survive_restarts(self):
        failures, evidence, guest = self.play()
        self.assertEqual(failures, [])
        # Per caller: cancelled, added, reconfigured; the two restarts ask nothing.
        self.assertEqual(guest.dialogs, 6)
        self.assertEqual(guest.store, {'org.tuna.VmShortcutsNative': '<Control><Alt>u',
                                       'org.tuna.VmShortcuts': '<Control><Alt>o'})
        self.assertEqual({(r['role'], r['case']): r['result'] for r in evidence['cases']},
                         {(role, case): 'passed' for role, cases in app.SHORTCUT_CASES.items() for case in cases})

    def test_each_broken_contract_fails(self):
        for fault, message in (('unidentified_admitted', 'without an app ID'), ('cancel_persists', 'cancel'),
                               ('rebind_ignored', 'rebind'), ('forgets', 'restart'),
                               ('restart_keeps_processes', 'same process'), ('unsandboxed', 'sandbox'),
                               ('shared_identity', 'flatpak')):
            with self.subTest(fault=fault):
                failures, evidence, _ = self.play(**{fault: True})
                self.assertIn(message, '; '.join(failures))
                self.assertIn('failed', {row['result'] for row in evidence['cases']})

    def test_a_case_never_reached_is_unmeasured_not_passed(self):
        _, evidence, _ = self.play(rebind_ignored=True)
        results = {(r['role'], r['case']): r['result'] for r in evidence['cases']}
        self.assertEqual(results['native', 'add'], 'passed')
        self.assertEqual(results['native', 'rebind'], 'failed')
        self.assertEqual(results['native', 'app-restart'], 'unmeasured')

    def test_accelerators_compare_by_keys_not_spelling(self):
        self.assertEqual(app.accelerators("Press <Control><Alt>y"), [frozenset({'control', 'alt', 'y'})])
        self.assertEqual(app.accelerators("[('a', {'shortcuts': <['<Alt><Primary>y']>})]"),
                         app.accelerators('<ctrl><alt>Y'))
        self.assertEqual(app.accelerators('@a(sa{sv}) []'), [])

    def test_a_press_is_activations_then_one_release(self):
        down = {'event': 'Activated', 'id': 'tuna-vm', 'session': '/s'}
        up = dict(down, event='Deactivated')
        self.assertIsNone(app.chord_problem([down, down, up], '/s'))
        for events in ([], [down], [up], [up, down], [down, up, up], [down, up, down],
                       [dict(down, session='/other'), up], [dict(down, id='x'), up]):
            self.assertIsNotNone(app.chord_problem(events, '/s'), events)

    def test_an_identity_must_be_the_installed_root_owned_binary(self):
        good = ShortcutGuest().identity()
        self.assertEqual(app.shortcut_identity_problems(good), [])
        for change in ({'uid': 0}, {'exe_uid': 1000}, {'exe_mode': 0o777}, {'exe': '/tmp/provider'}, {'package': None}):
            bad = dict(good, provider=dict(good['provider'], **change))
            self.assertTrue(app.shortcut_identity_problems(bad), change)
        self.assertTrue(app.shortcut_identity_problems(dict(good, provider=None)))


class TransientGuest:
    """A guest with the two Flatpaks of V-INTROSPECT-TRANSIENT.

    Its portal backend caches the app state as xdg-desktop-portal-gnome 51's
    background.c does: it asks Introspect again only when the running apps
    change or it holds no state. Each fault breaks one rule."""
    HOST, APP = 'org.tuna.VmSandboxHost', 'org.tuna.VmSandbox'

    def __init__(self, fault=None):
        self.fault, self.log = fault, []
        self.clients, self.locked = set(), False
        self.running, self.cache = {}, {}

    def parented(self):
        return {'dialog', 'host'} <= self.clients and self.fault != 'unparented'

    def apps(self):
        apps = {self.HOST: 1} if 'host' in self.clients else {}
        if 'standalone' in self.clients and self.fault != 'standalone_missing':
            apps[self.APP] = 1
        if 'dialog' in self.clients and (self.fault == 'transient_listed' or 'host' not in self.clients):
            if self.fault != 'orphan_missing':
                apps[self.APP] = 2
        return apps

    def ask(self):
        return None if self.locked and self.fault != 'locked_answers' else self.apps()

    def sync(self):
        """RunningApplicationsChanged, and the portal's handler for it."""
        if self.apps() != self.running:
            self.running = self.apps()
            self.cache = self.ask()

    def state(self):
        if self.cache is None:
            self.cache = self.ask()
        return self.cache

    def scene(self):
        ids = {'host': 1, 'dialog': 2, 'standalone': 3}
        return {'locked': self.locked, 'windows': [
            {'id': ids[role], 'app_id': self.HOST if role == 'host' else self.APP,
             'parent_window_id': 1 if role == 'dialog' and self.parented() else None}
            for role in sorted(self.clients)]}

    def run(self, action, *args, timeout=60):
        self.log.append(action)
        denied = app.DBUS_ERROR + 'AccessDenied'
        if action == 'app-flatpak-host-install':
            return {'installed': self.HOST}
        if action == 'app-flatpak-host':
            self.clients.add('host')
        elif action == 'app-flatpak-host-handle':
            return {'handle': 'handle-1' if 'host' in self.clients else None}
        elif action == 'app-flatpak-dialog':
            assert args == ('handle-1',), args
            self.clients.add('dialog')
        elif action == 'app-flatpak-sandboxed':
            self.clients.add('standalone')
        elif action == 'app-flatpak-stop':
            self.clients.clear()
        elif action.startswith('app-flatpak-stop-'):
            self.clients.discard(action.removeprefix('app-flatpak-stop-'))
        elif action in ('lock-session', 'unlock-session'):
            self.locked = action == 'lock-session'
        elif action == 'app-scene':
            return self.scene()
        elif action == 'app-background':
            if self.state() is None:
                return {'app_error': 'GetAppState failed'}
            return {'raw': '', 'apps': dict(self.state())}
        elif action == 'app-introspect-refusals':
            return {'portal': None if self.state() is not None else app.PORTAL_REFUSED,
                    'direct': {name: None if self.fault == 'direct_admitted' else denied
                               for name in app.INTROSPECT_CALLS}}
        else:
            raise AssertionError(action)
        self.sync()
        return {}

    def close(self):
        pass


class Transient(unittest.TestCase):
    def play(self, fault=None):
        guest = TransientGuest(fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_transient()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/introspect-transient.json').read_text())
        # Whatever failed, nothing stays locked or running for the next gate.
        self.assertFalse(guest.locked)
        self.assertEqual(guest.clients, set())
        return failures, evidence, guest

    def test_a_dialog_only_app_is_absent_until_it_has_its_own_window(self):
        failures, evidence, guest = self.play()
        self.assertEqual(failures, [])
        self.assertEqual({step: evidence[step]['apps'] for step in
                          ('transient_only', 'standalone', 'transient_again', 'orphaned')},
                         {'transient_only': {guest.HOST: 1}, 'standalone': {guest.HOST: 1, guest.APP: 1},
                          'transient_again': {guest.HOST: 1}, 'orphaned': {guest.APP: 2}})
        self.assertEqual(evidence['locked_refusals']['portal'], app.PORTAL_REFUSED)
        # The portal asks again only after the running apps change: the
        # window must close inside the lock.
        order = [guest.log.index(step) for step in ('lock-session', 'app-flatpak-stop-standalone', 'unlock-session')]
        self.assertEqual(order, sorted(order))

    def test_each_broken_rule_fails(self):
        for fault, message in (('transient_listed', 'only a transient window'),
                               ('unparented', 'never mapped as a child'),
                               ('standalone_missing', 'standalone window'),
                               ('locked_answers', 'while locked'),
                               ('direct_admitted', 'was not denied'),
                               ('orphan_missing', 'lost its parent')):
            with self.subTest(fault=fault):
                self.assertIn(message, '; '.join(self.play(fault)[0]))

    def test_an_unanswered_control_is_not_a_denial(self):
        good = {'portal': None, 'direct': dict.fromkeys(app.INTROSPECT_CALLS, app.DBUS_ERROR + 'AccessDenied')}
        self.assertEqual(app.refusal_problems('unlocked', good), [])
        for direct in ({}, dict.fromkeys(app.INTROSPECT_CALLS, app.DBUS_ERROR + 'ServiceUnknown')):
            self.assertTrue(app.refusal_problems('unlocked', dict(good, direct=direct)))


class PickGuest:
    """A guest with V-INTROSPECT-PICK's three windows and the GNOME share
    dialog of xdg-desktop-portal-gnome 51 (screencastwidget.c), driven by real
    keys: Tab enters the list at its first row and leaves it again, Down and
    Up move in it, Enter chooses the focused row, and Share takes the focus
    only once a row is chosen. Each fault breaks one rule."""
    IDS = {'host': 1, 'dialog': 2, 'ordinary': 3}
    SIZES = {'host': [480, 300], 'dialog': [320, 200], 'ordinary': [360, 240]}

    def __init__(self, fault=None):
        self.fault = fault
        self.open, self.clients, self.started = [], {}, 0
        self.asking = None  # the client whose dialog is open
        self.focus = self.chosen = None
        self.dialog_focused = False

    # ---- the desktop
    def scene(self):
        rows = [{'id': self.IDS[role], 'rect': [100, 100, *self.SIZES['host' if self.fault == 'same_sizes' else role]],
                 'app_id': {'host': TransientGuest.HOST, 'dialog': TransientGuest.APP}.get(role, 'org.tuna.VmScale'),
                 'parent_window_id': 1 if role == 'dialog' else None} for role in self.open]
        if self.asking:
            rows.append({'id': 9, 'app_id': app.SHARE_APP, 'rect': [310, 150, 660, 500], 'parent_window_id': None})
        return {'windows': rows, 'focused': 9 if self.asking and self.dialog_focused else 1}

    def rows(self):
        listed = [role for role in self.IDS if role in self.open]
        if self.fault == 'dialog_missing':
            listed = [role for role in listed if role != 'dialog']
        if self.fault == 'stale_row' and 'dialog' not in listed:
            listed.append('dialog')
        return listed

    def nodes(self):
        if not self.asking:
            return []
        nodes = [{'role': 'button', 'name': name, 'depth': 4, 'focused': self.focus == name}
                 for name in ('Cancel', 'Share')]
        for role in self.rows():
            nodes += [{'role': 'list item', 'name': '', 'depth': 8, 'focused': self.focus == role},
                      {'role': 'label', 'name': app.PICK_TITLES[role], 'depth': 10, 'focused': False}]
        return nodes

    # ---- QEMU input
    def click(self, x, y):
        assert self.asking and 310 <= x < 970 and 150 <= y < 200, (x, y)
        self.dialog_focused = True

    def keys(self, *codes):
        code, = codes
        assert self.asking and self.dialog_focused, code
        rows = self.rows()
        if code == 'tab':
            stops = ['Cancel', *(['Share'] if self.chosen else []), rows[0]]
            here = rows[0] if self.focus in rows else self.focus
            self.focus = stops[(stops.index(here) + 1) % len(stops)] if here in stops else stops[0]
        elif code in ('down', 'up'):
            index = rows.index(self.focus) + (1 if code == 'down' else -1)
            self.focus = rows[min(max(index, 0), len(rows) - 1)]
        elif code == 'esc':
            self.answer(0 if self.fault == 'cancel_grants' else 1, 'host')
        elif self.focus in rows:
            self.chosen = self.focus
        else:
            assert (code, self.focus) == ('ret', 'Share'), (code, self.focus)
            self.answer(0, 'host' if self.fault == 'wrong_window' else self.chosen)

    def answer(self, response, role):
        stream = [44, {'source_type': 1 if self.fault == 'monitor' else 2, 'size': self.SIZES[role]}]
        streams = [stream] * (2 if self.fault == 'two_streams' else 1) if response == 0 else []
        self.clients[self.asking].update(response=response, streams=streams)
        if self.fault != 'dialog_stuck':
            self.asking = None

    def frame(self, path):
        pass

    # ---- the guest agent
    def run(self, action, *args, timeout=60):
        if action == 'app-flatpak-host':
            self.open.append('host')
        elif action == 'app-flatpak-host-handle':
            return {'handle': 'handle-1'}
        elif action == 'app-flatpak-dialog':
            assert args == ('handle-1',), args
            self.open.append('dialog')
        elif action == 'app-flatpak-stop-dialog':
            self.open.remove('dialog')
        elif action == 'app-flatpak-stop':
            self.open = [role for role in self.open if role == 'ordinary']
        elif action == 'app-scale-start':
            self.open.append('ordinary')
            return {'window': {'id': 3}}
        elif action == 'app-scale-stop':
            self.open.remove('ordinary')
        elif action == 'app-scene':
            return self.scene()
        elif action == 'app-screencast-start':
            self.started += 1
            self.clients[args[0]] = {'response': None, 'streams': None, 'error': None, 'stage': 'Start'}
            if self.fault == 'refused':
                self.clients[args[0]].update(stage='CreateSession', error='AccessDenied')
            else:
                self.asking, self.focus, self.chosen, self.dialog_focused = args[0], None, None, False
        elif action == 'app-screencast-tree':
            return {'nodes': self.nodes()}
        elif action == 'app-screencast-state':
            return copy.deepcopy(self.clients[args[0]])
        elif action == 'app-screencast-stop':
            del self.clients[args[0]]
            if self.asking == args[0] and self.fault != 'dialog_stuck':
                self.asking = None
        else:
            raise AssertionError(action)
        return {}

    def close(self):
        pass


class Pick(unittest.TestCase):
    def run_gate(self, fault=None):
        guest = PickGuest(fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_pick()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/introspect-pick.json').read_text())
        return failures, evidence, guest

    def play(self, fault=None):
        failures, evidence, guest = self.run_gate(fault)
        # Whatever failed, no caller, dialog or window is left for the next gate.
        self.assertEqual((guest.clients, guest.open, guest.asking), ({}, [], None))
        return failures, evidence, guest

    def test_the_dialog_lists_the_windows_and_shares_the_chosen_one(self):
        failures, evidence, guest = self.play()
        self.assertEqual(failures, [])
        titles = app.PICK_TITLES
        everything = sorted(titles.values())
        self.assertEqual({case: sorted(evidence[case]['rows']) for case in ('cancel', 'pick', 'closed')},
                         {'cancel': everything, 'pick': everything,
                          'closed': sorted([titles['host'], titles['ordinary']])})
        self.assertEqual(evidence['cancel']['answer']['response'], 1)
        self.assertEqual(evidence['pick']['answer']['streams'], [[44, {'source_type': 2, 'size': [320, 200]}]])
        self.assertEqual(guest.started, 3)

    def test_each_broken_rule_fails(self):
        for fault, message in (('dialog_missing', "missing ['Tuna VM sandbox dialog']"),
                               ('stale_row', "closed ['Tuna VM sandbox dialog']"),
                               ('wrong_window', "not the dialog window's [320, 200]"),
                               ('monitor', 'source_type 1'), ('two_streams', '2 streams'),
                               ('cancel_grants', 'cancel: Start answered 0'),
                               ('same_sizes', 'told apart'), ('refused', 'AccessDenied')):
            with self.subTest(fault=fault):
                self.assertIn(message, '; '.join(self.play(fault)[0]))

    def test_a_dialog_that_outlives_its_caller_fails(self):
        failures, evidence, guest = self.run_gate('dialog_stuck')
        self.assertEqual(failures, ['the share dialog outlived its caller'])
        # The gate stops there, with its own caller and windows cleaned up.
        self.assertNotIn('pick', evidence)
        self.assertEqual((guest.clients, guest.open, guest.started), ({}, [], 1))
        self.assertIsNotNone(guest.asking)

    def test_a_refused_start_is_not_a_share(self):
        rects = {role: [0, 0, *size] for role, size in PickGuest.SIZES.items()}
        good = {'response': 0, 'streams': [[44, {'source_type': 2, 'size': [320, 200]}]]}
        self.assertEqual(app.share_problems(good, rects, 'dialog'), [])
        for change in ({'response': 2, 'streams': []}, {'streams': []}, {'streams': [[44, {'source_type': 2}]]}):
            self.assertTrue(app.share_problems(dict(good, **change), rects, 'dialog'), change)

    def test_the_fixture_windows_carry_the_expected_titles(self):
        lane = Path(__file__).resolve().parents[2] / 'packaging/marlin/vm-lane'
        client = (lane / 'tuna-vm-sandbox-client.c').read_text()
        for role in ('host', 'dialog'):
            self.assertIn(f'"{app.PICK_TITLES[role]}"', client)
        self.assertEqual(app.PICK_TITLES['ordinary'], 'Tuna VM scale wayland')
        self.assertIn('title=f"Tuna VM scale {role}"', (lane / 'tuna-vm-app-integration').read_text())

    def ask_portal(self, answers, stop_during=None, monitor=False):
        """Run the guest's ScreenCast caller against a stub portal: its calls,
        and the last state it published. SIGTERM arrives once the request
        `stop_during` is made, or once the caller has its answer."""
        calls, handlers = [], {}

        class Reply:
            def __init__(self, value):
                self.value = value

            def unpack(self):
                return self.value

        class Bus:
            def signal_subscribe(self, *arguments):
                handlers['response'], handlers['data'] = arguments[-2:]

            def call_sync(self, _name, target, interface, method, arguments, *_rest):
                calls.append((method, target, arguments))
                if interface.endswith('.ScreenCast'):
                    return Reply(('/request/' + method,))
                return Reply(())

        def iteration(_block):
            method = calls[-1][0]
            state = json.loads(path.read_text())
            if method == stop_during or state['response'] is not None or state['error']:
                handlers['term']()
            elif method in answers:
                handlers['response'](None, None, '/request/' + method, None, None, Reply(answers[method]),
                                     handlers['data'])

        glib = mock.Mock(Error=type('Error', (Exception,), {}), Variant=lambda _signature, value: value)
        glib.MainContext.default.return_value.iteration = iteration
        gio = mock.Mock()
        gio.bus_get_sync.return_value = Bus()
        repository = mock.Mock(Gio=gio, GLib=glib)
        probe = {'__name__': 'probe', '__file__': 'probe'}
        source = Path(__file__).resolve().parents[2] / 'packaging/marlin/vm-lane/tuna-vm-app-integration'
        with mock.patch('pwd.getpwnam', return_value=mock.Mock(pw_uid=1000)):
            exec(compile(source.read_text(), str(source), 'exec'), probe)
        with tempfile.TemporaryDirectory() as runtime, \
                mock.patch.dict(sys.modules, {'gi': mock.Mock(repository=repository), 'gi.repository': repository}), \
                mock.patch('signal.alarm'), \
                mock.patch('signal.signal', side_effect=lambda _number, handler: handlers.update(term=handler)):
            probe['RUNTIME'] = Path(runtime)
            path = probe['screencast_path']('0' * 16)
            if monitor:
                probe['load_gstreamer'] = lambda: None
                probe['screencast_worker']('0' * 16, consume=True, monitor=True)
            else:
                probe['screencast_worker']('0' * 16)
            return calls, json.loads(path.read_text())

    def test_the_caller_asks_for_one_window_and_closes_its_session(self):
        stream = (44, {'source_type': 2, 'size': (320, 200)})
        answers = {'CreateSession': (0, {'session_handle': '/session'}), 'SelectSources': (0, {}),
                   'Start': (0, {'streams': [stream]})}
        calls, state = self.ask_portal(answers)
        self.assertEqual([call[:2] for call in calls][-1], ('Close', '/session'))
        self.assertEqual([call[0] for call in calls], ['CreateSession', 'SelectSources', 'Start', 'Close'])
        session, options = calls[1][2]
        self.assertEqual((session, options['types'], options['multiple']), ('/session', 2, False))
        self.assertEqual((state['response'], state['streams'], state['error']),
                         (0, [[44, {'source_type': 2, 'size': [320, 200]}]], None))
        # Cancelled: an answer without streams, and no error.
        _, state = self.ask_portal(dict(answers, Start=(1, {})))
        self.assertEqual((state['response'], state['streams'], state['error']), (1, [], None))
        # Stopped with the dialog open: the request is closed, then the session.
        calls, state = self.ask_portal(answers, stop_during='Start')
        self.assertEqual([call[:2] for call in calls][-2:], [('Close', '/request/Start'), ('Close', '/session')])
        self.assertIsNone(state['response'])
        # Refused before any dialog: reported as an error, not as a cancel.
        _, state = self.ask_portal(dict(answers, SelectSources=(2, {})))
        self.assertIn('SelectSources answered 2', state['error'])
        self.assertIsNone(state['response'])



class X11SandboxGuest:
    """A guest with V-INTROSPECT-X11's client, unsandboxed ('forged') or as
    the Flatpak ('sandboxed'). Each fault breaks one rule."""

    def __init__(self, fault=None):
        self.fault, self.client, self.log = fault, None, []
        self.lingering = False

    def apps(self):
        listed = {'org.tuna.Other': 1}
        if (self.client == 'forged' and self.fault == 'forged_trusted'
                or self.client == 'sandboxed' and self.fault != 'sandboxed_missing' or self.lingering):
            listed[app.X11_SANDBOX_APP] = 1
        if self.client == 'sandboxed' and self.fault == 'class_listed':
            listed[app.X11_SANDBOX_CLASS] = 1
        return listed

    def scene(self):
        wm_class = {'forged': app.X11_SANDBOX_APP, 'sandboxed': app.X11_SANDBOX_CLASS}.get(self.client)
        xid = None if self.fault == 'native_window' else 0x400001
        return {'windows': [{'id': 1, 'app_id': 'org.tuna.Other', 'x11_window_id': None},
                            *([{'id': 2, 'app_id': wm_class, 'x11_window_id': xid}] if wm_class else [])]}

    def run(self, action, *args, timeout=60):
        self.log.append(action)
        if action == 'app-flatpak-x11-install':
            return {'installed': app.X11_SANDBOX_APP}
        if action in ('app-flatpak-x11-forged', 'app-flatpak-x11-sandboxed'):
            assert self.client is None, self.client
            self.client = action.rpartition('-')[2]
        elif action == 'app-flatpak-x11-processes':
            sandboxed = self.client == 'sandboxed' and self.fault != 'unsandboxed'
            return {'clients': [{'pid': 7, 'flatpak_info': sandboxed}] if self.client else []}
        elif action == 'app-flatpak-x11-stop':
            self.lingering |= self.client == 'sandboxed' and self.fault == 'still_listed'
            self.client = None
        elif action == 'app-scene':
            return self.scene()
        elif action == 'app-background':
            return {'raw': '', 'apps': self.apps()}
        else:
            raise AssertionError(action)
        return {}

    def close(self):
        pass


class X11Sandbox(unittest.TestCase):
    def play(self, fault=None):
        guest = X11SandboxGuest(fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_introspect_x11()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/introspect-x11.json').read_text())
        # Whatever failed, no client is left for the next gate.
        self.assertIsNone(guest.client)
        self.assertEqual(guest.log[-1], 'app-flatpak-x11-stop')
        return failures, evidence, guest

    def test_the_sandboxed_x11_app_is_reported_and_its_forged_class_is_not(self):
        failures, evidence, guest = self.play()
        self.assertEqual(failures, [])
        self.assertNotIn(app.X11_SANDBOX_APP, evidence['forged']['apps'])
        self.assertEqual(evidence['sandboxed']['apps'][app.X11_SANDBOX_APP], 1)
        self.assertNotIn(app.X11_SANDBOX_APP, evidence['stopped']['apps'])
        self.assertLess(guest.log.index('app-flatpak-x11-forged'), guest.log.index('app-flatpak-x11-sandboxed'))

    def test_each_broken_rule_fails(self):
        for fault, message in (('forged_trusted', 'trusted a forged WM_CLASS'),
                               ('sandboxed_missing', 'never reported the sandboxed X11 app'),
                               ('still_listed', 'still reported after it exited'),
                               ('native_window', 'never mapped an X11 window'),
                               ('class_listed', 'reports the sandboxed client\'s WM_CLASS'),
                               ('unsandboxed', 'not in a Flatpak sandbox')):
            with self.subTest(fault=fault):
                self.assertIn(message, '; '.join(self.play(fault)[0]))

    def test_the_fixture_and_the_lane_name_the_same_app(self):
        lane = Path(__file__).resolve().parents[2] / 'packaging/marlin/vm-lane'
        guest = (lane / 'tuna-vm-app-integration').read_text()
        self.assertIn(f'X11_APP = "{app.X11_SANDBOX_APP}"', guest)
        self.assertIn(f'X11_CLASS = "{app.X11_SANDBOX_CLASS}"', guest)
        build = (lane / 'tuna-vm-flatpak-build').read_text()
        metadata = build[build.index(f'name={app.X11_SANDBOX_APP}\n'):].split('EOF', 1)[0]
        self.assertIn('[Context]\nsockets=x11;\n', metadata)


class CaptureGuest(PickGuest):
    """PickGuest with one ordinary window, a caller that reads the stream it is
    granted, and a session lock that ends the grant. While a stream lives,
    every look at its caller finds more frames. Each fault breaks one contract."""
    def __init__(self, clock, fault=None):
        super().__init__(fault)
        self.clock = clock
        self.locked = self.unlocked_again = False
        self.consumer, self.clicks, self.damaged, self.frames = None, 0, False, []

    def scene(self):
        dropped = self.fault == 'lock drops' and self.locked and self.clock.monotonic() > self.locked_at + 2
        return {**super().scene(), 'locked': self.locked and self.fault != 'never locks' and not dropped}

    def rows(self):
        return [] if self.fault == 'dialog outlives' else super().rows()

    def keys(self, *codes):
        if self.asking and self.asking not in self.clients:  # its caller is gone
            assert codes == ('esc',) and self.dialog_focused, codes
            self.asking = None
        else:
            super().keys(*codes)

    def live(self):
        """The compositor still feeds the granted stream."""
        value = self.clients[self.consumer]
        if value['response'] != 0 or self.fault == 'no frame' or (self.fault == 'static' and not self.damaged):
            return False
        return (value['closed_at'] is None or (self.fault == 'frames while locked' and self.locked)
                or (self.fault == 'frames after unlock' and self.unlocked_again))

    def present(self):
        return (self.clients[self.consumer]['closed_at'] is None or self.fault == 'node survives'
                or (self.fault == 'node returns' and self.unlocked_again))

    def click(self, x, y):
        if self.asking:
            super().click(x, y)
        elif not self.locked:
            assert 100 <= x < 460 and 100 <= y < 340, (x, y)
            self.clicks += self.fault != 'input lost'
            self.damaged = True

    def frame(self, path):
        self.frames.append(Path(path).name)

    def run(self, action, *args, timeout=60):
        if action == 'app-screencast-consume':
            super().run('app-screencast-start', *args)
            self.consumer = args[0]
            self.clients[args[0]].update(session='/session', node=44, serial=901, frames=0, last_frame_at=None,
                                         closed_at=None, ended=[], reopen=None)
            if self.fault == 'missing element':
                self.asking = None
                self.clients[args[0]].update(
                    stage='GStreamer', error='RuntimeError: missing GStreamer elements: pipewiresrc')
            return {}
        if action == 'app-screencast-start' and self.fault == 'silent grant':
            super().run(action, *args)
            self.answer(0, 'ordinary')
            return {}
        if action == 'app-screencast-state' and args[0] == self.consumer:
            value = self.clients[args[0]]
            if self.fault == 'caller dies' and self.locked:
                return {'app_error': 'FileNotFoundError: /proc/7'}
            if self.fault != 'caller hangs' or not self.locked:
                value['now'] = self.clock.monotonic()
            if self.live():
                value.update(frames=value['frames'] + 3, last_frame_at=self.clock.monotonic())
            return copy.deepcopy(value)
        if action == 'app-screencast-node':
            return {'node': 44, 'serial': 901, 'present': self.present(), 'now': self.clock.monotonic()}
        if action == 'app-screencast-reopen':
            if self.fault == 'old handle opens':
                return {'opened': True, 'error': None, 'message': None}
            error = {'portal gone': app.DBUS_ERROR + 'NoReply', 'no verdict': None}.get(
                self.fault, app.DBUS_ERROR + 'AccessDenied')
            return {'opened': False, 'error': error, 'message': 'Invalid session'}
        if action == 'app-scale-state':
            return {'client': {'clicks': self.clicks}}
        if action == 'app-screencast-stop' and self.fault == 'dialog outlives':
            del self.clients[args[0]]
            return {}
        if action == 'lock-session':
            self.locked, self.locked_at = True, self.clock.monotonic()
            if self.fault != 'no Closed' and self.consumer in self.clients:
                self.clients[self.consumer].update(
                    closed_at=self.clock.monotonic(), ended=[{'type': 'error', 'message': 'no target node'}])
            return {}
        if action == 'unlock-session':
            if self.fault != 'never unlocks':
                self.locked, self.unlocked_again = False, True
            return {}
        return super().run(action, *args, timeout=timeout)


# Two rows of two RGB pixels, each padded to four bytes as GStreamer's are.
FRAME = bytes(range(1, 7)) + b'\0\0' + bytes(range(7, 13)) + b'\0\0'


class CastGuest(CaptureGuest):
    """CaptureGuest whose caller hands over the newest frame it decoded."""
    def run(self, action, *args, timeout=60):
        if action == 'app-display':
            return {'logical': [{'primary': True, 'scale': 1.0}]}
        if action == 'app-screencast-frame':
            if self.fault == 'no handover':
                raise RuntimeError('the caller never handed over a frame')
            if self.fault == 'no size':
                return {'rgb': 'eJwDAAAAAAE='}
            if self.fault in ('no rgb', 'empty rgb'):
                return {'size': [360, 240]} if self.fault == 'no rgb' else {'size': [360, 240], 'rgb': ''}
            if self.fault == 'bad rgb':
                return {'size': [360, 240], 'rgb': 'not base64 or zlib'}
            width, height = (320, 240) if self.fault == 'wrong size' else (360, 240)
            pixels = bytearray(bytes((255, 0, 255)) * width * height)
            if self.fault == 'black':
                pixels = bytearray(len(pixels))
            if self.fault == 'half':  # the right half is something else
                for y in range(height):
                    pixels[(y * width + width // 2) * 3:(y + 1) * width * 3] = bytes(width // 2 * 3)
            if self.fault == 'short rgb':
                pixels = pixels[:-3]
            return {'size': [width, height], 'rgb': base64.b64encode(zlib.compress(bytes(pixels))).decode()}
        return super().run(action, *args, timeout=timeout)


class CaptureCastPixels(unittest.TestCase):
    """V-CAPTURE-CAST-PIXELS: a granted window cast shows that window."""
    def play(self, fault=None):
        clock = Clock()
        guest = CastGuest(clock, fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_capture_cast_pixels()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/capture-cast-pixels.json').read_text())
            kept = (Path(out) / 'app-integration/capture-cast-pixels-frame.ppm').exists()
        return failures, evidence, guest, kept

    def test_the_frame_has_the_windows_size_and_pixels(self):
        for fault in (None, 'static'):
            with self.subTest(fault):
                failures, evidence, guest, kept = self.play(fault)
                self.assertEqual(failures, [])
                self.assertEqual(evidence['cases'], [{'case': 'frame', 'result': 'passed', 'reason': None}])
                self.assertEqual(evidence['frame']['picture_size'], [360, 240])
                self.assertTrue(kept)
                self.assertIn('capture-cast-pixels-granted.png', guest.frames)
                self.assertEqual((guest.clients, guest.open, guest.asking), ({}, [], None))

    def test_the_evidence_records_both_sizes_and_the_grid(self):
        _, evidence, _, _ = self.play()
        self.assertEqual(evidence['frame']['window_size'], [360, 240])
        self.assertEqual(evidence['frame']['picture_size'], [360, 240])
        self.assertEqual(evidence['frame']['grid'], {'points': 576, 'differ': 0})
        self.assertNotIn('first_difference', evidence['frame'])

    def test_a_wrong_or_missing_picture_fails_at_its_step(self):
        for fault, step, message, kept in (
                ('no frame', 'grant', 'no frame', False),
                ('monitor', 'grant', 'source_type 1', False),
                ('no handover', 'fetch', 'never handed over', False),
                ('no size', 'fetch', 'no size', False),
                ('no rgb', 'fetch', 'no rgb', False),
                ('empty rgb', 'fetch', 'no rgb', False),
                ('bad rgb', 'decode', 'cannot be decoded', False),
                ('short rgb', 'decode', '259197 bytes', False),
                ('wrong size', 'size', '[320, 240], the window [360, 240]', True),
                ('black', 'colour', '(0, 0, 0)', True),
                ('half', 'colour', '(0, 0, 0)', True)):
            with self.subTest(fault):
                failures, evidence, guest, ppm = self.play(fault)
                self.assertEqual(evidence['cases'][0]['result'], 'failed')
                self.assertTrue(evidence['cases'][0]['reason'].startswith(f'{step}: '), evidence['cases'])
                self.assertIn(message, evidence['cases'][0]['reason'])
                self.assertIn('frame: failed', '; '.join(failures))
                self.assertEqual(ppm, kept)
                self.assertEqual((guest.clients, guest.open, guest.asking, guest.locked), ({}, [], None, False))

    def test_a_wrong_picture_is_recorded_with_its_sizes_and_first_differing_point(self):
        _, evidence, _, _ = self.play('wrong size')
        self.assertEqual((evidence['frame']['window_size'], evidence['frame']['picture_size']),
                         ([360, 240], [320, 240]))
        self.assertNotIn('first_difference', evidence['frame'])
        _, evidence, _, _ = self.play('half')
        # The grid's columns are at 360 * (2 i + 1) // 48: the first in the black half is 187.
        self.assertEqual(evidence['frame']['first_difference'],
                         {'point': [187, 5], 'seen': [0, 0, 0], 'wanted': [255, 0, 255]})
        self.assertEqual(evidence['frame']['grid'], {'points': 576, 'differ': 288})

    def test_a_frame_that_cannot_be_decoded_leaves_no_picture_but_still_the_record(self):
        _, evidence, _, ppm = self.play('bad rgb')
        self.assertFalse(ppm)
        self.assertEqual(evidence['frame']['window_size'], [360, 240])
        self.assertEqual(evidence['frame']['picture_size'], [360, 240])
        self.assertEqual(evidence['cleanup'], [])


class MonitorGuest(CaptureGuest):
    """CaptureGuest whose share dialog offers one monitor, already selected as
    screencastwidget.c's auto_select_singular_monitor does (unless the fault
    'unselected'), and whose granted stream shows the shot window."""
    SIZE, RECT = (1280, 800), [200, 150, 360, 240]

    def __init__(self, clock, fault=None):
        super().__init__(clock, fault)
        self.shot, self.selected, self.pressed = False, False, []

    def scene(self):
        value = super().scene()
        if self.shot:
            value['windows'].append({'id': 5, 'app_id': 'shot', 'rect': self.RECT, 'parent_window_id': None})
        return value

    def nodes(self):
        if not self.asking:
            return []
        return [{'role': 'button', 'name': name, 'depth': 4, 'focused': self.focus == name}
                for name in ('Cancel', 'Share')] + [
                    {'role': 'toggle button', 'name': 'Virtual-1', 'depth': 6, 'checked': self.selected,
                     'focused': self.focus == 'monitor'}]

    def keys(self, *codes):
        if not (self.asking and self.asking in self.clients):
            return super().keys(*codes)
        code, = codes
        assert self.dialog_focused, code
        self.pressed.append((self.focus, code))
        if code == 'tab':
            stops = ['Cancel', *(['Share'] if self.selected else []), 'monitor']
            self.focus = stops[(stops.index(self.focus) + 1) % len(stops)] if self.focus in stops else stops[0]
        elif code == 'spc':
            assert self.focus == 'monitor', self.focus
            self.selected = not self.selected
        else:
            assert (code, self.focus) == ('ret', 'Share'), (code, self.focus)
            stream = [44, {'source_type': 2 if self.fault == 'window source' else 1, 'size': list(self.SIZE)}]
            self.clients[self.asking].update(response=0, streams=[stream] * (2 if self.fault == 'two_streams' else 1))
            self.asking = None

    def click(self, x, y):
        if self.asking:
            super().click(x, y)

    def picture(self):
        width, height = (640, 400) if self.fault == 'wrong size' else self.SIZE
        pixels = bytearray(width * height * 3)
        x, y, w, h = self.RECT
        if self.fault == 'moved':
            x += 400
        left, right = app.SHOT_HALVES
        if self.fault == 'swapped':
            left, right = right, left
        for row in range(y, min(y + h, height)):
            for colour, start in ((left, x), (right, x + w // 2)):
                end = min(start + w // 2, width)
                pixels[(row * width + start) * 3:(row * width + end) * 3] = bytes(colour) * max(end - start, 0)
        return {'size': [width, height], 'rgb': base64.b64encode(zlib.compress(bytes(pixels))).decode()}

    def run(self, action, *args, timeout=60):
        if action == 'app-screencast-monitor':
            super().run('app-screencast-consume', *args)
            self.selected = self.fault != 'unselected'
            return {}
        if action == 'app-screencast-frame':
            assert self.asking is None
            return self.picture()
        if action == 'app-shot-window-start':
            assert args[0] == 'target', args
            self.shot = True
            return {'window': {'id': 5, 'rect': self.RECT}}
        if action == 'app-shot-window-stop':
            self.shot = False
            return {}
        if action == 'app-display':
            return {'monitors': [{'connector': 'Virtual-1', 'current': list(self.SIZE)}],
                    'logical': [logical(0, 0, ['Virtual-1'], True)]}
        return super().run(action, *args, timeout=timeout)


class CaptureCastMonitor(unittest.TestCase):
    """V-CAPTURE-CAST-MONITOR: a whole-monitor cast through the share dialog."""
    def play(self, fault=None):
        clock = Clock()
        guest = MonitorGuest(clock, fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_capture_cast_monitor()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/capture-cast-monitor.json').read_text())
            kept = (Path(out) / 'app-integration/capture-cast-monitor-frame.ppm').exists()
        # Whatever failed, nothing is left for the next gate.
        self.assertEqual((guest.clients, guest.asking, guest.locked, guest.shot), ({}, None, False, False))
        return failures, evidence, guest, kept

    def test_the_shared_monitor_shows_the_window_and_the_lock_ends_it(self):
        for fault in (None, 'unselected'):
            with self.subTest(fault):
                failures, evidence, guest, kept = self.play(fault)
                self.assertEqual(failures, [])
                self.assertEqual([(row['case'], row['result']) for row in evidence['cases']],
                                 [('frame', 'passed'), ('lock-revokes', 'passed')])
                self.assertTrue(kept)
                self.assertEqual(evidence['frame']['output'], [1280, 800])
                self.assertEqual(evidence['lock-revokes']['reopen']['opened'], False)
                # An already chosen monitor is not pressed again, which would deselect it.
                self.assertEqual(('monitor', 'spc') in guest.pressed, fault == 'unselected')

    def test_each_broken_contract_fails_its_case(self):
        for fault, case, message in (
                ('window source', 'frame', 'source_type 2'),
                ('two_streams', 'frame', '2 streams'),
                ('no frame', 'frame', 'no frame'),
                ('wrong size', 'frame', 'the frame is [640, 400]'),
                ('moved', 'frame', 'the picture has (0, 0, 0)'),
                ('swapped', 'frame', 'the window has (255, 0, 255)'),
                ('no Closed', 'lock-revokes', 'no Closed'),
                ('node survives', 'lock-revokes', 'still exists'),
                ('frames while locked', 'lock-revokes', 'frames arrived'),
                ('node returns', 'lock-revokes', 'node 44'),
                ('frames after unlock', 'lock-revokes', 'frames arrived after the unlock'),
                ('old handle opens', 'lock-revokes', 'still opens a PipeWire remote')):
            with self.subTest(fault):
                failures, evidence, _, _ = self.play(fault)
                rows = {row['case']: row for row in evidence['cases']}
                self.assertEqual(rows[case]['result'], 'failed', rows)
                self.assertIn(message, rows[case]['reason'])
                self.assertIn(f'{case}: failed', '; '.join(failures))

    def test_the_caller_asks_for_a_monitor(self):
        calls, state = Pick.ask_portal(self, {'CreateSession': (0, {'session_handle': '/session'}),
                                              'SelectSources': (2, {})}, monitor=True)
        self.assertEqual(calls[1][2][1]['types'], 1)
        self.assertTrue(state['consume'])


class CaptureLock(unittest.TestCase):
    """V-CAPTURE-LOCK: locking ends a window cast that was already granted."""
    SOURCE = Path(__file__).resolve().parents[2] / 'packaging/marlin/vm-lane/tuna-vm-app-integration'

    def play(self, fault=None):
        clock = Clock()
        guest = CaptureGuest(clock, fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_capture_lock()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/capture-lock.json').read_text())
        return failures, evidence, guest

    def test_a_lock_ends_the_grant_for_good(self):
        for fault in (None, 'static'):
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                self.assertEqual(failures, [])
                self.assertEqual([(row['case'], row['result']) for row in evidence['cases']],
                                 [(case, 'passed') for case in app.CAPTURE_CASES])
                revoked = evidence['lock-revokes']
                self.assertLessEqual(revoked['closed_after'], 15)
                self.assertLessEqual(revoked['node_gone_after'], 15)
                samples = revoked['locked_samples']
                self.assertGreaterEqual(samples[-1]['node']['now'] - samples[0]['node']['now'], 2)
                self.assertEqual(evidence['asks-again']['answer']['response'], 1)
                self.assertEqual((guest.clients, guest.open, guest.asking, guest.locked), ({}, [], None, False))
                self.assertNotIn('capture-lock-granted-failure.png', guest.frames)

    def test_each_broken_contract_fails_its_case_and_leaves_nothing_behind(self):
        for fault, case, message in (
                ('no frame', 'granted', 'no frame'),
                ('missing element', 'granted', 'missing GStreamer elements: pipewiresrc'),
                ('monitor', 'granted', 'source_type 1'),
                ('two_streams', 'granted', '2 streams'),
                ('never locks', 'lock-revokes', 'never locked'),
                ('no Closed', 'lock-revokes', 'no Closed'),
                ('node survives', 'lock-revokes', 'still exists'),
                ('frames while locked', 'lock-revokes', 'frames arrived'),
                ('lock drops', 'lock-revokes', 'not locked throughout'),
                ('caller dies', 'lock-revokes', '/proc/7'),
                ('caller hangs', 'lock-revokes', 'stopped reporting'),
                ('node returns', 'stays-revoked', 'node 44'),
                ('frames after unlock', 'stays-revoked', 'frames arrived'),
                ('input lost', 'stays-revoked', 'never reached the window'),
                ('old handle opens', 'stays-revoked', 'still opens a PipeWire remote'),
                ('portal gone', 'stays-revoked', 'NoReply'),
                ('no verdict', 'stays-revoked', 'no D-Bus refusal'),
                ('silent grant', 'asks-again', 'without a share dialog'),
                ('cancel_grants', 'asks-again', 'answered 0')):
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                rows = {row['case']: row for row in evidence['cases']}
                self.assertEqual(rows[case]['result'], 'failed', rows)
                self.assertIn(message, rows[case]['reason'])
                self.assertIn(f'{case}: failed', '; '.join(failures))
                at = app.CAPTURE_CASES.index(case)
                self.assertEqual([rows[name]['result'] for name in app.CAPTURE_CASES],
                                 ['passed'] * at + ['failed'] + ['unmeasured'] * (3 - at))
                for name in app.CAPTURE_CASES[at + 1:]:
                    self.assertIn(f'{name}: unmeasured', '; '.join(failures))
                self.assertIn(f'capture-lock-{case}-failure.png', guest.frames)
                self.assertEqual((guest.clients, guest.open, guest.asking, guest.locked), ({}, [], None, False))

    def test_a_dialog_that_outlives_its_caller_is_dismissed(self):
        failures, evidence, guest = self.play('dialog outlives')
        self.assertEqual(evidence['cases'][0]['result'], 'failed')
        self.assertIn('outlived its caller', '; '.join(failures))
        self.assertNotIn('left behind', '; '.join(failures))
        self.assertEqual((guest.clients, guest.open, guest.asking), ({}, [], None))

    def test_a_session_that_never_unlocks_is_reported(self):
        failures, evidence, guest = self.play('never unlocks')
        self.assertIn('never unlocked', evidence['cases'][2]['reason'])
        self.assertIn('cleanup: session never unlocked', '; '.join(failures))
        self.assertEqual((guest.clients, guest.open), ({}, []))

    def test_a_case_not_recorded_fails_the_verdict(self):
        rows = [{'case': case, 'result': 'passed'} for case in app.CAPTURE_CASES]
        self.assertEqual(app.capture_problems(rows), [])
        self.assertEqual(app.capture_problems(rows[:-1]), ['asks-again: unmeasured (not recorded)'])

    # The guest's side.
    def probe(self):
        probe = {'__name__': 'probe', '__file__': 'probe'}
        with mock.patch('pwd.getpwnam', return_value=mock.Mock(pw_uid=os.getuid())):
            exec(compile(self.SOURCE.read_text(), str(self.SOURCE), 'exec'), probe)
        return probe

    @staticmethod
    def dump(serial=901, kind='PipeWire:Interface:Node'):
        return [{'id': 0, 'type': 'PipeWire:Interface:Core'},
                {'id': 44, 'type': kind, 'info': {'props': {'object.serial': serial}}}]

    def test_the_granted_node_is_matched_by_id_and_serial(self):
        probe = self.probe()
        serial = probe['node_serials']
        self.assertEqual(serial(json.dumps(self.dump()), 44), {901})
        self.assertEqual(serial(json.dumps(self.dump(kind='PipeWire:Interface:Client')), 44), set())
        # A removal while pw-dump ran follows as a second document.
        self.assertEqual(serial(json.dumps(self.dump()) + '\n' + json.dumps([{'id': 44, 'info': None}]), 44), {901})
        # No complete snapshot is no proof that the node is gone.
        for text in ('', '[]', json.dumps([{'id': 44, 'info': None}])):
            with self.assertRaises((RuntimeError, ValueError)):
                serial(text, 44)
        with tempfile.TemporaryDirectory() as runtime:
            probe['RUNTIME'] = Path(runtime)
            path = probe['screencast_path']('0' * 16)
            path.write_text(json.dumps({'pid': os.getpid(), 'node': 44, 'serial': 901}))
            path.chmod(0o600)
            probe['client_pid'] = lambda pid, _name: pid
            for found, present in ((901, True), (902, False)):  # 902: PipeWire reused the id
                dumped = mock.Mock(stdout=json.dumps(self.dump(found)))
                probe['as_user'] = mock.Mock(return_value=dumped)
                self.assertIs(probe['screencast']('node', '0' * 16)['present'], present)
            # Only a consuming caller handles the reopen signal; another would die of it.
            for action in ('reopen', 'frame'):
                with mock.patch('os.kill') as kill, self.assertRaises(RuntimeError):
                    probe['screencast'](action, '0' * 16)
                kill.assert_not_called()

    def consume(self, missing=(), typelib=True, reopens=False):
        """Run the consuming caller on a stub portal and GStreamer: it gets two
        frames, then Closed and a pipeline error, tries its old session again,
        and is stopped. Returns the calls in order and its last state."""
        calls, handlers, sink = [], {}, {}
        failure = type('Error', (Exception,), {})
        answers = {'CreateSession': (0, {'session_handle': '/session'}), 'SelectSources': (0, {}),
                   'Start': (0, {'streams': [(44, {'source_type': 2, 'size': (360, 240)})]})}

        class Bus:
            def signal_subscribe(self, _sender, _interface, signal_name, target, _arg, _flags, handler, data):
                calls.append(('subscribe ' + signal_name, target))
                handlers[signal_name] = (handler, data)

            def call_sync(self, _name, target, _interface, method, *_rest):
                calls.append((method, target))
                return mock.Mock(unpack=lambda: ('/request/' + method,))

            def call_with_unix_fd_list_sync(self, _name, _path, _interface, method, *_rest):
                calls.append((method, None))
                if 'Closed' in sink and not reopens:
                    raise failure('Invalid session')
                fd = os.open('/dev/null', os.O_RDONLY)
                sink.setdefault('fds', []).append(fd)
                return mock.Mock(unpack=lambda: (0,)), mock.Mock(get=lambda _index: fd)

        def emit(name, value=None):
            handler, data = handlers[name]
            handler(None, None, '/request/' + calls[-1][0], None, None, mock.Mock(unpack=lambda: value), data)

        pad = mock.Mock()
        pad.get_current_caps.return_value.get_structure.return_value.get_value.side_effect = \
            {'width': 2, 'height': 2}.get

        def iteration(_block):
            state = json.loads(path.read_text())
            if state['error'] or (state.get('reopen') and state['closed_at']):
                handlers['term']()
            elif calls[-1][0] in answers:
                emit('Response', answers[calls[-1][0]])
            elif 'handoff' in sink and 'Closed' not in sink:
                for size in (0, len(FRAME), len(FRAME)):  # an empty buffer is no frame
                    buffer = mock.Mock(get_size=lambda size=size: size)
                    buffer.extract_dup.side_effect = lambda start, length: FRAME[start:start + length]
                    sink['handoff'](None, buffer, pad)
                handlers['frame']()
                emit('Closed')
                sink['Closed'] = True
                handlers['reopen']()

        glib = mock.Mock(Error=failure, Variant=lambda _signature, value: value)
        glib.MainContext.default.return_value.iteration = iteration
        gio = mock.Mock()
        gio.bus_get_sync.return_value = Bus()
        gio.DBusError.get_remote_error.return_value = app.DBUS_ERROR + 'AccessDenied'
        gst = mock.Mock()
        gst.ElementFactory.find.side_effect = lambda name: None if name in missing else name
        gst.MessageType.ERROR, gst.MessageType.EOS = 2, 1
        pipeline = gst.parse_launch.return_value
        pipeline.get_by_name.return_value.connect.side_effect = lambda name, handler: sink.update({name: handler})
        ended = mock.Mock(type=2, parse_error=lambda: ('no target node', 'debug'))

        def pop(_mask):
            if 'Closed' not in sink or 'told' in sink:
                return None
            sink['told'] = True
            return ended
        pipeline.get_bus.return_value.pop_filtered.side_effect = pop
        repository = mock.Mock(Gio=gio, GLib=glib, Gst=gst)
        gi = mock.Mock(repository=repository)
        if not typelib:
            gi.require_version.side_effect = ValueError('Namespace Gst not available')
        numbers = {signal.SIGTERM: 'term', signal.SIGUSR1: 'reopen', signal.SIGUSR2: 'frame'}
        probe = self.probe()
        with tempfile.TemporaryDirectory() as runtime, \
                mock.patch.dict(sys.modules, {'gi': gi, 'gi.repository': repository}), \
                mock.patch('signal.alarm'), mock.patch('signal.signal', side_effect=lambda number, handler:
                                                       handlers.update({numbers[number]: handler})), \
                mock.patch('subprocess.run', return_value=mock.Mock(stdout=json.dumps(self.dump()))):
            probe['RUNTIME'] = Path(runtime)
            path = probe['screencast_path']('0' * 16)
            probe['screencast_worker']('0' * 16, consume=True)
            state = json.loads(path.read_text())
        for fd in sink.get('fds', []):  # every descriptor it got is closed again
            with self.assertRaises(OSError):
                os.fstat(fd)
        return calls, state

    def test_the_caller_reads_the_stream_and_reports_how_it_ended(self):
        calls, state = self.consume()
        names = [name for name, _ in calls]
        self.assertLess(names.index('subscribe Closed'), names.index('Start'))
        self.assertIn(('subscribe Closed', '/session'), calls)
        self.assertEqual(names[-3:], ['OpenPipeWireRemote', 'OpenPipeWireRemote', 'Close'])
        self.assertEqual((state['session'], state['node'], state['serial'], state['frames'], state['error']),
                         ('/session', 44, 901, 2, None))
        self.assertIsNotNone(state['last_frame_at'])
        self.assertGreaterEqual(state['closed_at'], state['last_frame_at'])
        self.assertEqual([(row['type'], row['message']) for row in state['ended']], [('error', 'no target node')])
        self.assertEqual((state['reopen']['opened'], state['reopen']['error']),
                         (False, app.DBUS_ERROR + 'AccessDenied'))

    def test_the_caller_hands_over_its_newest_frame_when_asked(self):
        picture = self.consume()[1]['picture']
        self.assertEqual(picture['size'], [2, 2])
        # GStreamer pads each RGB row to four bytes; the picture has none of it.
        self.assertEqual(zlib.decompress(base64.b64decode(picture['rgb'])), bytes(range(1, 13)))

    def test_a_remote_the_old_session_opens_is_reported_and_closed(self):
        self.assertTrue(self.consume(reopens=True)[1]['reopen']['opened'])

    def test_missing_gstreamer_parts_are_named_before_anything_is_asked(self):
        for options, message in (({'missing': ('pipewiresrc', 'fakesink')}, 'pipewiresrc, fakesink'),
                                 ({'typelib': False}, 'typelib Gst-1.0')):
            calls, state = self.consume(**options)
            self.assertIn('missing GStreamer', state['error'])
            self.assertIn(message, state['error'])
            self.assertNotIn('CreateSession', [name for name, _ in calls])


class PublishedNightly(unittest.TestCase):
    """marlin-tuna-nightly.yml's report-only app-integration (#404) and
    automatic time zone (#359) boots, run from the workflow's own step scripts on a scratch runner; no VM."""
    ROOT = Path(__file__).resolve().parents[2]
    TAG = 'v1.0.0-beta.9'

    def setUp(self):
        self.workflow = (self.ROOT / '.github/workflows/marlin-tuna-nightly.yml').read_text()
        self.steps = re.split(r'(?m)^      - ', self.workflow.split('    steps:\n', 1)[1])[1:]
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.work = Path(scratch.name)
        self.vm = self.work / 'mnt-vm'
        self.vm.mkdir()
        (self.vm / 'harness-tag').write_text(self.TAG + '\n')
        (self.work / 'release-harness').mkdir()
        (self.work / 'release-harness/scripts').symlink_to(self.ROOT / 'scripts')

    def step(self, marker):
        found = [step for step in self.steps if marker in step]
        self.assertEqual(len(found), 1, marker)
        return found[0]

    def shell(self, step, **env):
        script = textwrap.dedent(step.split('run: |\n', 1)[1]).replace('/mnt/vm', str(self.vm))
        paths = {name: self.work / name.lower() for name in ('GITHUB_OUTPUT', 'GITHUB_STEP_SUMMARY')}
        for path in paths.values():
            path.write_text('')
        subprocess.run(['bash', '-e', '-c', script], cwd=self.work, check=True, capture_output=True, text=True,
                       timeout=60, env={**os.environ, **{k: str(v) for k, v in paths.items()}, **env})
        return {name: path.read_text() for name, path in paths.items()}

    def supported(self, containerfile, boot='app-integration'):
        lane = self.work / 'release-harness/packaging/marlin/vm-lane'
        lane.mkdir(parents=True, exist_ok=True)
        (lane / 'Containerfile.published').write_text(containerfile)
        return self.shell(self.step(f'id: {boot}-support\n'))['GITHUB_OUTPUT']

    def publish(self, supported, outcome, assertions=None, boot='app-integration'):
        boots = {'app-integration': ('false', 'skipped'), 'autotz': ('false', 'skipped'), boot: (supported, outcome)}
        if assertions is not None:
            out = self.work / f'published-vm-{boot}'
            out.mkdir(exist_ok=True)
            (out / 'assertions.txt').write_text(assertions)
            (out / 'manifest.json').write_text(json.dumps({
                'acquisition': 'published', 'qualification_mode': 'strict',
                'waived_assertions': [], 'skipped_assertions': []}))
        lifecycle = self.work / 'published-vm-artifacts'
        lifecycle.mkdir(exist_ok=True)
        (lifecycle / 'assertions.txt').write_text('V-LIFECYCLE pass boot 5 of 5\n')
        summary = self.shell(self.step('name: Publish per-check results'), RUN_ID='7', RUN_URL='https://example.invalid/7',
                             APP_INTEGRATION_SUPPORTED=boots['app-integration'][0],
                             APP_INTEGRATION_OUTCOME=boots['app-integration'][1],
                             AUTOTZ_SUPPORTED=boots['autotz'][0],
                             AUTOTZ_OUTCOME=boots['autotz'][1])['GITHUB_STEP_SUMMARY']
        return json.loads((lifecycle / 'qualification.json').read_text()), summary

    def test_the_boot_runs_the_release_harness_on_the_installed_disk(self):
        boot = self.step('id: app-integration\n')
        self.assertIn('release-harness/scripts/tuna-vm-lane --disk /mnt/vm/disk.raw --out published-vm-app-integration', boot)
        for flag in ('--published', '--require-kvm', '--app-integration'):
            self.assertRegex(boot, rf'{flag}(?=\s)')
        self.assertNotRegex(boot, r'--(tour|boots|soak)')
        self.assertIn("if: ${{ !cancelled() && steps.disk.outcome == 'success' && "
                      "steps.app-integration-support.outputs.supported == 'true' }}", boot)
        self.assertIn('continue-on-error: true', boot)
        self.assertIn('timeout-minutes: 30\n', boot)
        self.assertIn('    timeout-minutes: 180\n', self.workflow)
        metas = lambda step: re.findall(r'--meta "([^"]+)"', step)
        self.assertEqual(metas(boot), metas(self.step('--boots 5')))
        self.assertLess(self.workflow.index('--boots 5'), self.workflow.index('--app-integration'))
        # The install line alone: the comment above it names packages too.
        install, = re.findall(r'(?m)^ *sudo apt-get install (.+)$', self.step('name: Prepare the existing KVM profile'))
        self.assertLessEqual({'qemu-system-modules-opengl', 'dbus-daemon', 'libglib2.0-bin',
                              'dosfstools', 'mtools'}, set(install.split()))
        upload = self.step('name: published-marlin-tuna-app-integration-')
        self.assertIn('path: published-vm-app-integration/', upload)
        self.assertIn("steps.app-integration.outcome != 'skipped'", upload)
        self.assertIn('retention-days: 30', upload)

    def test_support_is_read_from_the_checked_out_harness(self):
        fixture = (self.ROOT / 'packaging/marlin/vm-lane/Containerfile.published').read_text()
        self.assertEqual(self.supported(fixture), 'supported=true\n')
        old = re.sub(r'(?m)^COPY .*tuna-vm-app-integration\n', '# no tuna-vm-app-integration here\n', fixture)
        self.assertNotEqual(old, fixture)
        self.assertEqual(self.supported(old), 'supported=false\n')

    def resolve_harness(self, requested, pin=None):
        """Runs the resolve step's harness selection, from the pin lookup to the
        worktree, in a scratch clone whose origin has a main and a side branch."""
        step = self.step('name: Resolve the image under test')
        script = textwrap.dedent(step.split('run: |\n', 1)[1]).replace('/mnt/vm', str(self.vm))
        script = 'pin=$(awk' + script.split('pin=$(awk', 1)[1].split('          sudo podman build', 1)[0]
        script = script.split('git -C release-harness rev-parse HEAD', 1)[0] + 'git -C release-harness rev-parse HEAD | tee ' \
            + f'{self.vm}/harness-commit\n'
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        origin, clone = Path(scratch.name) / 'origin', Path(scratch.name) / 'clone'
        (self.vm / 'harness-commit').unlink(missing_ok=True)
        git = lambda *args, cwd=origin: subprocess.run(
            ['git', '-c', 'user.name=t', '-c', 'user.email=t@example.invalid', *args], cwd=cwd, check=True,
            capture_output=True, text=True).stdout.strip()
        origin.mkdir()
        git('init', '-q', '-b', 'main')
        git('config', 'uploadpack.allowAnySHA1InWant', 'true')
        commits = {}
        for name in ('release', 'merged'):
            git('commit', '-q', '--allow-empty', '-m', name)
            commits[name] = git('rev-parse', 'HEAD')
        git('tag', self.TAG, commits['release'])
        git('checkout', '-q', '-b', 'side', commits['release'])
        git('commit', '-q', '--allow-empty', '-m', 'side')
        commits['side'] = git('rev-parse', 'HEAD')
        git('checkout', '-q', 'main')
        git('clone', '-q', f'file://{origin}', str(clone), cwd=scratch.name)
        (clone / 'packaging/marlin/vm-lane').mkdir(parents=True)
        (clone / 'packaging/marlin/vm-lane/published-harness').write_text(pin.format(**commits) + '\n' if pin else '')
        requested = requested.format(**commits, **{k.upper(): v.upper() for k, v in commits.items()})
        run = subprocess.run(['bash', '-e', '-c', script], cwd=clone, capture_output=True, text=True, timeout=60, env={
            **os.environ, 'REQUESTED_HARNESS': requested, 'tag': self.TAG, 'package': 'tuna-desktop 1.0.0beta.9-1',
            'harness_ref': f'refs/tags/{self.TAG}^{{commit}}'})
        used = (self.vm / 'harness-commit').read_text().strip() if (self.vm / 'harness-commit').exists() else None
        return run, used, commits

    def test_the_dispatch_harness_input_is_passed_through_env_never_run(self):
        step = self.step('name: Resolve the image under test')
        env, run = step.split('        run: |\n', 1)
        self.assertIn('REQUESTED_HARNESS: ${{ inputs.harness }}', env)
        self.assertNotIn('inputs.harness', run)
        self.assertNotIn('inputs.harness', self.workflow.replace('REQUESTED_HARNESS: ${{ inputs.harness }}', ''))

    def test_no_harness_input_keeps_the_release_tag(self):
        run, used, commits = self.resolve_harness('')
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(used, commits['release'])
        self.assertNotIn('overridden', run.stdout)

    def test_no_harness_input_keeps_the_pin(self):
        run, used, commits = self.resolve_harness('', pin='1.0.0beta.9-1 {merged}')
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(used, commits['merged'])

    def test_a_malformed_harness_input_is_rejected(self):
        for bad in ('abc1234', '{MERGED}', 'main', '--upload-pack=touch x', '-' + 'a' * 39, 'a' * 41):
            with self.subTest(bad=bad):
                run, used, _ = self.resolve_harness(bad)
                self.assertNotEqual(run.returncode, 0)
                self.assertIn('bad harness input', run.stderr)
                self.assertIsNone(used)

    def test_a_harness_that_is_not_on_main_is_rejected(self):
        run, used, _ = self.resolve_harness('{side}')
        self.assertNotEqual(run.returncode, 0)
        self.assertIn('is not an ancestor of origin/main', run.stderr)
        self.assertIsNone(used)

    def test_a_harness_on_main_overrides_the_tag_and_the_pin(self):
        run, used, commits = self.resolve_harness('{merged}', pin='1.0.0beta.9-1 {release}')
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(used, commits['merged'])
        self.assertIn(f"harness overridden to {commits['merged']}", run.stdout)

    def test_an_old_harness_is_reported_as_not_run_never_as_a_pass(self):
        results, summary = self.publish('false', 'skipped')
        line = f'not run: harness {self.TAG} has no published app-integration boot'
        self.assertIn(line, summary)
        self.assertEqual(results['app_integration']['status'], line)
        self.assertEqual(results['app_integration']['checks'], {})
        # Without a disk the harness was never asked, and that is said instead.
        results, summary = self.publish('', 'skipped')
        self.assertNotIn(line, summary)
        self.assertTrue(results['app_integration']['status'].startswith('not run: '))

    def test_verdicts_are_reported_apart_from_the_strict_checks(self):
        results, summary = self.publish('true', 'failure', 'V-PICKER pass centred | modal\nV-PICKER-FLATPAK fail no grant\n')
        section = results['app_integration']
        self.assertEqual((section['status'], section['report_only'], section['acquisition']), ('fail', True, 'published'))
        self.assertEqual(section['checks'], {'V-PICKER': {'pass': True, 'detail': 'centred | modal'},
                                             'V-PICKER-FLATPAK': {'pass': False, 'detail': 'no grant'}})
        self.assertEqual(set(results['checks']), {'V-LIFECYCLE', 'V-STRICT-PUBLISHED-REPEAT'})
        strict, table = summary.split('## App-integration boot (report-only)')
        self.assertNotIn('V-PICKER', strict)
        self.assertIn('| V-PICKER | pass | centred \\| modal |', table)
        self.assertIn('| V-PICKER-FLATPAK | **FAIL** | no grant |', table)
        results, _ = self.publish('true', 'success', 'V-PICKER pass centred\n')
        self.assertEqual(results['app_integration']['status'], 'pass')
        # The lane failed after it wrote passing gates: still not a pass.
        results, _ = self.publish('true', 'failure', 'V-PICKER pass centred\n')
        self.assertEqual(results['app_integration']['status'], 'fail')

    def test_a_boot_that_ends_without_verdicts_is_a_failure(self):
        results, summary = self.publish('true', 'failure')
        self.assertTrue(results['app_integration']['status'].startswith('fail: '))
        self.assertIn('**FAIL**', summary.split('## App-integration boot (report-only)')[1])

    AUTOTZ_TITLE = '## Automatic time zone boot (report-only)'
    AUTOTZ_PASS = 'V-GDM-LOGIN pass typed\nV-AUTOTZ pass zone | followed\nV-NIGHT-LIGHT-GEOCLUE pass fix\n'

    def test_the_autotz_boot_runs_the_release_harness_with_an_image_receipt(self):
        boot = self.step('id: autotz\n')
        self.assertIn('release-harness/scripts/tuna-vm-lane --profile autotz --disk /mnt/vm/disk.raw '
                      '--out published-vm-autotz', boot)
        for flag in ('--published', '--require-kvm', '--strip-image /mnt/vm/published-autotz-receipt.json'):
            self.assertRegex(boot, rf'{flag}(?=\s)')
        self.assertNotRegex(boot, r'--(tour|boots|soak|app-integration)')
        self.assertIn("if: ${{ !cancelled() && steps.disk.outcome == 'success' && "
                      "steps.autotz-support.outputs.supported == 'true' }}", boot)
        self.assertIn('continue-on-error: true', boot)
        self.assertIn('timeout-minutes: 20\n', boot)
        metas = lambda step: re.findall(r'--meta "([^"]+)"', step)
        self.assertEqual(metas(boot), metas(self.step('--boots 5'))
                         + ['shipped_source_commit=$(cat /mnt/vm/source-commit)'])
        # The receipt is read from the fixture image, before the disk step
        # removes every image, and cannot fail the strict qualification.
        receipt = self.step('id: autotz-support\n')
        self.assertIn('continue-on-error: true', receipt)
        order = [self.steps.index(self.step(marker)) for marker in
                 ('podman build -f release-harness', 'id: autotz-support\n', 'podman rmi -a -f',
                  'id: app-integration\n', 'id: autotz\n', 'id: soak\n')]
        self.assertEqual(order, sorted(order))
        upload = self.step('name: published-marlin-tuna-autotz-')
        self.assertIn('path: published-vm-autotz/', upload)
        self.assertIn("steps.autotz.outcome != 'skipped'", upload)
        self.assertIn('retention-days: 30', upload)

    def test_the_published_receipt_is_made_only_for_a_harness_with_the_boot(self):
        root = self.ROOT
        fixture = (root / 'packaging/marlin/vm-lane/Containerfile.published').read_text()
        old = re.sub(r'(?m)^COPY .*tuna-native-session/\n', '', fixture)
        self.assertNotEqual(old, fixture)
        self.assertEqual(self.supported(old, 'autotz'), 'supported=false\n')
        self.assertFalse((self.vm / 'published-autotz-receipt.json').exists())
        # The real helper over a stand-in for podman, which prints what the
        # inspection program would read from the image.
        from vm_strip_image import GEOCLUE_POLICY, fixture_members, inspected_members, validate_published
        head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip()
        members = {}
        for name in inspected_members('autotz'):
            source = root / fixture_members('autotz').get(name, 'packaging/marlin/vm-lane/' + Path(name).name)
            members[name] = ('a' * 64 if name.startswith('/usr/bin/') or name == GEOCLUE_POLICY
                             else hashlib.sha256(source.read_bytes()).hexdigest())
        tools = self.work / 'bin'
        tools.mkdir()
        (self.work / 'observed.json').write_text(json.dumps(
            {'schema': 1, 'image_id': 'sha256:' + 'c' * 64, 'member_sha256': members}))
        (tools / 'sudo').write_text(f'#!/bin/sh\n[ "$2" = run ] || exit 0\ncat > /dev/null\ncat {self.work}/observed.json\n')
        (tools / 'sudo').chmod(0o755)
        for name, value in (('fixture-image-id', 'c' * 64), ('source-commit', 'b' * 40), ('harness-commit', head),
                            ('published-digest', 'sha256:' + 'e' * 64), ('shipped-package', 'tuna-desktop 1.0.0beta.9-1')):
            (self.vm / name).write_text(value + '\n')
        with mock.patch.dict(os.environ, PATH=f"{tools}:{os.environ['PATH']}", GITHUB_RUN_ID='7', GITHUB_RUN_ATTEMPT='1'):
            self.assertEqual(self.supported(fixture, 'autotz'), 'supported=true\n')
        receipt = json.loads((self.vm / 'published-autotz-receipt.json').read_text())
        validate_published(receipt)
        self.assertEqual((receipt['commit'], receipt['harness_commit'], receipt['image_id']),
                         ('b' * 40, head, 'sha256:' + 'c' * 64))

    def test_an_old_harness_has_no_automatic_time_zone_verdict(self):
        results, summary = self.publish('false', 'skipped', boot='autotz')
        line = f'not run: harness {self.TAG} has no published automatic time zone boot'
        self.assertIn(line, summary.split(self.AUTOTZ_TITLE)[1])
        self.assertEqual((results['automatic_timezone']['status'], results['automatic_timezone']['checks']), (line, {}))
        results, _ = self.publish('', 'skipped', boot='autotz')
        self.assertTrue(results['automatic_timezone']['status'].startswith('not run: no installed disk'))

    def test_automatic_time_zone_verdicts_stay_out_of_the_strict_checks(self):
        results, summary = self.publish('true', 'success', self.AUTOTZ_PASS, boot='autotz')
        section = results['automatic_timezone']
        self.assertEqual((section['status'], section['report_only'], section['acquisition']), ('pass', True, 'published'))
        self.assertEqual(section['artifact'], 'published-marlin-tuna-autotz-7')
        self.assertEqual(set(results['checks']), {'V-LIFECYCLE', 'V-STRICT-PUBLISHED-REPEAT'})
        strict, table = summary.split(self.AUTOTZ_TITLE)
        self.assertNotIn('V-AUTOTZ', strict)
        self.assertIn('| V-AUTOTZ | pass | zone \\| followed |', table)
        failed = self.AUTOTZ_PASS.replace('V-AUTOTZ pass', 'V-AUTOTZ fail')
        results, summary = self.publish('true', 'failure', failed, boot='autotz')
        self.assertEqual(results['automatic_timezone']['status'], 'fail')
        self.assertIn('| V-AUTOTZ | **FAIL** |', summary.split(self.AUTOTZ_TITLE)[1])

    def test_a_boot_without_an_automatic_time_zone_verdict_is_a_failure(self):
        for outcome, assertions in (('failure', None), ('cancelled', None), ('success', 'V-GDM-LOGIN pass typed\n'),
                                    ('success', 'V-AUTOTZ pass zone\n')):
            with self.subTest(outcome=outcome, assertions=assertions):
                results, summary = self.publish('true', outcome, assertions, boot='autotz')
                self.assertTrue(results['automatic_timezone']['status'].startswith('fail: '))
                self.assertIn('**FAIL**', summary.split(self.AUTOTZ_TITLE)[1])


class RemoteGuest(CaptureGuest):
    """CaptureGuest for a RemoteDesktop caller: GNOME's dialog has the "Allow
    Remote Interaction" row and Share; each of two granted callers, one by
    Notify* and one by EIS, injects into the focused window until the lock ends
    its grant. A fault that starts "notify:" or "eis:" breaks that caller."""
    def __init__(self, clock, fault=None):
        super().__init__(clock, fault)
        self.allowed, self.typed, self.focused_window = False, [], False
        self.locked_at = None
        self.open_at_request = []  # the callers still open at each request

    def nodes(self):
        if not self.asking:
            return []
        return [{'role': 'button', 'name': name, 'depth': 4, 'focused': self.focus == name, 'checked': False}
                for name in ('Cancel', 'Share')] + [
            {'role': 'list item', 'name': app.REMOTE_SWITCH, 'depth': 8, 'focused': self.focus == 'row',
             'checked': False},
            {'role': 'switch', 'name': app.REMOTE_SWITCH, 'depth': 10, 'focused': False, 'checked': self.allowed}]

    def keys(self, *codes):
        code, = codes
        if not self.asking:  # a real key to the window
            assert not self.locked and self.focused_window, code
            if self.fault != 'keyboard lost':
                self.typed.append(46)
            return
        assert self.dialog_focused, code
        if code == 'tab':
            stops = ['Cancel', *(['Share'] if self.allowed else []), 'row']
            self.focus = stops[(stops.index(self.focus) + 1) % len(stops)] if self.focus in stops else stops[0]
        elif code == 'esc':
            self.reply(0 if self.fault == 'cancel_grants' else 1)
        elif code == 'spc':
            assert self.focus == 'row', self.focus
            self.allowed = self.fault != 'switch stuck'
        else:
            assert (code, self.focus) == ('ret', 'Share'), (code, self.focus)
            self.reply(0)

    def reply(self, response):
        value = self.clients[self.asking]
        short = self.fault in ('keyboard only', f"{value['route']}: keyboard only")
        value.update(response=response, devices=(1 if short else 3) if response == 0 else None)
        if response == 0:
            if self.fault != f"{value['route']}: never ready":
                value['stage'] = 'injecting'
            if value['route'] == 'eis' and self.fault != 'no eis':
                value['eis'] = 'resumed'
        self.asking = None

    def click(self, x, y):
        if self.asking:
            super().click(x, y)
        else:
            super().click(x, y)
            self.focused_window = not self.locked

    def inject(self, value):
        dead = value['closed_at'] is not None or value['eis_disconnected_at'] is not None
        # A locked session hands the window nothing, whatever a route still accepts.
        lives = not self.locked and (not dead or (self.fault == 'input after unlock' and self.unlocked_again))
        eis = value['route'] == 'eis'
        if lives and self.fault not in ('no delivery', f"{value['route']}: not delivered"):
            self.typed.append(48 if eis else 30)
            self.clicks += 1
        notify = dict.fromkeys(app.NOTIFY_CALLS, app.DBUS_ERROR + 'AccessDenied' if dead else None)
        attempt = {'eis': 'dead' if dead else 'sent', 'fd': 'hangup' if dead else 'open'} if eis else \
            {'notify': notify}
        if self.locked or self.unlocked_again:  # one route, or part of one, left standing
            when, _, fault = (self.fault or '').partition(': ')
            if when == ('after' if self.unlocked_again else 'locked'):
                if fault == 'notify accepted':
                    attempt.update({} if eis else {'notify': dict.fromkeys(notify)})
                elif eis:
                    if fault == 'eis sends':
                        attempt['eis'] = 'sent'
                    elif fault == 'socket open':
                        attempt['fd'] = 'open'
                elif fault == 'pointer accepted':
                    attempt['notify'] = {call: None if 'Pointer' in call else error for call, error in notify.items()}
                elif fault == 'portal gone':
                    attempt['notify'] = dict.fromkeys(notify, app.DBUS_ERROR + 'ServiceUnknown')
                elif fault == 'no notify answer':
                    attempt['notify'] = {}
        value['attempts'].append(attempt)
        return attempt

    def run(self, action, *args, timeout=60):
        if action == 'app-screencast-identity':
            rows = {name: {'uid': 1000, 'exe_uid': 0, 'exe_mode': 0o755, 'package': name, 'exe': exes[0]}
                    for name, exes in app.REMOTE_BINARIES.items()}
            if self.fault == 'unpackaged':
                rows['provider']['package'] = None
            return rows
        if action in ('app-screencast-remote', 'app-screencast-notify'):
            self.started += 1
            self.consumer = args[0]
            self.open_at_request.append([value['route'] for value in self.clients.values()])
            self.clients[args[0]] = {'response': None, 'devices': None, 'error': None, 'stage': 'Start', 'eis': None,
                                     'closed_at': None, 'eis_disconnected_at': None, 'attempts': [],
                                     'route': 'eis' if action.endswith('remote') else 'notify'}
            self.asking, self.focus, self.allowed, self.dialog_focused = args[0], None, False, False
            self.focused_window = False
            if self.fault == 'silent grant' and self.started > 2:
                self.allowed = True
                self.reply(0)
            return {}
        if action == 'app-screencast-state':
            value = self.clients[args[0]]
            value['now'] = self.clock.monotonic()
            route = value['route']
            if value['attempts'] and not self.locked_at:  # ended before any lock
                if self.fault == f'{route}: closed early':
                    value['closed_at'] = value['now']
                elif self.fault == f'{route}: disconnected early':
                    value['eis_disconnected_at'] = value['now']
            if self.fault == f'{route}: late Closed' and self.locked_at and value['now'] >= self.locked_at + 5:
                value['closed_at'] = value['closed_at'] or value['now']
            return copy.deepcopy(value)
        if action == 'app-screencast-inject':
            return self.inject(self.clients[args[0]])
        if action == 'app-scale-state':
            return {'client': {'clicks': self.clicks, 'keys': list(self.typed)}}
        if action == 'lock-session':
            self.locked, self.locked_at = True, self.clock.monotonic()
            for value in self.clients.values():
                if self.fault not in ('no Closed', 'nothing revoked', f"{value['route']}: no Closed",
                                      f"{value['route']}: late Closed"):
                    value['closed_at'] = self.clock.monotonic()
                if value['route'] == 'eis' and self.fault not in ('no disconnect', 'nothing revoked'):
                    value['eis_disconnected_at'] = self.clock.monotonic()
            return {}
        return super().run(action, *args, timeout=timeout)


def paint(width, height, colour):
    """An RGB picture of `colour(x, y)`."""
    return width, height, bytes(c for y in range(height) for x in range(width) for c in colour(x, y))


class ScreenshotGuest:
    """The portal's interactive Screenshot request and the shell's screenshot
    UI: its S and C keys pick the mode, Return captures, Escape and a lock
    close it. `fault` breaks one contract."""
    OUTPUT = [1280, 800]
    INITIAL = [480, 300, 320, 200]
    PLACES = {'target': [460, 280, 360, 240], 'front': [100, 100, 480, 320]}
    SELECTORS = {'Tuna VM shot target': [100, 200, 360, 240], 'Tuna VM shot front': [600, 200, 480, 320]}

    def __init__(self, fault=None):
        self.fault, self.locked, self.mapped, self.mode = fault, False, False, 'Selection'
        self.clients, self.files, self.frames, self.waiting = {}, {'Screenshot From old.png'}, [], None
        self.lost_keys = 1 if fault == 'lost key' else 0
        self.windows, self.selection, self.checked, self.picture = {}, list(self.INITIAL), None, None
        self.pointer, self.press = (0, 0), None

    @staticmethod
    def colour(kind, x):
        if kind == 'front':
            return (0, 0, 255)
        return (255, 0, 255) if x < 180 else (0, 255, 0)

    def screen(self, x, y):
        for kind in ('front', 'target'):
            if kind in self.windows:
                wx, wy, w, h = self.PLACES[kind]
                if wx <= x < wx + w and wy <= y < wy + h:
                    return self.colour(kind, x - wx)
        return (40, y % 256, 40)

    def window_picture(self, kind):
        w, h = self.PLACES[kind][2:]
        return paint(w, h, lambda x, y: self.colour(kind, x))

    def captured(self):
        """The picture Return saves in the mode the UI is in."""
        if self.mode == 'Screen':
            return None
        if self.mode == 'Selection':
            x, y, w, h = self.selection
            if self.fault == 'area wrong size':
                w, h = self.OUTPUT
                x = y = 0
            if self.fault == 'area wrong pixels':
                x += 40
            return paint(w, h, lambda i, j: self.screen(x + i, y + j))
        if self.fault == 'window fullscreen':
            return paint(*self.OUTPUT, self.screen)
        if self.fault == 'window fallback':
            return self.window_picture('front')
        if self.fault == 'window wrong pixels':
            return paint(360, 240, lambda x, y: (9, 9, 9))
        return self.window_picture(self.checked)

    def pointer_event(self, events):
        for event in events:
            data = event['data']
            if event['type'] == 'abs':
                axis = 0 if data['axis'] == 'x' else 1
                at = list(self.pointer)
                at[axis] = round(data['value'] * self.OUTPUT[axis] / 32767)
                self.pointer = tuple(at)
                if self.press and self.fault != 'drag ignored':
                    (px, py), (x, y) = self.press, self.pointer
                    self.selection = [min(px, x), min(py, y), abs(x - px), abs(y - py)]
            elif not data['down']:
                self.press = None
            elif self.mapped and self.mode == 'Selection':
                self.press = self.pointer
            elif self.mapped and self.mode == 'Window' and self.fault != 'window click ignored':
                for name, (x, y, w, h) in self.SELECTORS.items():
                    if x <= self.pointer[0] < x + w and y <= self.pointer[1] < y + h:
                        self.checked = name.rsplit(' ', 1)[1]

    def cmd(self, command, **args):
        if command == 'input-send-event':
            return self.pointer_event(args['events'])
        assert command == 'screendump' and args['format'] == 'ppm', command
        width, height, pixels = paint(*self.OUTPUT, self.screen)
        Path(args['filename']).write_bytes(f'P6\n{width} {height}\n255\n'.encode() + pixels)

    def answer(self, code, save=False):
        uri = None
        if save:
            self.files.add('Screenshot From new.png')
            uri = 'file:///home/tuna-test/Pictures/Screenshots/Screenshot%20From%20new.png'
        if self.waiting in self.clients:
            self.clients[self.waiting].update(response=code, uri=uri)
        self.waiting = None

    def keys(self, *codes):
        if self.lost_keys:
            self.lost_keys -= 1
            return
        if not self.mapped:
            return
        (key,) = codes
        if key == 'esc' and self.fault != 'ignores escape':
            self.mapped = False
            if self.fault == 'uri after escape':
                self.answer(0, save=True)
            elif self.fault != 'never answers':
                self.answer(2)
        elif key in ('s', 'c', 'w') and self.fault != 'mode stuck':
            self.mode = {'s': 'Selection', 'c': 'Screen', 'w': 'Window'}[key]
        elif key == 'ret':
            self.mapped = False
            self.picture = self.captured()
            self.answer(2 if self.fault == 'capture fails' else 0, save=self.fault != 'capture fails')

    def frame(self, path):
        self.frames.append(Path(path).name)

    def run(self, action, *args, timeout=60):
        if action == 'app-scene':
            layers = [{'namespace': app.SCREENSHOT_UI, 'rect': [0, 0, 1280, 800]}] if self.mapped else []
            focused = 'target' if self.fault == 'target focused' else list(self.windows)[-1:]
            return {'layers': layers, 'locked': self.locked, 'focused': ''.join(focused) or None,
                    'outputs': [{'name': 'Virtual-1', 'rect': [0, 0, *self.OUTPUT]}]}
        if action == 'app-display':
            return {'monitors': [dict(FIRST)], 'logical': [logical(0, 0, ['Virtual-1'], True)]}
        if action == 'app-shot-window-start':
            self.windows[args[0]] = args[1]
            return {'window': {'id': args[0], 'rect': list(self.PLACES[args[0]])}}
        if action == 'app-shot-window-stop':
            self.windows.pop(args[0], None)
            return {}
        if action == 'app-screenshots-list':
            return {'names': sorted(self.files)}
        if action == 'app-screenshots-take':
            self.files.remove(args[0])
            return {}
        if action == 'app-screenshot-request-start':
            client = self.clients[args[0]] = {'handle': '/request', 'response': None, 'uri': None, 'error': None}
            self.waiting = args[0]
            if self.locked:
                self.mapped = self.fault == 'ui while locked'
                if self.fault == 'picture while locked':
                    self.answer(0, save=True)
                else:
                    self.answer(2)
            elif self.fault == 'never maps':
                pass
            elif self.fault == 'no consent':
                self.answer(0, save=True)
            else:
                self.mapped, self.checked = True, list(self.windows)[-1] if self.windows else None
            return dict(client)
        if action == 'app-screenshot-request-state':
            return dict(self.clients[args[0]])
        if action == 'app-screenshot-request-tree':
            nodes = [{'name': name, 'checked': name == self.mode} for name in ('Selection', 'Screen', 'Window')]
            if self.mode == 'Selection':
                x, y, w, h = self.selection
                nodes.append({'name': f'Selected area at x {x}, y {y}, width {w}, height {h}'})
            if self.mode == 'Window':
                nodes += [{'name': name, 'checked': name.endswith(f' {self.checked}'), 'extents': list(rect)}
                          for name, rect in self.SELECTORS.items() if name.rsplit(' ', 1)[1] in self.windows]
            return {'nodes': nodes}
        if action == 'app-screenshot-request-pixels':
            self.files.discard('Screenshot From new.png')
            width, height, pixels = self.picture
            return {'name': 'Screenshot From new.png', 'size': [width, height],
                    'rgb': base64.b64encode(zlib.compress(pixels)).decode() if width * height <= 640 * 480 else None}
        if action == 'app-screenshot-request-picture':
            self.files.discard('Screenshot From new.png')
            return {'name': 'Screenshot From new.png',
                    'size': [640, 400] if self.fault == 'wrong size' else self.OUTPUT,
                    'colors': 1 if self.fault == 'flat picture' else 16}
        if action == 'app-screenshot-request-stop':
            del self.clients[args[0]]
            return {}
        if action == 'lock-session':
            self.locked = self.fault != 'never locks'
            if self.locked and self.fault != 'ui survives lock':
                self.mapped = False
                if self.fault == 'uri after lock':
                    self.answer(0, save=True)
                else:
                    self.answer(2)
            return {}
        if action == 'unlock-session':
            self.locked = False
            return {}
        raise AssertionError(action)

    def close(self):
        pass


class CaptureScreenshot(unittest.TestCase):
    """V-CAPTURE-SCREENSHOT: the interactive Screenshot request on the image."""
    SOURCE = Path(__file__).resolve().parents[2] / 'packaging/marlin/vm-lane/tuna-vm-app-integration'

    def play(self, fault=None):
        clock = Clock()
        guest = ScreenshotGuest(fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_capture_screenshot()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/capture-screenshot.json').read_text())
        return failures, evidence, guest

    def assert_clean(self, guest):
        self.assertEqual((guest.clients, guest.locked, guest.mapped), ({}, False, False))
        self.assertEqual(guest.files, {'Screenshot From old.png'})
        self.assertEqual(guest.windows, {})

    def test_the_request_follows_the_user(self):
        for fault in (None, 'lost key'):
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                self.assertEqual(failures, [])
                self.assertEqual([(row['case'], row['result']) for row in evidence['cases']],
                                 [(case, 'passed') for case in app.SCREENSHOT_CASES])
                self.assertEqual(evidence['screen']['picture']['size'], [1280, 800])
                self.assertEqual(evidence['area']['picture']['size'], [320, 160])
                self.assertEqual(evidence['window']['picture']['size'], [360, 240])
                self.assertEqual(guest.frames, [])
                self.assert_clean(guest)

    def test_each_broken_contract_fails_its_case_and_leaves_nothing_behind(self):
        for fault, case, message in (
                ('never maps', 'escape', 'never mapped'),
                ('no consent', 'escape', 'before the screenshot UI mapped'),
                ('uri after escape', 'escape', 'returned the URI'),
                ('never answers', 'escape', 'never answered'),
                ('mode stuck', 'screen', 'the Screen mode was never chosen'),
                ('wrong size', 'screen', 'the picture is [640, 400], the output [1280, 800]'),
                ('flat picture', 'screen', 'single flat colour'),
                ('capture fails', 'screen', 'Capture answered 2'),
                ('drag ignored', 'area', 'the drag never selected'),
                ('area wrong size', 'area', 'the picture is [1280, 800], the selected area [320, 160]'),
                ('area wrong pixels', 'area', 'not the selected area'),
                ('target focused', 'window', 'is not unfocused'),
                ('window click ignored', 'window', 'was never checked'),
                ('window fullscreen', 'window', 'the picture is [1280, 800], the window [360, 240]'),
                ('window fallback', 'window', 'the picture is [480, 320], the window [360, 240]'),
                ('window wrong pixels', 'window', 'the window has'),
                ('never locks', 'lock-closes', 'never locked'),
                ('ui survives lock', 'lock-closes', 'left the screenshot UI open'),
                ('uri after lock', 'lock-closes', 'returned the URI'),
                ('ui while locked', 'locked', 'showed the screenshot UI'),
                ('picture while locked', 'locked', 'new pictures were saved')):
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                rows = {row['case']: row for row in evidence['cases']}
                self.assertEqual(rows[case]['result'], 'failed', rows)
                self.assertIn(message, rows[case]['reason'])
                self.assertIn(f'{case}: failed', '; '.join(failures))
                self.assertIn(f'capture-screenshot-{case}-failure.png', guest.frames)
                if fault != 'ui while locked':
                    self.assert_clean(guest)

    def test_a_ui_that_ignores_escape_is_reported_by_the_cleanup(self):
        failures, evidence, _ = self.play('ignores escape')
        self.assertIn('never closed on Escape', evidence['cases'][0]['reason'])
        self.assertIn('cleanup: the screenshot UI never closed on Escape', '; '.join(failures))

    # The guest's side.
    def test_a_pictures_pixels_are_rgb_without_row_padding(self):
        probe = CaptureLock.probe(self)
        # Two rows of two RGBA pixels, four bytes of padding after each.
        rows = bytes(range(8)) + b'....' + bytes(range(8, 16)) + b'....'
        gi = mock.MagicMock()
        texture = gi.repository.Gdk.Texture.new_from_filename.return_value
        texture.get_width.return_value, texture.get_height.return_value = 2, 2
        data = mock.Mock(get_data=lambda: rows)
        gi.repository.Gdk.TextureDownloader.new.return_value.download_bytes.return_value = data, 12
        with mock.patch.dict(sys.modules, {'gi': gi, 'gi.repository': gi.repository}):
            result = probe['screenshot_pixels']('/unused')
            self.assertEqual(app.decoded_picture(result), (2, 2, bytes([0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14])))
            texture.get_width.return_value = 1280
            texture.get_height.return_value = 800
            self.assertEqual(probe['screenshot_pixels']('/unused'), {'size': [1280, 800], 'rgb': None})

    def test_only_a_saved_screenshot_is_read_and_removed(self):
        probe = CaptureLock.probe(self)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            probe['RUNTIME'], probe['screenshots_dir'] = root, lambda: root
            probe['as_user'] = mock.Mock(return_value=mock.Mock(stdout='{"size": [4, 4], "colors": 2}'))
            state = probe['screenshot_request_path']('0' * 16)
            shot = root / 'Screenshot From 2026-12-25 10-00-00.png'
            shot.write_bytes(b'png')
            for uri in (None, 'https://example.org/a.png', (root / 'other.png').as_uri(),
                        (root.parent / shot.name).as_uri()):
                state.write_text(json.dumps({'pid': os.getpid(), 'uri': uri}))
                state.chmod(0o600)
                with self.subTest(uri), self.assertRaisesRegex(RuntimeError, 'not a saved screenshot'):
                    probe['screenshot_request']('picture', '0' * 16)
            self.assertTrue(shot.exists())
            state.write_text(json.dumps({'pid': os.getpid(), 'uri': shot.as_uri()}))
            self.assertEqual(probe['screenshot_request']('picture', '0' * 16),
                             {'name': shot.name, 'size': [4, 4], 'colors': 2})
            self.assertFalse(shot.exists())
            shot.write_bytes(b'png')
            probe['screenshot_request']('pixels', '0' * 16)
            self.assertIn('--screenshot-pixels', probe['as_user'].call_args.args)
            self.assertFalse(shot.exists())


class ScreenshotMultiGuest(ScreenshotGuest):
    """Two-output screenshot guest (100% primary beside 125% second) with
    real per-monitor Screenshot frames in AT-SPI."""
    SECOND_RECT = [1280, 0, 1536, 864]
    LOCAL_SELECTORS = {'front': [100, 200, 480, 320], 'target': [100, 200, 360, 240]}

    MODES = [{'id': f'{w}x{h}', 'width': w, 'height': h, 'supported_scales': [1.0, 1.25]}
             for w, h in ((1280, 800), (1920, 1080), (1024, 768))]

    def __init__(self, fault=None):
        super().__init__(fault)
        self.second_plugged = False
        self.second_scale = 1.0
        self.display = {'serial': 1, 'monitors': [dict(FIRST, mode_details=list(self.MODES))],
                        'logical': [logical(0, 0, ['Virtual-1'], True)]}
        self.keys_seen = []
        self.head_ops = []
        self.window_outputs = {}

    def stage(self):
        if self.second_plugged and self.second_scale == app.PICKER_SCALE:
            return [1280 + self.SECOND_RECT[2], self.SECOND_RECT[3]]
        return list(self.OUTPUT)

    def plug(self, head, width, height):
        self.head_ops.append((head, width, height))
        if head != 1:
            return
        if width and height:
            self.second_plugged = True
            self.second_scale = 1.0
            first = dict(FIRST, mode_details=list(self.MODES))
            other = dict(SECOND, current=[width, height], mode_details=list(self.MODES))
            self.display = {'serial': 2, 'monitors': [first, other],
                            'logical': [logical(0, 0, ['Virtual-1'], True),
                                        logical(1280, 0, ['Virtual-2'], False, 1.0)]}
        else:
            self.second_plugged = False
            self.second_scale = 1.0
            self.display = {'serial': 3, 'monitors': [dict(FIRST, mode_details=list(self.MODES))],
                            'logical': [logical(0, 0, ['Virtual-1'], True)]}

    def pointer_event(self, events):
        stage = self.stage()
        for event in events:
            data = event['data']
            if event['type'] == 'abs':
                axis = 0 if data['axis'] == 'x' else 1
                at = list(self.pointer)
                at[axis] = round(data['value'] * stage[axis] / 32767)
                self.pointer = tuple(at)
            elif data['down'] and self.mapped and self.mode == 'Window' and self.fault != 'window click ignored':
                # Allow clicking target selector in second output if used.
                sx, sy, sw, sh = self.SECOND_RECT
                lx, ly, lw, lh = self.LOCAL_SELECTORS['target']
                if sx + lx <= self.pointer[0] < sx + lx + lw and sy + ly <= self.pointer[1] < sy + ly + lh:
                    self.checked = 'target'

    def keys(self, *codes):
        self.keys_seen.extend(codes)
        if not self.mapped:
            return
        (key,) = codes
        if self.mode == 'Window' and key == 'right':
            if self.fault not in ('right ignored', 'ignores escape'):
                self.checked = 'target'
            return
        if self.mode == 'Window' and key == 'left':
            if self.fault != 'left ignored':
                self.checked = 'front'
            return
        if key == 'ret' and self.checked == 'target':
            self.mapped = False
            if self.fault == 'wrong scale':
                w, h = self.PLACES['target'][2:]
            elif self.fault == 'window fallback':
                w, h = self.PLACES['front'][2:]
            else:
                w = round(self.PLACES['target'][2] * self.second_scale)
                h = round(self.PLACES['target'][3] * self.second_scale)
            if self.fault == 'wrong pixels':
                self.picture = paint(w, h, lambda x, y: (9, 9, 9))
            elif self.fault == 'window fallback':
                self.picture = self.window_picture('front')
            else:
                self.picture = paint(w, h, lambda x, y: self.colour('target', x * 360 // w))
            self.answer(2 if self.fault == 'capture fails' else 0, save=self.fault != 'capture fails')
            return
        super().keys(*codes)

    def run(self, action, *args, timeout=60):
        if action == 'app-display':
            return copy.deepcopy(self.display)
        if action == 'app-apply-monitors':
            if self.fault == 'plug refused':
                return {'ok': False, 'error': 'refused'}
            configs = json.loads(args[2])
            self.second_scale = configs[1][2]
            self.display['logical'] = [
                logical(0, 0, ['Virtual-1'], True, 1.0),
                logical(1280, 0, ['Virtual-2'], False, self.second_scale),
            ]
            return {'ok': True}
        if action == 'app-scene':
            outputs = [{'name': 'Virtual-1', 'rect': [0, 0, *self.OUTPUT], 'primary': True}]
            if self.second_plugged and self.second_scale == app.PICKER_SCALE:
                outputs.append({'name': 'Virtual-2', 'rect': list(self.SECOND_RECT), 'primary': False})
            layers = [{'namespace': app.SCREENSHOT_UI, 'rect': [0, 0, *self.OUTPUT]}] if self.mapped else []
            if self.mapped and len(outputs) == 2:
                layers.append({'namespace': app.SCREENSHOT_UI, 'rect': list(self.SECOND_RECT)})
            focused = 'target' if self.fault == 'target focused' else (list(self.windows)[-1] if self.windows else None)
            return {'layers': layers, 'locked': self.locked, 'focused': focused, 'outputs': outputs}
        if action == 'app-shot-window-start':
            kind, key = args
            self.windows[kind] = key
            on_second = self.pointer[0] >= 1280
            if kind == 'target' and self.fault == 'wrong target output':
                on_second = False
            if kind == 'front' and self.fault == 'wrong front output':
                on_second = True
            self.window_outputs[kind] = 'second' if on_second else 'primary'
            ox = self.SECOND_RECT[0] if on_second else 0
            x, y, w, h = self.PLACES[kind]
            return {'window': {'id': kind, 'rect': [ox + (x % 600), y, w, h]}}
        if action == 'app-shot-window-stop':
            self.window_outputs.pop(args[0], None)
            return super().run(action, *args, timeout=timeout)
        if action == 'app-screenshot-request-start':
            resp = super().run(action, *args, timeout=timeout)
            if self.fault == 'target starts checked':
                self.checked = 'target'
            else:
                self.checked = 'front' if 'front' in self.windows else self.checked
            return resp
        if action == 'app-screenshot-request-tree':
            nodes = [
                {'role': 'frame', 'name': 'Screenshot', 'toplevel': 'Screenshot', 'depth': 1,
                 'checked': False, 'focused': False, 'extents': [0, 0, *self.OUTPUT]},
                *[{'role': 'toggle button', 'name': name, 'toplevel': 'Screenshot', 'depth': 2,
                   'checked': name == self.mode, 'focused': False, 'extents': [500, 700, 80, 40]}
                  for name in ('Selection', 'Screen', 'Window')],
            ]
            if self.mode == 'Window':
                if 'front' in self.windows:
                    nodes.append({'role': 'toggle button', 'name': app.SHOT_TITLES['front'],
                                  'toplevel': 'Screenshot', 'depth': 3,
                                  'checked': self.checked == 'front', 'focused': self.checked == 'front',
                                  'extents': list(self.LOCAL_SELECTORS['front'])})
                if 'target' in self.windows and self.fault == 'target selector on primary':
                    nodes.append({'role': 'toggle button', 'name': app.SHOT_TITLES['target'],
                                  'toplevel': 'Screenshot', 'depth': 3,
                                  'checked': self.checked == 'target', 'focused': False,
                                  'extents': list(self.LOCAL_SELECTORS['target'])})
            if self.second_plugged:
                nodes.extend([
                    {'role': 'frame', 'name': 'Screenshot', 'toplevel': 'Screenshot', 'depth': 1,
                     'checked': False, 'focused': False, 'extents': list(self.SECOND_RECT[2:])},
                    {'role': 'image', 'name': 'Screen Virtual-2', 'toplevel': 'Screenshot', 'depth': 2,
                     'checked': False, 'focused': False, 'extents': [0, 0, *self.SECOND_RECT[2:]]},
                ])
                if self.mode == 'Window' and 'target' in self.windows and self.fault not in (
                        'target selector on primary', 'target selector missing'):
                    extents = ([1400, 200, 360, 240] if self.fault == 'target selector outside second'
                               else list(self.LOCAL_SELECTORS['target']))
                    nodes.append({'role': 'toggle button', 'name': app.SHOT_TITLES['target'],
                                  'toplevel': 'Screenshot', 'depth': 3,
                                  'checked': self.checked == 'target', 'focused': False,
                                  'extents': extents})
            return {'nodes': nodes}
        return super().run(action, *args, timeout=timeout)


class CaptureScreenshotMulti(unittest.TestCase):
    """V-CAPTURE-SCREENSHOT-MULTI: per-monitor window selectors on two outputs."""

    def play(self, fault=None):
        clock = Clock()
        guest = ScreenshotMultiGuest(fault)
        with tempfile.TemporaryDirectory() as out, \
                mock.patch.object(app, 'time', clock), \
                mock.patch.object(app.Lane, 'set_head',
                                  lambda lane, head, width, height, x=0, y=0: guest.plug(head, width, height)):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_capture_screenshot_multi()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/capture-screenshot-multi.json').read_text())
        return failures, evidence, guest

    def assert_clean(self, guest):
        self.assertEqual((guest.clients, guest.locked, guest.mapped), ({}, False, False))
        self.assertEqual(guest.files, {'Screenshot From old.png'})
        self.assertEqual(guest.windows, {})
        self.assertFalse(guest.second_plugged)
        self.assertEqual(len(guest.display['monitors']), 1)
        self.assertEqual(guest.head_ops[-1], (1, 0, 0))

    def test_cross_monitor_arrows_and_scaled_window_capture_pass(self):
        failures, evidence, guest = self.play()
        self.assertEqual(failures, [])
        self.assertEqual(evidence['cleanup'], [])
        self.assertTrue(evidence['initial'][app.SHOT_TITLES['front']]['checked'])
        self.assertFalse(evidence['initial'][app.SHOT_TITLES['target']]['checked'])
        self.assertTrue(app.contains([0, 0, 1280, 800], evidence['initial'][app.SHOT_TITLES['front']]['rect']))
        self.assertTrue(app.contains([1280, 0, 1536, 864], evidence['initial'][app.SHOT_TITLES['target']]['rect']))
        self.assertTrue(evidence['after_right'][app.SHOT_TITLES['target']]['checked'])
        self.assertFalse(evidence['after_right'][app.SHOT_TITLES['front']]['checked'])
        self.assertTrue(evidence['after_left'][app.SHOT_TITLES['front']]['checked'])
        self.assertFalse(evidence['after_left'][app.SHOT_TITLES['target']]['checked'])
        self.assertTrue(evidence['selected_target'][app.SHOT_TITLES['target']]['checked'])
        self.assertEqual(evidence['window_size'], [450, 300])
        self.assertEqual(evidence['picture']['size'], [450, 300])
        self.assertIn('right', guest.keys_seen)
        self.assertIn('left', guest.keys_seen)
        self.assertEqual(guest.frames, [])
        self.assert_clean(guest)

    def test_wrong_output_or_scale_and_arrow_faults_fail_and_clean_up(self):
        for fault, message in (
                ('wrong target output', 'not on the second output'),
                ('wrong front output', 'not on the primary output'),
                ('target focused', 'is not focused'),
                ('target starts checked', 'started checked'),
                ('target selector on primary', 'not within the second output'),
                ('target selector outside second', 'not within the second output'),
                ('target selector missing', 'never appeared'),
                ('right ignored', 'Right arrow'),
                ('left ignored', 'Left arrow'),
                ('wrong scale', 'the picture is [360, 240], the window [450, 300]'),
                ('window fallback', 'the picture is [480, 320], the window [450, 300]'),
                ('wrong pixels', 'the window has'),
                ('plug refused', 'was refused')):
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                self.assertTrue(failures)
                self.assertIn(message, '; '.join(failures))
                self.assertIn('capture-screenshot-multi-failure.png', guest.frames)
                self.assertEqual(evidence['cleanup'], [])
                self.assert_clean(guest)

    def test_cleanup_on_failure_reports_leftover_ui_and_still_unplugs(self):
        failures, evidence, guest = self.play('ignores escape')
        self.assertTrue(failures)
        self.assertIn('never closed on Escape', '; '.join(evidence['cleanup']))
        self.assertIn('never closed on Escape', '; '.join(failures))
        self.assertEqual(guest.windows, {})
        self.assertEqual(guest.clients, {})
        self.assertFalse(guest.second_plugged)
        self.assertEqual(guest.head_ops[-1], (1, 0, 0))


class ScreenshotPointerGuest(ScreenshotGuest):
    """Selection-mode Show Pointer guest: starts unchecked (unless faulted),
    toggles with P, and draws the frozen pointer when on."""

    def __init__(self, fault=None):
        super().__init__(fault)
        if fault == 'starts in window':
            self.mode = 'Window'
        self.show_pointer = fault == 'initial-checked'
        self.opened_pointer = (0, 0)
        self.left = []
        self.keys_seen = []

    def captured(self):
        if self.mode == 'Selection':
            x, y, w, h = self.selection
            if self.fault == 'wrong size':
                w, h = self.OUTPUT
                x = y = 0
            if self.fault == 'wrong pixels':
                return paint(w, h, lambda i, j: (9, 9, 9) if i >= 180 else self.screen(x + i, y + j))
            draw_pointer = self.show_pointer
            if self.fault == 'missing pointer':
                draw_pointer = False
            elif self.fault == 'extra pointer':
                draw_pointer = True
            px = self.opened_pointer[0] - x
            py = self.opened_pointer[1] - y

            def pixel(i, j):
                if draw_pointer and px <= i < px + 12 and py <= j < py + 12:
                    return (255, 255, 255)
                return self.screen(x + i, y + j)

            return paint(w, h, pixel)
        return super().captured()

    def keys(self, *codes):
        self.keys_seen.extend(codes)
        if not self.mapped:
            return
        (key,) = codes
        if key == 'p':
            if self.fault in ('ignored-p', 'ignores escape'):
                return
            if self.fault == 'ignored-p-off' and self.show_pointer:
                return
            self.show_pointer = not self.show_pointer
            return
        if key == 'ret' and self.fault == 'leftover output file':
            self.left = ['output-0-pointer.png']
        super().keys(*codes)

    def run(self, action, *args, timeout=60):
        if action == 'app-screenshot-request-start':
            resp = super().run(action, *args, timeout=timeout)
            self.opened_pointer = self.pointer
            return resp
        if action == 'app-screenshot-request-tree':
            tree = super().run(action, *args, timeout=timeout)
            tree['nodes'].append({'name': 'Show Pointer', 'checked': self.show_pointer})
            return tree
        if action == 'app-screenshot-request-outputs':
            return {'names': list(self.left)}
        return super().run(action, *args, timeout=timeout)


class CaptureScreenshotPointer(unittest.TestCase):
    """V-CAPTURE-SCREENSHOT-POINTER: interactive Selection Show Pointer toggle."""

    def play(self, fault=None):
        clock = Clock()
        guest = ScreenshotPointerGuest(fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_capture_screenshot_pointer()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/capture-screenshot-pointer.json').read_text())
        return failures, evidence, guest

    def assert_clean(self, guest):
        self.assertEqual((guest.clients, guest.locked, guest.mapped), ({}, False, False))
        self.assertEqual(guest.files, {'Screenshot From old.png'})
        self.assertEqual(guest.windows, {})

    def test_show_pointer_on_and_off_captures_match_expected_pixels(self):
        for fault in (None, 'starts in window'):
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                self.assertEqual(failures, [])
                self.assertEqual(evidence['cleanup'], [])
                self.assertEqual(evidence['on']['picture']['size'], [340, 160])
                self.assertEqual(evidence['off']['picture']['size'], [340, 160])
                self.assertFalse(guest.show_pointer)
                self.assertEqual(guest.keys_seen.count('p'), 2)
                self.assertEqual(guest.frames, [])
                self.assert_clean(guest)

    def test_broken_pointer_contracts_fail_and_clean_up(self):
        for fault, message in (
                ('initial-checked', 'started checked'),
                ('ignored-p', 'did not turn on'),
                ('ignored-p-off', 'did not turn off'),
                ('missing pointer', 'no pointer pixel differed from off'),
                ('extra pointer', 'pointer box pixel'),
                ('wrong pixels', 'the window has'),
                ('wrong size', 'the selected area'),
                ('leftover output file', 'left behind')):
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                self.assertTrue(failures)
                self.assertIn(message, '; '.join(failures))
                self.assertIn('capture-screenshot-pointer-failure.png', guest.frames)
                self.assertEqual(evidence['cleanup'], [])
                self.assert_clean(guest)

    def test_cleanup_on_failure_reports_leftover_ui_and_still_cleans_up(self):
        failures, evidence, guest = self.play('ignores escape')
        self.assertTrue(failures)
        self.assertIn('never closed on Escape', '; '.join(evidence['cleanup']))
        self.assertIn('never closed on Escape', '; '.join(failures))
        self.assertIn('capture-screenshot-pointer-failure.png', guest.frames)
        self.assertEqual(guest.windows, {})
        self.assertEqual(guest.clients, {})


class ScreencastGuest(ScreenshotGuest):
    """Record Screen's V toggle, the WebM it records through the real
    selection UI, and the panel's Stop Screencast indicator."""
    STOP = (1100, 16, 140, 28)

    def __init__(self, fault=None):
        super().__init__(fault)
        self.cast = False
        self.recording = False
        self.screencasts = {'Screencast From old.webm'}
        self.alt = False
        self.keys_seen = []

    def cmd(self, command, **args):
        if command == 'input-send-event' and args['events'][0]['type'] == 'key':
            for event in args['events']:
                data = event['data']
                name, down = data['key']['data'], data['down']
                if name == 'alt':
                    self.alt = down
                elif name == 'print' and down and not self.alt:
                    # show-screenshot-ui is plain Print; Alt+Print is
                    # screenshot-window, which opens nothing.
                    self.mapped = True
                    self.mode = 'Selection'
                    self.selection = list(self.INITIAL)
            return None
        return super().cmd(command, **args)

    def keys(self, *codes):
        self.keys_seen.extend(codes)
        if not self.mapped:
            return
        (key,) = codes
        if key == 'v':
            self.cast = not self.cast
            return
        if key == 'ret' and self.cast:
            super().keys(*codes)
            self.recording = True
            return
        super().keys(*codes)

    def pointer_event(self, events):
        for event in events:
            data = event['data']
            if (event['type'] == 'btn' and not data['down'] and self.recording
                    and self.STOP[0] <= self.pointer[0] < self.STOP[0] + self.STOP[2]
                    and self.STOP[1] <= self.pointer[1] < self.STOP[1] + self.STOP[3]):
                self.recording = False
                self.screencasts.add('Screencast From new.webm')
                if self.fault == 'leftover recording':
                    self.screencasts.add('Screencast From leftover.webm')
                continue
            super().pointer_event([event])

    def run(self, action, *args, timeout=60):
        if action == 'app-screencasts-list':
            return {'names': sorted(self.screencasts)}
        if action == 'app-screencasts-take':
            name = args[0]
            self.screencasts.remove(name)
            if self.fault == 'no frames':
                return {'name': name, 'size': [0, 0], 'frames': 0, 'rgb': None}
            width, height = (320, 160) if self.fault == 'wrong size' else (340, 160)
            if self.fault == 'bad pixels':
                pixels = paint(width, height, lambda x, y: (9, 9, 9))[2]
            else:
                pixels = paint(width, height, lambda x, y: self.colour('target', x))[2]
            return {'name': name, 'size': [width, height], 'frames': 2,
                    'rgb': base64.b64encode(zlib.compress(pixels)).decode()}
        if action == 'app-screenshot-request-tree':
            tree = super().run(action, *args, timeout=timeout)
            if self.mapped:
                tree['nodes'].append({'name': 'Record Screen', 'checked': self.cast})
            if self.recording:
                tree['nodes'].append({'name': 'Stop Screencast', 'extents': list(self.STOP)})
            return tree
        return super().run(action, *args, timeout=timeout)


class CaptureScreencast(unittest.TestCase):
    """V-CAPTURE-SCREENCAST: the shell's Record Screen UI on a two-colour
    window, including its guest WebM helper and the Stop Screencast button."""

    def play(self, fault=None):
        clock = Clock()
        guest = ScreencastGuest(fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_capture_screencast()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/capture-screencast.json').read_text())
        return failures, evidence, guest

    def test_recorded_area_matches_both_window_halves(self):
        failures, evidence, guest = self.play()
        self.assertEqual(failures, [])
        self.assertEqual(evidence['cleanup'], [])
        self.assertEqual(evidence['size'], [340, 160])
        self.assertEqual(evidence['recording']['frames'], 2)
        self.assertFalse(guest.recording)
        self.assertEqual(guest.screencasts, {'Screencast From old.webm'})
        self.assertEqual(guest.windows, {})
        self.assertFalse(guest.mapped)

    def test_broken_recordings_fail_and_clean_up(self):
        for fault, message in (
                ('no frames', 'frames'),
                ('bad pixels', 'the picture has'),
                ('wrong size', 'selected area')):
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                self.assertTrue(failures)
                self.assertIn(message, '; '.join(failures))
                self.assertIn('capture-screencast-failure.png', guest.frames)
                self.assertEqual(guest.screencasts, {'Screencast From old.webm'})
                self.assertFalse(guest.recording)
                self.assertEqual(guest.windows, {})

    def test_leftover_webm_files_are_removed(self):
        failures, evidence, guest = self.play('leftover recording')
        self.assertIn('2 WebM', '; '.join(failures))
        self.assertIn('capture-screencast-failure.png', guest.frames)
        self.assertEqual(guest.screencasts, {'Screencast From old.webm'})
        self.assertFalse(guest.recording)
        self.assertEqual(guest.windows, {})


class ColorPickGuest(ScreenshotGuest):
    """The portal's PickColor request and the shell's color picker: a click
    gives the screen's color there, Escape and a lock cancel."""

    def __init__(self, fault=None):
        super().__init__(fault)
        self.left, self.asked = [], 0

    def pointer_event(self, events):
        for event in events:
            data = event['data']
            if event['type'] == 'abs':
                super().pointer_event([event])
            elif data['down'] and self.mapped:
                self.mapped = False
                x, y = self.pointer
                if self.fault == 'wrong color':
                    x, y = 5, 5
                if self.fault == 'leftover picture':
                    self.left = ['output-0.png']
                self.pick(0, [channel / 255 for channel in self.screen(x, y)])

    def pick(self, code, color=None):
        if self.waiting in self.clients:
            self.clients[self.waiting].update(response=code, color=color)
        self.waiting = None

    def screen(self, x, y):
        if self.fault == 'alike points':
            return (40, 40, 40)
        return super().screen(x, y)

    def keys(self, *codes):
        if self.mapped and codes == ('esc',) and self.fault != 'ignores escape':
            self.mapped = False
            if self.fault == 'color after escape':
                self.pick(0, [0, 0, 0])
            else:
                self.pick(2 if self.fault == 'escape answers 2' else 1)

    def run(self, action, *args, timeout=60):
        if action == 'app-screenshot-request-pick':
            self.asked += 1
            self.clients[args[0]] = {'handle': '/request', 'response': None, 'color': None, 'error': None}
            self.waiting = args[0]
            if self.locked:
                self.mapped = self.fault == 'picker over the lock screen'
                self.pick(0, [1, 1, 1]) if self.fault == 'color while locked' else self.pick(2)
            elif self.fault == 'never maps':
                pass
            else:
                self.mapped = True
                if self.fault == 'early answer':
                    self.pick(0, [1, 0, 1])
            return dict(self.clients[args[0]])
        if action == 'app-screenshot-request-outputs':
            return {'names': list(self.left)}
        if action == 'lock-session':
            self.locked = self.fault != 'never locks'
            if self.locked and self.fault != 'picker survives lock':
                self.mapped = False
                self.pick(0, [1, 1, 1]) if self.fault == 'color after lock' else self.pick(1)
            return {}
        return super().run(action, *args, timeout=timeout)


class CapturePickColor(unittest.TestCase):
    """V-CAPTURE-PICK-COLOR: the portal's color picker on the image."""
    SOURCE = CaptureScreenshot.SOURCE

    def play(self, fault=None):
        clock = Clock()
        guest = ColorPickGuest(fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_capture_pick_color()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/capture-pick-color.json').read_text())
        return failures, evidence, guest

    def test_a_click_picks_the_color_under_it(self):
        failures, evidence, guest = self.play()
        self.assertEqual(failures, [])
        self.assertEqual([(row['case'], row['result']) for row in evidence['cases']],
                         [(case, 'passed') for case in app.PICK_COLOR_CASES])
        self.assertEqual([pick['screen'] for pick in evidence['pick']['picks']], [[255, 0, 255], [0, 255, 0]])
        self.assertEqual(guest.asked, 5)
        self.assertEqual((guest.clients, guest.locked, guest.mapped, guest.windows), ({}, False, False, {}))

    def test_each_broken_contract_fails_its_case_and_leaves_nothing_behind(self):
        for fault, case, message in (
                ('never maps', 'pick', 'never mapped'),
                ('early answer', 'pick', 'before'),
                ('wrong color', 'pick', 'but the screen has'),
                ('alike points', 'pick', 'look alike'),
                ('leftover picture', 'pick', 'left behind'),
                ('escape answers 2', 'escape', 'answered 2'),
                ('color after escape', 'escape', 'returned the color'),
                ('never locks', 'lock-closes', 'never locked'),
                ('picker survives lock', 'lock-closes', 'left the color picker open'),
                ('color after lock', 'lock-closes', 'returned the color'),
                ('picker over the lock screen', 'locked', 'showed the color picker'),
                ('color while locked', 'locked', 'returned the color')):
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                rows = {row['case']: row for row in evidence['cases']}
                self.assertEqual(rows[case]['result'], 'failed', rows)
                self.assertIn(message, rows[case]['reason'])
                self.assertIn(f'{case}: failed', '; '.join(failures))
                self.assertIn(f'capture-pick-color-{case}-failure.png', guest.frames)
                self.assertEqual((guest.clients, guest.locked, guest.windows), ({}, False, {}))

    def test_a_picker_that_ignores_escape_is_reported_by_the_cleanup(self):
        failures, _, _ = self.play('ignores escape')
        self.assertIn('cleanup: the screenshot UI never closed on Escape', '; '.join(failures))

    # The guest's side.
    def test_only_the_pictures_left_in_the_users_runtime_directory_are_listed(self):
        probe = CaptureLock.probe(self)
        with tempfile.TemporaryDirectory() as directory:
            probe['screenshot_outputs_dir'] = lambda: Path(directory) / 'tuna-screenshot-outputs'
            self.assertEqual(probe['screenshot_request']('outputs'), {'names': []})
            (Path(directory) / 'tuna-screenshot-outputs').mkdir()
            (Path(directory) / 'tuna-screenshot-outputs/output-0.png').write_bytes(b'png')
            self.assertEqual(probe['screenshot_request']('outputs'), {'names': ['output-0.png']})


class RemoteLock(unittest.TestCase):
    """V-REMOTE-LOCK: locking ends a RemoteDesktop grant that was already given."""
    SOURCE = CaptureLock.SOURCE

    def play(self, fault=None):
        clock = Clock()
        guest = RemoteGuest(clock, fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_remote_lock()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/remote-lock.json').read_text())
        return failures, evidence, guest

    def test_a_lock_ends_the_grant_for_good(self):
        failures, evidence, guest = self.play()
        self.assertEqual(failures, [])
        self.assertEqual([(row['case'], row['result']) for row in evidence['cases']],
                         [(case, 'passed') for case in app.REMOTE_CASES])
        self.assertEqual(evidence['granted']['identity']['provider']['exe'], '/usr/bin/tuna-compositor')
        self.assertIn('closed_after', evidence['lock-revokes'])
        self.assertIn('eis_disconnected_after', evidence['lock-revokes'])
        self.assertEqual(evidence['asks-again']['answer']['response'], 1)
        # The Notify* caller, then the EIS caller beside it, then, with both
        # ended, the one that asks again.
        self.assertEqual(guest.open_at_request, [[], ['notify'], []])
        self.assertEqual((guest.clients, guest.open, guest.asking, guest.locked), ({}, [], None, False))

    def test_closed_is_timed_by_the_later_of_the_two_sessions(self):
        for late in ('notify', 'eis'):
            with self.subTest(late):
                failures, evidence, _ = self.play(f'{late}: late Closed')
                self.assertEqual(failures, [])
                self.assertGreaterEqual(evidence['lock-revokes']['closed_after'], 5)

    def test_each_broken_contract_fails_its_case_and_leaves_nothing_behind(self):
        for fault, case, message in (
                ('unpackaged', 'granted', 'the provider is not the installed'),
                ('switch stuck', 'granted', 'never switched on'),
                ('keyboard only', 'granted', 'devices 1'),
                ('no eis', 'granted', 'EIS devices never resumed'),
                ('no delivery', 'granted', 'did not reach the window'),
                ('eis: not delivered', 'granted', 'did not reach the window'),
                ('notify: not delivered', 'granted', 'did not reach the window'),
                ('notify: keyboard only', 'granted', 'devices 1'),
                ('eis: keyboard only', 'granted', 'devices 1'),
                ('notify: never ready', 'granted', 'the Notify caller never got ready'),
                ('notify: closed early', 'granted', 'already ended'),
                ('eis: closed early', 'granted', 'already ended'),
                ('eis: disconnected early', 'granted', 'already ended'),
                ('notify: no Closed', 'lock-revokes', 'no portal Closed 15 s'),
                ('eis: no Closed', 'lock-revokes', 'no portal Closed 15 s'),
                ('never locks', 'lock-revokes', 'never locked'),
                ('nothing revoked', 'lock-revokes', 'no portal Closed or EIS disconnect'),
                ('no Closed', 'lock-revokes', 'no portal Closed 15 s'),
                ('no disconnect', 'lock-revokes', 'no EIS disconnect 15 s'),
                ('locked: notify accepted', 'lock-revokes', 'did not refuse NotifyKeyboardKeycode press'),
                ('locked: pointer accepted', 'lock-revokes', 'did not refuse NotifyPointerButton press'),
                ('locked: portal gone', 'lock-revokes', 'did not refuse'),
                ('locked: no notify answer', 'lock-revokes', 'did not refuse'),
                ('locked: eis sends', 'lock-revokes', 'EIS client still sends'),
                ('locked: socket open', 'lock-revokes', 'EIS socket is still open'),
                ('after: notify accepted', 'stays-revoked', 'did not refuse'),
                ('after: eis sends', 'stays-revoked', 'EIS client still sends'),
                ('after: socket open', 'stays-revoked', 'EIS socket is still open'),
                ('input after unlock', 'stays-revoked', 'reached the window'),
                ('input lost', 'granted', 'never reached the window'),
                ('keyboard lost', 'stays-revoked', 'real key'),
                ('silent grant', 'asks-again', 'without a consent dialog'),
                ('cancel_grants', 'asks-again', 'answered 0')):
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                rows = {row['case']: row for row in evidence['cases']}
                self.assertEqual(rows[case]['result'], 'failed', rows)
                self.assertIn(message, rows[case]['reason'])
                at = app.REMOTE_CASES.index(case)
                self.assertEqual([rows[name]['result'] for name in app.REMOTE_CASES],
                                 ['passed'] * at + ['failed'] + ['unmeasured'] * (3 - at))
                for name in app.REMOTE_CASES[at:]:
                    self.assertIn(f'{name}: ', '; '.join(failures))
                self.assertIn(f'remote-lock-{case}-failure.png', guest.frames)
                self.assertEqual((guest.clients, guest.open, guest.asking, guest.locked), ({}, [], None, False))

    def guest_caller(self, remote):
        """Run a guest RemoteDesktop caller against a stub portal and a
        stand-in EIS client, with one injection before and one after the lock."""
        calls, handlers, dead = [], {}, []
        failure = type('Error', (Exception,), {})
        answers = {'CreateSession': (0, {'session_handle': '/session'}), 'SelectDevices': (0, {}),
                   'Start': (0, {'devices': 3})}

        class Bus:
            def signal_subscribe(self, _sender, _interface, signal_name, target, _arg, _flags, handler, data):
                handlers[signal_name] = (handler, data)

            def call_sync(self, _name, target, interface, method, arguments, *_rest):
                calls.append((method, interface.rsplit('.', 1)[1], arguments))
                if method.startswith('Notify'):
                    # xdg-desktop-portal remote-desktop.c check_notify: a session
                    # that called ConnectToEIS may not call Notify*.
                    if any(call[0] == 'ConnectToEIS' for call in calls):
                        raise failure('Session is not allowed to call Notify')
                    if dead:
                        raise failure('Invalid session')
                return mock.Mock(unpack=lambda: ('/request/' + method,))

            def call_with_unix_fd_list_sync(self, _name, _path, interface, method, *_rest):
                calls.append((method, interface.rsplit('.', 1)[1], None))
                fd = os.open('/dev/null', os.O_RDONLY)
                return mock.Mock(unpack=lambda: (0,)), mock.Mock(get=lambda _index: fd)

        def emit(name, value=None):
            handler, data = handlers[name]
            handler(None, None, '/request/' + calls[-1][0], None, None, mock.Mock(unpack=lambda: value), data)

        def iteration(_block):
            state = json.loads(path.read_text())
            if state['error']:
                handlers['term']()
            elif state['stage'] != 'injecting':
                if calls[-1][0] in answers:
                    emit('Response', answers[calls[-1][0]])
            elif not state['attempts']:
                handlers['inject']()
            elif len(state['attempts']) == 1 and not dead:
                dead.append(True)
                emit('Closed')
                lock.touch()
            elif (state['eis_disconnected_at'] or remote == 'notify' and state['closed_at']) \
                    and len(state['attempts']) == 1:
                handlers['inject']()
            elif len(state['attempts']) == 2:
                handlers['term']()

        glib = mock.Mock(Error=failure, Variant=lambda _signature, value: value)
        glib.MainContext.default.return_value.iteration = iteration
        gio = mock.Mock()
        gio.bus_get_sync.return_value = Bus()
        gio.DBusError.get_remote_error.return_value = app.DBUS_ERROR + 'AccessDenied'
        repository = mock.Mock(Gio=gio, GLib=glib)
        probe = CaptureLock.probe(self)
        with tempfile.TemporaryDirectory() as runtime, \
                mock.patch.dict(sys.modules, {'gi': mock.Mock(repository=repository), 'gi.repository': repository}), \
                mock.patch('signal.alarm'), \
                mock.patch('signal.signal', side_effect=lambda number, handler: handlers.update(
                    {'inject' if number == signal.SIGUSR1 else 'term': handler})):
            lock = Path(runtime) / 'locked'
            client = Path(runtime) / 'eis-client'
            client.write_text(textwrap.dedent(f"""\
                #!{sys.executable}
                import os, select, sys
                print("resumed", flush=True)
                dead = False
                while True:
                    if not dead and os.path.exists({str(lock)!r}):
                        dead = True
                        print("disconnected", flush=True)
                    if select.select([0], [], [], 0.02)[0]:
                        command = os.read(0, 64).decode().strip()
                        if not command:
                            break
                        print({{"inject": "dead" if dead else "sent", "fd": "hangup" if dead else "open"}}[command],
                              flush=True)
                """))
            client.chmod(0o755)
            probe.update(RUNTIME=Path(runtime), REMOTE_CLIENT=str(client))
            path = probe['screencast_path']('0' * 16)
            probe['screencast_worker']('0' * 16, remote=remote)
            return calls, json.loads(path.read_text())

    def test_the_eis_caller_asks_for_keyboard_and_pointer_and_injects_through_eis(self):
        calls, state = self.guest_caller(True)
        self.assertIsNone(state['error'])
        self.assertEqual([call[:2] for call in calls][:4],
                         [('CreateSession', 'RemoteDesktop'), ('SelectDevices', 'RemoteDesktop'),
                          ('Start', 'RemoteDesktop'), ('ConnectToEIS', 'RemoteDesktop')])
        self.assertEqual(calls[1][2][1]['types'], 3)
        self.assertEqual([call for call in calls if call[0].startswith('Notify')], [])
        self.assertEqual(calls[-1][:2], ('Close', 'Session'))
        self.assertEqual((state['response'], state['devices']), (0, 3))
        self.assertEqual(state['attempts'], [{'eis': 'sent', 'fd': 'open'}, {'eis': 'dead', 'fd': 'hangup'}])
        self.assertIsNotNone(state['closed_at'])
        self.assertIsNotNone(state['eis_disconnected_at'])

    def test_the_notify_caller_never_connects_to_eis(self):
        calls, state = self.guest_caller('notify')
        self.assertIsNone(state['error'])
        self.assertNotIn('ConnectToEIS', [call[0] for call in calls])
        self.assertEqual(calls[1][2][1]['types'], 3)
        notify = [(call[0], call[2][-2:]) for call in calls if call[0].startswith('Notify')]
        self.assertEqual(notify[:4], [('NotifyKeyboardKeycode', (30, 1)), ('NotifyKeyboardKeycode', (30, 0)),
                                      ('NotifyPointerButton', (0x110, 1)), ('NotifyPointerButton', (0x110, 0))])
        self.assertEqual(calls[-1][:2], ('Close', 'Session'))
        self.assertEqual(state['attempts'], [
            {'notify': dict.fromkeys(app.NOTIFY_CALLS)},
            {'notify': dict.fromkeys(app.NOTIFY_CALLS, app.DBUS_ERROR + 'AccessDenied')}])
        self.assertIsNotNone(state['closed_at'])


class KeysymGuest(RemoteGuest):
    """RemoteGuest for one keyboard-only caller that sends keysyms: the window
    records each key it is given with the modifiers held."""
    SENT = [[0x61, 0], [0xffe1, 0], [0x21, 1]]

    def __init__(self, clock, fault=None):
        super().__init__(clock, fault)
        self.received, self.closed = [], False

    def reply(self, response):
        value = self.clients[self.asking]
        value.update(response=response, devices=3 if self.fault == 'pointer too' else 1, stage='injecting')
        self.asking = None

    def keys(self, *codes):
        if self.asking:
            return super().keys(*codes)
        assert codes == ('c',) and self.focused_window, codes
        if self.fault == 'keyboard lost' and self.closed:
            return
        self.typed.append(46)
        stuck = self.fault == 'shift stuck' and not self.closed
        self.received.append([0x43, 1] if stuck else [0x63, 0])

    def run(self, action, *args, timeout=60):
        if action == 'app-screencast-keysym':
            super().run('app-screencast-remote', *args)
            self.clients[args[0]]['route'] = 'keysym'
            return {}
        if action == 'app-screencast-state':
            return copy.deepcopy(self.clients[args[0]])
        if action == 'app-screencast-inject':
            value = self.clients[args[0]]
            refused = dict.fromkeys(app.KEYSYM_CALLS)
            if self.closed:
                error = app.DBUS_ERROR + 'ServiceUnknown' if self.fault == 'portal gone' else \
                    app.DBUS_ERROR + 'AccessDenied'
                if self.fault != 'accepted after close':
                    refused = dict.fromkeys(app.KEYSYM_CALLS, error)
                if self.fault == 'delivered after close':
                    self.typed.append(30)
            else:
                if self.fault == 'call refused':
                    refused = dict.fromkeys(app.KEYSYM_CALLS, app.DBUS_ERROR + 'AccessDenied')
                sent = {'no delivery': [], 'no shift': [[0x61, 0], [0x31, 0]]}.get(self.fault, self.SENT)
                self.received += copy.deepcopy(sent)
                self.typed += [30] * len(sent)
            attempt = {'keysym': refused}
            value['attempts'].append(attempt)
            return attempt
        if action == 'app-screencast-close-session':
            self.closed = True
            return {}
        if action == 'app-scale-state':
            return {'client': {'clicks': self.clicks, 'keys': list(self.typed),
                               'typed': copy.deepcopy(self.received)}}
        return super().run(action, *args, timeout=timeout)


class RemoteKeysym(unittest.TestCase):
    """V-REMOTE-KEYSYM: a consented keyboard grant types by keysym."""
    SOURCE = CaptureLock.SOURCE

    def play(self, fault=None):
        clock = Clock()
        guest = KeysymGuest(clock, fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_remote_keysym()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/remote-keysym.json').read_text())
        return failures, evidence, guest

    def test_the_window_receives_the_characters_and_nothing_after_close(self):
        failures, evidence, guest = self.play()
        self.assertEqual(failures, [])
        self.assertEqual([(row['case'], row['result']) for row in evidence['cases']],
                         [(case, 'passed') for case in app.KEYSYM_CASES])
        self.assertEqual(evidence['types']['typed'], [[0x61, 0], [0x21, 1]])
        self.assertEqual((guest.clients, guest.asking), ({}, None))

    def test_each_broken_contract_fails_its_case_and_leaves_nothing_behind(self):
        for fault, case, message in (
                ('unpackaged', 'granted', 'the provider is not the installed'),
                ('switch stuck', 'granted', 'never switched on'),
                ('pointer too', 'granted', 'devices 3'),
                ('call refused', 'types', 'the portal refused'),
                ('no delivery', 'types', 'the window received'),
                ('no shift', 'types', 'the window received'),
                ('shift stuck', 'types', 'held'),
                ('accepted after close', 'closed-refuses', 'did not refuse NotifyKeyboardKeysym'),
                ('portal gone', 'closed-refuses', 'did not refuse'),
                ('delivered after close', 'closed-refuses', 'reached the window'),
                ('keyboard lost', 'closed-refuses', 'real key')):
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                rows = {row['case']: row for row in evidence['cases']}
                self.assertEqual(rows[case]['result'], 'failed', rows)
                self.assertIn(message, rows[case]['reason'])
                at = app.KEYSYM_CASES.index(case)
                self.assertEqual([rows[name]['result'] for name in app.KEYSYM_CASES],
                                 ['passed'] * at + ['failed'] + ['unmeasured'] * (2 - at))
                self.assertTrue(failures)
                self.assertIn(f'remote-keysym-{case}-failure.png', guest.frames)
                self.assertEqual((guest.clients, guest.asking), ({}, None))

    def test_the_caller_asks_for_a_keyboard_and_is_refused_after_closing(self):
        calls, handlers = [], {}
        failure = type('Error', (Exception,), {})
        answers = {'CreateSession': (0, {'session_handle': '/session'}), 'SelectDevices': (0, {}),
                   'Start': (0, {'devices': 1})}

        class Bus:
            def signal_subscribe(self, _sender, _interface, signal_name, *args):
                handlers[signal_name] = args[-2]

            def call_sync(self, _name, target, interface, method, arguments, *_rest):
                calls.append((method, interface.rsplit('.', 1)[1], arguments))
                if method.startswith('Notify') and any(call[:2] == ('Close', 'Session') for call in calls):
                    raise failure('Invalid session')
                return mock.Mock(unpack=lambda: ('/request/' + method,))

        def iteration(_block):
            state = json.loads(path.read_text())
            if state['error']:
                handlers['term']()
            elif state['stage'] != 'injecting':
                if calls[-1][0] in answers:
                    handlers['Response'](None, None, '/request/' + calls[-1][0], None, None,
                                         mock.Mock(unpack=lambda: answers[calls[-1][0]]), None)
            elif not state['attempts']:
                handlers['usr1']()
            elif not state.get('session_closed'):
                handlers['usr2']()
            elif len(state['attempts']) == 1:
                handlers['usr1']()
            else:
                handlers['term']()

        glib = mock.Mock(Error=failure, Variant=lambda _signature, value: value)
        glib.MainContext.default.return_value.iteration = iteration
        gio = mock.Mock()
        gio.bus_get_sync.return_value = Bus()
        gio.DBusError.get_remote_error.return_value = app.DBUS_ERROR + 'AccessDenied'
        repository = mock.Mock(Gio=gio, GLib=glib)
        names = {signal.SIGUSR1: 'usr1', signal.SIGUSR2: 'usr2', signal.SIGTERM: 'term'}
        probe = CaptureLock.probe(self)
        with tempfile.TemporaryDirectory() as runtime, \
                mock.patch.dict(sys.modules, {'gi': mock.Mock(repository=repository), 'gi.repository': repository}), \
                mock.patch('signal.alarm'), \
                mock.patch('signal.signal',
                           side_effect=lambda number, handler: handlers.update({names[number]: handler})):
            probe.update(RUNTIME=Path(runtime))
            path = probe['screencast_path']('0' * 16)
            probe['screencast_worker']('0' * 16, remote='keysym')
            state = json.loads(path.read_text())
        self.assertIsNone(state['error'])
        self.assertEqual(calls[1][2][1]['types'], 1)
        self.assertNotIn('ConnectToEIS', [call[0] for call in calls])
        notify = [(call[0], call[2][-2:]) for call in calls if call[0].startswith('Notify')]
        self.assertEqual(notify[:4], [('NotifyKeyboardKeysym', (keysym, pressed))
                                      for keysym in (0x61, 0x21) for pressed in (1, 0)])
        self.assertEqual(state['attempts'], [
            {'keysym': dict.fromkeys(app.KEYSYM_CALLS)},
            {'keysym': dict.fromkeys(app.KEYSYM_CALLS, app.DBUS_ERROR + 'AccessDenied')}])

    def test_the_test_window_records_each_key_with_its_modifiers(self):
        gtk, gio, glib, gdk = mock.Mock(), mock.Mock(), mock.Mock(), mock.Mock()
        controller = gtk.EventControllerKey.return_value
        application = gtk.Application.return_value

        def run(_argv):
            application.connect.call_args.args[1](application)
            on_key = controller.connect.call_args.args[1]
            on_key(controller, 0x61, 38, 0)
            on_key(controller, 0x21, 10, 1 | 1 << 4)  # Num Lock's bit is left out
        application.run.side_effect = run
        repository = mock.Mock(Gtk=gtk, Gio=gio, GLib=glib, Gdk=gdk)
        probe = CaptureLock.probe(self)
        with tempfile.TemporaryDirectory() as runtime, \
                mock.patch.dict(sys.modules, {'gi': mock.Mock(repository=repository), 'gi.repository': repository}), \
                mock.patch('signal.alarm'):
            probe.update(RUNTIME=Path(runtime))
            probe['scale_client_worker']('wayland', '0' * 16)
            state = json.loads(probe['scale_client_path']('wayland', '0' * 16).read_text())
        self.assertEqual(state['typed'], [[0x61, 0], [0x21, 1]])
        self.assertEqual(state['keys'], [30, 2])


class TouchGuest(RemoteGuest):
    """RemoteGuest for one touchscreen caller with a monitor: the dialog also
    has the monitor button, and the window records each touch event."""
    def __init__(self, clock, fault=None):
        super().__init__(clock, fault)
        self.touches, self.closed_at, self.injections, self.target = [], None, 0, None
        self.clock, self.seat_touch = clock, False

    def touch_seat(self):
        # The first NotifyTouchDown makes the seat's touchscreen; it goes
        # TOUCH_RETIRE_GRACE (windows.rs, 1 s) after the last grant ends.
        retired = self.closed_at is not None and self.clock.monotonic() - self.closed_at >= 1
        return self.seat_touch and not retired

    def nodes(self):
        if not self.asking:
            return []
        return super().nodes() + [{'role': 'toggle button', 'name': 'Virtual-1', 'depth': 6, 'checked': True,
                                   'focused': self.focus == 'Virtual-1'}]

    def keys(self, *codes):
        if self.asking and codes == ('tab',):
            stops = ['Cancel', *(['Share'] if self.allowed else []), 'row', 'Virtual-1']
            self.focus = stops[(stops.index(self.focus) + 1) % len(stops)] if self.focus in stops else stops[0]
            return
        super().keys(*codes)

    def click(self, x, y):
        if self.closed_at is not None and self.fault == 'window lost':
            return
        super().click(x, y)

    def reply(self, response):
        value = self.clients[self.asking]
        streams = [] if self.fault == 'no stream' else [[44, {'position': [0, 0], 'size': [1280, 800]}]]
        value.update(response=response, devices=5 if self.fault == 'keyboard too' else 4, streams=streams,
                     stage='injecting')
        self.asking = None

    def deliver(self):
        x, y = self.target[0] - 100, self.target[1] - 100
        events = [['begin', x, y], ['update', x + 40, y + 40], ['end', x + 40, y + 40]]
        if self.fault == 'no delivery' or (self.fault == 'priming lost' and self.injections == 1):
            return []
        if self.fault == 'wrong place':
            return [[kind, a + 30, b] for kind, a, b in events]
        if self.fault == 'contact held':
            return events[:2]
        if self.fault == 'no motion':
            return [events[0], events[2]]
        return events

    def run(self, action, *args, timeout=60):
        if action == 'app-screencast-touch':
            super().run('app-screencast-remote', args[0])
            self.clients[args[0]]['route'] = 'touch'
            self.target = [int(value) for value in args[1:]]
            return {}
        if action == 'app-screencast-state':
            return copy.deepcopy(self.clients[args[0]])
        if action == 'app-screencast-inject':
            value = self.clients[args[0]]
            refused = dict.fromkeys(app.TOUCH_CALLS)
            if self.closed_at is not None:
                if self.fault != 'accepted after close':
                    refused = dict.fromkeys(app.TOUCH_CALLS, app.DBUS_ERROR + 'AccessDenied')
                if self.fault == 'delivered after close':
                    self.touches.append(['begin', 90, 60])
            else:
                self.injections += 1
                if self.fault == 'call refused':
                    refused = dict.fromkeys(app.TOUCH_CALLS, app.DBUS_ERROR + 'AccessDenied')
                else:
                    self.seat_touch = self.fault != 'no touchscreen'
                    self.touches += self.deliver()
            attempt = {'touch': refused}
            value['attempts'].append(attempt)
            return attempt
        if action == 'app-screencast-close-session':
            self.closed_at = self.clock.monotonic()
            if self.fault == 'lifted by close':
                self.touches.append(['cancel', None, None])
            return {}
        if action == 'app-scale-state':
            return {'client': {'clicks': self.clicks, 'keys': list(self.typed),
                               'touches': copy.deepcopy(self.touches),
                               'touch_seat': self.touch_seat()}}
        return super().run(action, *args, timeout=timeout)


class RemoteTouch(unittest.TestCase):
    """V-REMOTE-TOUCH: a consented touchscreen grant touches a window."""
    SOURCE = CaptureLock.SOURCE

    def play(self, fault=None):
        clock = Clock()
        guest = TouchGuest(clock, fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_remote_touch()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/remote-touch.json').read_text())
        return failures, evidence, guest

    def test_the_window_is_touched_where_asked_and_nothing_after_close(self):
        for fault in (None, 'priming lost'):  # a lost priming contact is not judged
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                self.assertEqual(failures, [])
                self.assertEqual([(row['case'], row['result']) for row in evidence['cases']],
                                 [(case, 'passed') for case in app.TOUCH_CASES])
                self.assertEqual(evidence['touches']['received'],
                                 [['begin', 90, 60], ['update', 130, 100], ['end', 130, 100]])
                self.assertFalse(guest.touch_seat())  # retired during the watch
                self.assertEqual((guest.clients, guest.asking), ({}, None))

    def test_each_broken_contract_fails_its_case_and_leaves_nothing_behind(self):
        for fault, case, message in (
                ('unpackaged', 'granted', 'the provider is not the installed'),
                ('switch stuck', 'granted', 'never switched on'),
                ('keyboard too', 'granted', 'devices 5'),
                ('no stream', 'granted', '0 streams'),
                ('call refused', 'touches', 'the portal refused'),
                ('no touchscreen', 'touches', 'never had a touchscreen'),
                ('no delivery', 'touches', 'the window received'),
                ('wrong place', 'touches', 'the window received'),
                ('no motion', 'touches', 'the window received'),
                ('contact held', 'touches', 'the window received'),
                ('lifted by close', 'closed-refuses', 'reached the window'),
                ('accepted after close', 'closed-refuses', 'did not refuse NotifyTouchDown'),
                ('delivered after close', 'closed-refuses', 'reached the window'),
                ('window lost', 'closed-refuses', 'real input never reached')):
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                rows = {row['case']: row for row in evidence['cases']}
                self.assertEqual(rows[case]['result'], 'failed', rows)
                self.assertIn(message, rows[case]['reason'])
                at = app.TOUCH_CASES.index(case)
                self.assertEqual([rows[name]['result'] for name in app.TOUCH_CASES],
                                 ['passed'] * at + ['failed'] + ['unmeasured'] * (2 - at))
                self.assertTrue(failures)
                self.assertIn(f'remote-touch-{case}-failure.png', guest.frames)
                self.assertEqual((guest.clients, guest.asking), ({}, None))

    def test_the_caller_asks_for_a_touchscreen_and_a_monitor_and_is_refused_after_closing(self):
        calls, handlers = [], {}
        failure = type('Error', (Exception,), {})
        answers = {'CreateSession': (0, {'session_handle': '/session'}), 'SelectDevices': (0, {}),
                   'SelectSources': (0, {}),
                   'Start': (0, {'devices': 4, 'streams': [(44, {'position': (100, 50), 'size': (1280, 800)})]})}

        class Bus:
            def signal_subscribe(self, _sender, _interface, signal_name, *args):
                handlers[signal_name] = args[-2]

            def call_sync(self, _name, target, interface, method, arguments, *_rest):
                calls.append((method, interface.rsplit('.', 1)[1], arguments))
                if method.startswith('Notify') and any(call[:2] == ('Close', 'Session') for call in calls):
                    raise failure('Invalid session')
                return mock.Mock(unpack=lambda: ('/request/' + method,))

        def iteration(_block):
            state = json.loads(path.read_text())
            if state['error']:
                handlers['term']()
            elif state['stage'] != 'injecting':
                if calls[-1][0] in answers:
                    handlers['Response'](None, None, '/request/' + calls[-1][0], None, None,
                                         mock.Mock(unpack=lambda: answers[calls[-1][0]]), None)
            elif not state['attempts']:
                handlers['usr1']()
            elif not state.get('session_closed'):
                handlers['usr2']()
            elif len(state['attempts']) == 1:
                handlers['usr1']()
            else:
                handlers['term']()

        glib = mock.Mock(Error=failure, Variant=lambda _signature, value: value)
        glib.MainContext.default.return_value.iteration = iteration
        gio = mock.Mock()
        gio.bus_get_sync.return_value = Bus()
        gio.DBusError.get_remote_error.return_value = app.DBUS_ERROR + 'AccessDenied'
        repository = mock.Mock(Gio=gio, GLib=glib)
        names = {signal.SIGUSR1: 'usr1', signal.SIGUSR2: 'usr2', signal.SIGTERM: 'term'}
        probe = CaptureLock.probe(self)
        with tempfile.TemporaryDirectory() as runtime, \
                mock.patch.dict(sys.modules, {'gi': mock.Mock(repository=repository), 'gi.repository': repository}), \
                mock.patch('signal.alarm'), \
                mock.patch('signal.signal',
                           side_effect=lambda number, handler: handlers.update({names[number]: handler})):
            probe.update(RUNTIME=Path(runtime))
            path = probe['screencast_path']('0' * 16)
            probe['screencast_worker']('0' * 16, remote='touch', target=(460, 356))
            state = json.loads(path.read_text())
        self.assertIsNone(state['error'])
        self.assertEqual([call[:2] for call in calls][:4],
                         [('CreateSession', 'RemoteDesktop'), ('SelectDevices', 'RemoteDesktop'),
                          ('SelectSources', 'ScreenCast'), ('Start', 'RemoteDesktop')])
        self.assertEqual(calls[1][2][1]['types'], 4)
        self.assertEqual(calls[2][2][1]['types'], 1)
        notify = [(call[0], call[2][2:]) for call in calls if call[0].startswith('Notify')]
        # Relative to the stream at (100, 50): stream node 44, slot 0.
        self.assertEqual(notify[:3], [('NotifyTouchDown', (44, 0, 360.0, 306.0)),
                                      ('NotifyTouchMotion', (44, 0, 400.0, 346.0)),
                                      ('NotifyTouchUp', (0,))])
        self.assertEqual(state['attempts'], [
            {'touch': dict.fromkeys(app.TOUCH_CALLS)},
            {'touch': dict.fromkeys(app.TOUCH_CALLS, app.DBUS_ERROR + 'AccessDenied')}])

    def test_the_test_window_records_each_touch_and_the_touchscreen(self):
        gtk, gio, glib, gdk = mock.Mock(), mock.Mock(), mock.Mock(), mock.Mock()
        gdk.EventType.TOUCH_BEGIN, gdk.EventType.TOUCH_UPDATE = 'b', 'u'
        gdk.EventType.TOUCH_END, gdk.EventType.TOUCH_CANCEL = 'e', 'c'
        gdk.SeatCapabilities.TOUCH = 4
        controller = gtk.EventControllerLegacy.return_value
        application = gtk.Application.return_value
        window = gtk.ApplicationWindow.return_value
        window.get_surface.return_value = None
        window.get_display.return_value.get_default_seat.return_value.get_capabilities.return_value = 4
        window.get_mapped.return_value = window.is_active.return_value = True
        window.get_width.return_value, window.get_height.return_value = 360, 240

        def run(_argv):
            application.connect.call_args.args[1](application)
            on_event = controller.connect.call_args.args[1]
            for kind, position in (('b', (True, 90.0, 60.0)), ('c', (False, 0.0, 0.0)), ('other', (True, 1, 1))):
                event = controller.get_current_event.return_value
                event.get_event_type.return_value = kind
                event.get_position.return_value = position
                self.assertFalse(on_event(controller, None))
            glib.timeout_add.call_args.args[1]()
        application.run.side_effect = run
        repository = mock.Mock(Gtk=gtk, Gio=gio, GLib=glib, Gdk=gdk)
        probe = CaptureLock.probe(self)
        with tempfile.TemporaryDirectory() as runtime, \
                mock.patch.dict(sys.modules, {'gi': mock.Mock(repository=repository), 'gi.repository': repository}), \
                mock.patch('signal.alarm'):
            probe.update(RUNTIME=Path(runtime))
            probe['scale_client_worker']('wayland', '0' * 16)
            state = json.loads(probe['scale_client_path']('wayland', '0' * 16).read_text())
        self.assertEqual(state['touches'], [['begin', 90.0, 60.0], ['cancel', None, None]])
        self.assertTrue(state['touch_seat'])


class ClipboardGuest(RemoteGuest):
    """RemoteGuest for one clipboard caller and a GTK 4 window that copies and
    pastes on real `c` and `v`: the session's selection is what the window
    pastes until the window copies, and nothing once the session is closed."""
    def __init__(self, clock, fault=None):
        super().__init__(clock, fault)
        self.copied, self.pasted, self.presses, self.closed = None, [], 0, False
        self.remote_owns, self.key, self.window_up = False, None, False

    @property
    def remote_text(self):
        return app.CLIPBOARD_TEXT.format(self.consumer)

    def reply(self, response):
        value = self.clients[self.asking]
        value.update(response=response, stage='injecting', clipboard_enabled=self.fault != 'no clipboard',
                     devices=3 if self.fault == 'pointer too' else 1)
        self.asking = None

    def keys(self, *codes):
        if self.asking:
            return super().keys(*codes)
        code, = codes
        assert self.focused_window and not self.locked, code
        value = self.clients[self.consumer]
        self.presses += 1
        if code == 'c':
            self.copied = f'tuna-vm wayland {self.key} {self.presses}'
            self.remote_owns = False
            if self.fault != 'no owner change' and not self.closed:
                value['owners'].append({'mime_types': [app.CLIPBOARD_MIME, 'text/plain'],
                                        'session_is_owner': self.fault == 'session owns'})
        elif self.remote_owns and (not self.closed or self.fault == 'replaced after close'):
            if self.fault == 'no transfer':
                return
            value['transfers'].append({'mime': app.CLIPBOARD_MIME, 'serial': 7})
            value['served'].append({'serial': 7, 'mime': app.CLIPBOARD_MIME, 'ok': self.fault != 'write failed',
                                    'error': 'broken pipe' if self.fault == 'write failed' else None})
            self.pasted.append('other' if self.fault == 'wrong text' else self.remote_text)
        else:
            if self.fault == 'transfer after close' and self.closed:
                value['transfers'].append({'mime': app.CLIPBOARD_MIME, 'serial': 8})
            self.pasted.append(self.copied)

    def probe(self):
        error = app.DBUS_ERROR + ('ServiceUnknown' if self.fault == 'portal gone' else 'AccessDenied')
        answers = dict.fromkeys(app.CLIPBOARD_CALLS, error)
        if self.fault == 'accepted after close':
            answers['SelectionWrite'] = None
        if self.fault == 'replaced after close':
            answers['SetSelection'] = None
            self.remote_owns = True
        return {'probe': answers}

    def run(self, action, *args, timeout=60):
        value = self.clients.get(args[0]) if args else None
        if action == 'app-x11-app-start':
            self.key, self.window_up = args[1], True
            return {'window': {'id': 7, 'rect': [100, 100, 360, 240]}}
        if action == 'app-x11-app-state':
            return {'client': {'copied': self.copied, 'pasted': list(self.pasted)},
                    'window': {'id': 7, 'rect': [100, 100, 360, 240]},
                    'scene': {'focused': 7 if self.focused_window and not self.asking else 1}}
        if action == 'app-x11-app-stop':
            self.window_up = False
            return {}
        if action == 'app-screencast-clipboard':
            super().run('app-screencast-remote', *args)
            value = self.clients[args[0]]
            value.update(route='clipboard', owners=[], transfers=[], served=[], session_closed=False)
            return {}
        if action == 'app-screencast-state':
            return copy.deepcopy(value)
        if action == 'app-screencast-inject':  # SetSelection
            refused = None if self.fault != 'offer refused' else app.DBUS_ERROR + 'AccessDenied'
            self.remote_owns = refused is None
            if self.remote_owns:
                value['owners'].append({'mime_types': [app.CLIPBOARD_MIME], 'session_is_owner': True})
            return {'offer': {'SetSelection': refused}}
        if action == 'app-screencast-read':
            text = self.copied[:-1] if self.fault == 'truncated read' else self.copied
            if self.fault == 'read refused':
                return {'read': {'SelectionRead': app.DBUS_ERROR + 'AccessDenied', 'text': None}}
            return {'read': {'SelectionRead': None, 'text': text}}
        if action == 'app-screencast-probe':
            return self.probe()
        if action == 'app-screencast-close-session':
            self.closed = True
            return {}
        return super().run(action, *args, timeout=timeout)


class RemoteClipboard(unittest.TestCase):
    """V-REMOTE-CLIPBOARD: a consented session's clipboard moves text both ways."""
    SOURCE = CaptureLock.SOURCE

    def play(self, fault=None):
        clock = Clock()
        guest = ClipboardGuest(clock, fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_remote_clipboard()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/remote-clipboard.json').read_text())
        return failures, evidence, guest

    def test_text_moves_both_ways_and_a_closed_session_changes_nothing(self):
        failures, evidence, guest = self.play()
        self.assertEqual(failures, [])
        self.assertEqual([(row['case'], row['result']) for row in evidence['cases']],
                         [(case, 'passed') for case in app.CLIPBOARD_CASES])
        self.assertEqual(evidence['remote-to-local']['pasted'], [guest.remote_text])
        self.assertEqual(evidence['local-to-remote']['attempt']['text'], evidence['local-to-remote']['copied'])
        self.assertEqual(evidence['local-to-remote']['owner']['session_is_owner'], False)
        self.assertEqual(evidence['closed-refuses']['pasted'], [guest.copied])
        self.assertEqual(evidence['cleanup'], [])
        self.assertEqual((guest.clients, guest.asking, guest.window_up), ({}, None, False))

    def test_each_broken_contract_fails_its_case_and_leaves_nothing_behind(self):
        for fault, case, message in (
                ('unpackaged', 'granted', 'the provider is not the installed'),
                ('switch stuck', 'granted', 'never switched on'),
                ('no clipboard', 'granted', 'clipboard_enabled False'),
                ('pointer too', 'granted', 'devices 3'),
                ('offer refused', 'remote-to-local', 'the portal refused SetSelection'),
                ('no transfer', 'remote-to-local', 'never finished'),
                ('wrong text', 'remote-to-local', 'the window pasted'),
                ('write failed', 'remote-to-local', 'SelectionWriteDone ended as'),
                ('no owner change', 'local-to-remote', 'SelectionOwnerChanged'),
                ('session owns', 'local-to-remote', 'another owner'),
                ('read refused', 'local-to-remote', 'SelectionRead returned'),
                ('truncated read', 'local-to-remote', 'SelectionRead returned'),
                ('accepted after close', 'closed-refuses', 'did not refuse SelectionWrite'),
                ('portal gone', 'closed-refuses', 'did not refuse'),
                ('replaced after close', 'closed-refuses', 'did not refuse SetSelection'),
                ('transfer after close', 'closed-refuses', 'asked a closed session')):
            with self.subTest(fault):
                failures, evidence, guest = self.play(fault)
                rows = {row['case']: row for row in evidence['cases']}
                self.assertEqual(rows[case]['result'], 'failed', rows)
                self.assertIn(message, rows[case]['reason'])
                at = app.CLIPBOARD_CASES.index(case)
                self.assertEqual([rows[name]['result'] for name in app.CLIPBOARD_CASES],
                                 ['passed'] * at + ['failed'] + ['unmeasured'] * (3 - at))
                self.assertTrue(failures)
                self.assertIn(f'remote-clipboard-{case}-failure.png', guest.frames)
                self.assertEqual((guest.clients, guest.asking, guest.window_up), ({}, None, False))

    def test_the_caller_asks_for_the_clipboard_before_start_and_answers_each_transfer(self):
        calls, handlers, pipes = [], {}, {}
        failure = type('Error', (Exception,), {})
        session = '/session'
        answers = {'CreateSession': (0, {'session_handle': session}), 'SelectDevices': (0, {}),
                   'Start': (0, {'devices': 1, 'clipboard_enabled': True})}

        class Fds:
            def get(self, index):
                return index

        class Bus:
            def signal_subscribe(self, _sender, _interface, signal_name, *args):
                handlers[signal_name] = args[-2]
                calls.append(('subscribe', signal_name, args[-4]))  # the session it is limited to

            def closed(self):
                return any(call[:2] == ('Close', 'Session') for call in calls)

            def call_sync(self, _name, target, interface, method, arguments, *_rest):
                calls.append((method, interface.rsplit('.', 1)[1], arguments))
                return mock.Mock(unpack=lambda: ('/request/' + method,))

            def call_with_unix_fd_list_sync(self, _name, target, interface, method, arguments, *_rest):
                calls.append((method, interface.rsplit('.', 1)[1], arguments))
                if self.closed():
                    raise failure('Invalid session')
                if method == 'SelectionWrite':
                    pipes['written'], write = os.pipe()
                    return mock.Mock(unpack=lambda: (write,)), Fds()
                if method == 'SelectionRead':
                    read, write = os.pipe()
                    os.write(write, b'from the window')
                    os.close(write)
                    return mock.Mock(unpack=lambda: (read,)), Fds()
                return mock.Mock(unpack=lambda: ()), Fds()

        phase = [0]

        def event(name, *values):
            handlers[name](None, None, None, None, None, mock.Mock(unpack=lambda: (session, *values)), None)

        def iteration(_block):
            state = json.loads(path.read_text())
            if state['error']:
                handlers['term']()
            elif state['stage'] != 'injecting':
                if calls[-1][0] in answers:
                    handlers['Response'](None, None, '/request/' + calls[-1][0], None, None,
                                         mock.Mock(unpack=lambda: answers[calls[-1][0]]), None)
            elif phase[0] == 0:
                handlers['usr1']()
                phase[0] = 1
            elif phase[0] == 1 and len(state['attempts']) == 1:
                event('SelectionOwnerChanged', {'mime_types': [app.CLIPBOARD_MIME], 'session_is_owner': False})
                event('SelectionTransfer', app.CLIPBOARD_MIME, 5)
                phase[0] = 2
            elif phase[0] == 2 and state['served']:
                handlers['read']()
                phase[0] = 3
            elif phase[0] == 3 and len(state['attempts']) == 2:
                handlers['usr2']()
                phase[0] = 4
            elif phase[0] == 4 and state['session_closed']:
                handlers['probe']()
                phase[0] = 5
            elif phase[0] == 5 and len(state['attempts']) == 3:
                handlers['term']()

        glib = mock.Mock(Error=failure, Variant=lambda _signature, value: value)
        glib.MainContext.default.return_value.iteration = iteration
        gio = mock.Mock()
        gio.bus_get_sync.return_value = Bus()
        gio.DBusError.get_remote_error.return_value = app.DBUS_ERROR + 'AccessDenied'
        repository = mock.Mock(Gio=gio, GLib=glib)
        names = {signal.SIGUSR1: 'usr1', signal.SIGUSR2: 'usr2', signal.SIGTERM: 'term',
                 signal.SIGRTMIN: 'read', signal.SIGRTMIN + 1: 'probe'}
        probe = CaptureLock.probe(self)
        with tempfile.TemporaryDirectory() as runtime, \
                mock.patch.dict(sys.modules, {'gi': mock.Mock(repository=repository), 'gi.repository': repository}), \
                mock.patch('signal.alarm'), \
                mock.patch('signal.signal',
                           side_effect=lambda number, handler: handlers.update({names[number]: handler})):
            probe.update(RUNTIME=Path(runtime))
            path = probe['screencast_path']('0' * 16)
            probe['screencast_worker']('0' * 16, remote='clipboard')
            state = json.loads(path.read_text())
        self.assertIsNone(state['error'])
        order = [call[0] for call in calls if call[0] in ('CreateSession', 'SelectDevices', 'RequestClipboard', 'Start')]
        self.assertEqual(order, ['CreateSession', 'SelectDevices', 'RequestClipboard', 'Start'])
        self.assertEqual(next(call for call in calls if call[0] == 'SelectDevices')[2][1]['types'], 1)
        self.assertEqual([call for call in calls if call[0] == 'subscribe' and call[1].startswith('Selection')],
                         [('subscribe', 'SelectionOwnerChanged', session), ('subscribe', 'SelectionTransfer', session)])
        self.assertEqual(next(call for call in calls if call[0] == 'RequestClipboard')[2], (session, {}))
        self.assertNotIn('ConnectToEIS', [call[0] for call in calls])
        self.assertEqual((state['response'], state['devices'], state['clipboard_enabled']), (0, 1, True))
        self.assertEqual(os.read(pipes['written'], 100).decode(), app.CLIPBOARD_TEXT.format('0' * 16))
        done = next(call for call in calls if call[0] == 'SelectionWriteDone')
        self.assertEqual(done[2], (session, 5, True))
        self.assertEqual(state['served'], [{'serial': 5, 'mime': app.CLIPBOARD_MIME, 'ok': True, 'error': None}])
        self.assertEqual(state['owners'], [{'mime_types': [app.CLIPBOARD_MIME], 'session_is_owner': False}])
        self.assertEqual(state['attempts'], [
            {'offer': {'SetSelection': None}},
            {'read': {'SelectionRead': None, 'text': 'from the window'}},
            {'probe': dict.fromkeys(app.CLIPBOARD_CALLS, app.DBUS_ERROR + 'AccessDenied')}])
        offered = next(call for call in calls if call[0] == 'SetSelection')
        self.assertEqual(offered[2][1]['mime_types'], [app.CLIPBOARD_MIME])
        os.close(pipes['written'])

    def test_a_replaced_clipboard_after_close_is_caught_by_the_window_too(self):
        _, evidence, _ = self.play('replaced after close')
        reason = {row['case']: row['reason'] for row in evidence['cases']}['closed-refuses']
        self.assertIn('the window pasted', reason)


class CloudDriveGuest:
    """Simulated stock Marlin guest for V-CLOUDDRIVE-MOUNT."""
    UNIT_TEXT = (
        '[Unit]\nDescription=Tuna cloud drive service\n\n[Service]\n'
        'ExecStart=/usr/bin/tuna-clouddrive\nNoNewPrivileges=yes\n'
        'LockPersonality=yes\nRestrictRealtime=yes\n'
    )
    EXAMPLE_TEXT = (
        '[Service]\nExecStart=\nExecStart=/usr/bin/tuna-clouddrive --placeholders\n'
        'NoNewPrivileges=no\nLockPersonality=no\nRestrictRealtime=no\n'
    )
    SAMPLE_PATHS = ('readme.txt', 'unread.txt', 'picture.png', 'diagram.svg', 'docs/subfile.txt')
    TARGET_PATH = 'unread.txt'
    TARGET_CONTENT = b'second online-only file\n'

    def __init__(self, fault=None):
        self.fault = fault
        self.keys_sent = []
        self.frames = []
        self.started = False
        self.cleaned = False
        self.mounted = False
        self.nautilus_open = False
        self.location = 'file:///home/tuna-test/Nextcloud'
        self.search_texts = []
        self._input_mode = None
        self._typed = ''
        self.requests = []

    def keys(self, *codes):
        for code in codes:
            self.keys_sent.append((code, True))
        if codes == ('ctrl', 'l'):
            self._input_mode = 'location'
            self._typed = ''
        elif codes == ('ctrl', 'f'):
            self._input_mode = 'search'
            self._typed = ''
        elif codes == ('ctrl', 'a'):
            self._typed = ''
        elif codes == ('ret',):
            if self._input_mode == 'location':
                if self._typed == '/home/tuna-test/Nextcloud/docs' and self.fault != 'docs navigation failed':
                    self.location = 'file:///home/tuna-test/Nextcloud/docs'
                elif (self._typed in ('/home/tuna-test/Nextcloud', '/home/tuna-test/Nextcloud/')
                      and self.fault != 'back navigation failed'):
                    self.location = 'file:///home/tuna-test/Nextcloud'
            self._input_mode = None
        elif codes == ('esc',):
            self._input_mode = None
        elif self._input_mode in ('location', 'search'):
            if codes == ('spc',):
                self._typed += ' '
            elif len(codes) == 2 and codes[0] == 'shift' and len(codes[1]) == 1:
                self._typed += codes[1].upper()
            elif len(codes) == 1:
                self._typed += {'slash': '/', 'minus': '-', 'dot': '.'}.get(codes[0], codes[0])
            if self._input_mode == 'search' and self._typed == 'readme' and self.fault != 'missing search':
                self.location = 'x-nautilus-search://0/'
                self.search_texts = ['readme']

    def cmd(self, command, **arguments):
        assert command == 'input-send-event', command
        (event,) = arguments['events']
        name, down = event['data']['key']['data'], event['data']['down']
        self.keys_sent.append((name, down))

    def frame(self, path):
        self.frames.append(Path(path).name)

    def close(self):
        pass

    def run(self, action, *args, timeout=60):
        if action == 'app-clouddrive-defaults':
            unit = self.UNIT_TEXT
            if self.fault == 'missing hardening':
                unit = unit.replace('NoNewPrivileges=yes\n', '')
            elif self.fault == 'placeholders in shipped unit':
                unit = unit.replace('/usr/bin/tuna-clouddrive', '/usr/bin/tuna-clouddrive --placeholders')
            return {
                'is_active': 'active' if self.fault == 'active by default' else 'inactive',
                'active_rc': 0 if self.fault == 'active by default' else 3,
                'is_enabled': 'static',
                'unit_exists': True,
                'unit_text': unit,
                'example_exists': self.fault != 'missing example',
                'example_text': '' if self.fault == 'missing example' else self.EXAMPLE_TEXT,
                'dropin_exists': False,
                'drive_exists': False,
                'fusermount3': None if self.fault == 'missing fuse3' else '/usr/bin/fusermount3',
                'dev_fuse': self.fault != 'missing dev fuse',
                'nautilus': '/usr/bin/nautilus',
                'goa_owner': ':1.12',
                'thumbnailers': [{'file': 'glycin-image.thumbnailer', 'exec': '/usr/bin/glycin-thumbnailer'}],
                'localsearch_units': [],
            }
        if action == 'app-clouddrive-start':
            self.started = True
            self.mounted = True
            self.requests = [
                {'method': 'PROPFIND', 'path': '', 'status': 207},
                {'method': 'PROPFIND', 'path': 'docs', 'status': 207},
            ]
            if self.fault == 'get on mount':
                self.requests.append({'method': 'GET', 'path': 'readme.txt', 'status': 200})
            exec_start = ('{ path=/usr/bin/tuna-clouddrive ; argv[]=/usr/bin/tuna-clouddrive ; }'
                          if self.fault == 'dropin no placeholders' else
                          '{ path=/usr/bin/tuna-clouddrive ; argv[]=/usr/bin/tuna-clouddrive --placeholders ; }')
            no_new_privs = 'yes' if self.fault == 'dropin still hardened' else 'no'
            return {
                'drive_dir': '/home/tuna-test/Nextcloud',
                'active': 'failed' if self.fault == 'service failed' else 'active',
                'mount_type': 'ext4' if self.fault == 'not fuse mount' else 'fuse.tuna-clouddrive',
                'root_entries': ['.nomedia', 'diagram.svg', 'docs', 'picture.png', 'readme.txt', 'unread.txt'],
                'docs_entries': ['subfile.txt'],
                'mount_requests': list(self.requests),
                'content_files': ['readme.txt'] if self.fault == 'get on mount' else [],
                'thumbnails_before': [],
                'service_show': {
                    'ExecStart': exec_start,
                    'NoNewPrivileges': no_new_privs,
                    'LockPersonality': 'no',
                    'RestrictRealtime': 'no',
                },
                'standin': {'pid': 4242, 'ready': True, 'bus_acquired': True, 'port': 41234},
                'goa_owner': None if self.fault == 'standin not goa owner' else ':1.55',
                'goa_owner_pid': 9999 if self.fault == 'standin not goa owner' else 4242,
                'prior_goa_stopped': True,
            }
        if action == 'app-clouddrive-browse':
            if self.fault != 'nautilus did not open':
                self.nautilus_open = True
                return {
                    'windows': [99],
                    'locations': [self.location],
                    'search_texts': list(self.search_texts),
                    'focused': 99,
                    'drive_dir': '/home/tuna-test/Nextcloud',
                    'real_drive': '/home/tuna-test/Nextcloud',
                }
            return {'windows': [], 'locations': [], 'search_texts': [], 'focused': None}
        if action == 'app-clouddrive-nautilus':
            return {
                'windows': [99] if self.nautilus_open else [],
                'locations': [self.location] if self.nautilus_open else [],
                'search_texts': list(self.search_texts) if self.nautilus_open else [],
                'focused': 99 if self.nautilus_open else None,
            }
        if action == 'app-clouddrive-observe':
            mount_count = len(self.requests)
            if self.fault == 'browse downloaded all':
                for rel in self.SAMPLE_PATHS:
                    self.requests.append({'method': 'GET', 'path': rel, 'status': 200})
            elif self.fault == 'browse downloaded one':
                self.requests.append({'method': 'GET', 'path': 'picture.png', 'status': 200})
            elif self.fault == 'target already downloaded':
                self.requests.append({'method': 'GET', 'path': self.TARGET_PATH, 'status': 200})
            else:
                self.requests.append({'method': 'PROPFIND', 'path': '', 'status': 207})
            downloaded = [r['path'] for r in self.requests if r['method'] == 'GET' and r['status'] == 200]
            saw_drive = (self.fault != 'nautilus did not open' and self.nautilus_open
                         and ('Nextcloud' in self.location or self.location.startswith('x-nautilus-search://')))
            return {
                'nautilus_saw_drive': saw_drive,
                'requests': list(self.requests),
                'browse_requests': list(self.requests[mount_count:]),
                'content_files': sorted(set(downloaded)),
                'thumbnails': [],
                'thumbnailers': [{'file': 'glycin-image.thumbnailer', 'exec': '/usr/bin/glycin-thumbnailer'}],
                'localsearch': {'units': [], 'processes': [], 'nomedia_present': True},
                'locations': [self.location] if self.nautilus_open else [],
                'search_texts': list(self.search_texts) if self.nautilus_open else [],
                'windows': [99] if self.nautilus_open else [],
                'seen_processes': [{'comm': 'nautilus', 'exe': '/usr/bin/nautilus'}],
                'open_fds_on_mount': [],
                'journal': [],
            }
        if action == 'app-clouddrive-read':
            rel = args[1]
            # A file that is already downloaded is read without a GET.
            downloaded_before = any(r['method'] == 'GET' and r['path'] == rel for r in self.requests)
            if self.fault != 'read no get' and not downloaded_before:
                self.requests.append({'method': 'GET', 'path': rel, 'status': 200})
            content = b'wrong\n' if self.fault == 'read wrong content' else self.TARGET_CONTENT
            downloaded = sorted({r['path'] for r in self.requests if r['method'] == 'GET' and r['status'] == 200})
            return {
                'path': rel,
                'size': len(content),
                'sha256': hashlib.sha256(content).hexdigest(),
                'error': None,
                'requests': list(self.requests),
                'content_files': downloaded,
            }
        if action == 'app-clouddrive-cleanup':
            self.cleaned = True
            self.mounted = False
            self.nautilus_open = False
            return {
                'errors': [],
                'mounted': self.fault == 'cleanup leftover',
                'service_active': 'inactive',
                'dropin_exists': False,
                'drive_exists': False,
                'nautilus_windows': [],
                'standin_alive': False,
                'unit_restored': True,
                'prior_goa_stopped': True,
                'goa_owner': None if self.fault == 'cleanup goa missing' else ':1.88',
                'goa_pid': None if self.fault == 'cleanup goa missing' else 8888,
            }
        raise AssertionError(action)


class CloudDriveMount(unittest.TestCase):
    """V-CLOUDDRIVE-MOUNT: stock session placeholders mount, Nautilus, thumbnailers and LocalSearch."""
    SOURCE = CaptureLock.SOURCE

    def play(self, fault=None):
        clock = Clock()
        guest = CloudDriveGuest(fault)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_clouddrive_mount()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/clouddrive-mount.json').read_text())
        return failures, evidence, guest

    def test_passes_and_records_observations_when_mounted_and_browsed(self):
        failures, evidence, guest = self.play()
        self.assertEqual(failures, [])
        self.assertTrue(guest.cleaned)
        self.assertEqual(evidence['defaults']['is_active'], 'inactive')
        self.assertEqual(evidence['defaults']['goa_owner'], ':1.12')
        self.assertEqual(evidence['start']['mount_type'], 'fuse.tuna-clouddrive')
        self.assertEqual(evidence['docs_nautilus']['locations'], ['file:///home/tuna-test/Nextcloud/docs'])
        self.assertEqual(evidence['back_nautilus']['locations'], ['file:///home/tuna-test/Nextcloud'])
        self.assertEqual(evidence['observed']['locations'], ['x-nautilus-search://0/'])
        self.assertIn('clouddrive-nautilus.png', guest.frames)
        self.assertIn('clouddrive-nautilus-search.png', guest.frames)
        self.assertIn('observed', evidence)
        self.assertEqual(evidence['read']['path'], 'unread.txt')
        self.assertFalse(evidence['cleanup']['mounted'])
        self.assertEqual(evidence['cleanup']['goa_owner'], ':1.88')
        # Uppercase 'N' in Nextcloud must be sent with shift, never raw 'N'.
        self.assertNotIn(('N', True), guest.keys_sent)
        self.assertIn(('shift', True), guest.keys_sent)

    def test_each_broken_contract_fails_and_still_cleans_up(self):
        for fault, fragment in (
                ('active by default', 'inactive'),
                ('missing hardening', 'NoNewPrivileges=yes'),
                ('placeholders in shipped unit', '--placeholders'),
                ('missing example', 'placeholders.conf'),
                ('missing fuse3', 'fusermount3'),
                ('missing dev fuse', '/dev/fuse'),
                ('get on mount', 'GET'),
                ('not fuse mount', 'fuse.tuna-clouddrive'),
                ('dropin no placeholders', '--placeholders'),
                ('dropin still hardened', 'NoNewPrivileges=no'),
                ('standin not goa owner', 'OnlineAccounts'),
                ('nautilus did not open', 'Nautilus'),
                ('docs navigation failed', 'docs'),
                ('back navigation failed', 'Nextcloud'),
                ('missing search', 'search'),
                ('browse downloaded all', 'GET'),
                ('browse downloaded one', 'GET'),
                ('target already downloaded', 'GET'),
                ('read wrong content', 'sha256'),
                ('read no get', 'GET'),
                ('cleanup leftover', 'still mounted'),
                ('cleanup goa missing', 'OnlineAccounts')):
            with self.subTest(fault=fault):
                failures, evidence, guest = self.play(fault)
                self.assertTrue(failures, fault)
                self.assertIn(fragment, '; '.join(failures))
                if guest.started:
                    self.assertTrue(guest.cleaned)
                    self.assertIn('cleanup', evidence)

    def test_a_browsing_download_still_runs_the_explicit_read(self):
        # The read shows whether the gate can record an opener at all.
        for fault in ('browse downloaded one', 'target already downloaded', 'browse downloaded all'):
            with self.subTest(fault=fault):
                failures, evidence, _guest = self.play(fault)
                self.assertIn('sent GET requests without opening a file', '; '.join(failures))
                self.assertEqual(evidence['read']['path'], 'unread.txt')
                # No new GET is owed for a file that browsing already fetched.
                self.assertNotIn('explicit open', '; '.join(failures))

    def test_guest_webdav_server_serves_propfind_and_get_and_logs_requests(self):
        import urllib.error
        import urllib.request

        probe = CaptureLock.probe(self)
        dav_cls = probe['CloudDriveDavServer']
        password = 'test-password'
        with tempfile.TemporaryDirectory() as runtime:
            log_path = Path(runtime) / 'requests.jsonl'
            server = dav_cls(password, log_path)
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                base = f'http://127.0.0.1:{server.server_port}/cloud/remote.php/webdav'
                # Missing Authorization must be refused 401 and still logged.
                unauth = urllib.request.Request(base + '/', method='PROPFIND', headers={'Depth': '1'})
                with self.assertRaises(urllib.error.HTTPError) as ctx:
                    urllib.request.urlopen(unauth, timeout=5)
                self.assertEqual(ctx.exception.code, 401)
                ctx.exception.close()

                auth = base64.b64encode(f'alice:{password}'.encode()).decode()
                headers = {'Authorization': f'Basic {auth}', 'Depth': '1'}
                req = urllib.request.Request(base + '/', method='PROPFIND', headers=headers)
                with urllib.request.urlopen(req, timeout=5) as resp:
                    self.assertEqual(resp.status, 207)
                    root_xml = resp.read().decode()
                for name in ('readme.txt', 'unread.txt', 'picture.png', 'diagram.svg', 'docs/'):
                    self.assertIn(name, root_xml)

                sub_req = urllib.request.Request(base + '/docs/', method='PROPFIND', headers=headers)
                with urllib.request.urlopen(sub_req, timeout=5) as resp:
                    self.assertEqual(resp.status, 207)
                    self.assertIn('subfile.txt', resp.read().decode())

                get_req = urllib.request.Request(base + '/unread.txt', method='GET',
                                                 headers={'Authorization': f'Basic {auth}'})
                with urllib.request.urlopen(get_req, timeout=5) as resp:
                    self.assertEqual(resp.status, 200)
                    self.assertTrue(resp.headers['ETag'].startswith('"'))
                    self.assertEqual(resp.read(), probe['CLOUDDRIVE_FILES']['unread.txt']['body'])

                png_req = urllib.request.Request(base + '/picture.png', method='GET',
                                                 headers={'Authorization': f'Basic {auth}'})
                with urllib.request.urlopen(png_req, timeout=5) as resp:
                    self.assertEqual(resp.status, 200)
                    self.assertTrue(resp.read().startswith(b'\x89PNG\r\n\x1a\n'))

                rows = [json.loads(line) for line in log_path.read_text().splitlines() if line.strip()]
                self.assertEqual([(r['method'], r['path'], r['status']) for r in rows], [
                    ('PROPFIND', '', 401),
                    ('PROPFIND', '', 207),
                    ('PROPFIND', 'docs', 207),
                    ('GET', 'unread.txt', 200),
                    ('GET', 'picture.png', 200),
                ])
            finally:
                server.shutdown()
                server.server_close()

    def test_guest_unit_and_mountinfo_helpers(self):
        probe = CaptureLock.probe(self)
        directives = probe['unit_directives'](
            '# NoNewPrivileges=no\n[Service]\nExecStart=/usr/bin/tuna-clouddrive\n'
            'NoNewPrivileges=yes\nLockPersonality=yes\nRestrictRealtime=yes\n'
        )
        self.assertEqual(directives, [
            ('ExecStart', '/usr/bin/tuna-clouddrive'),
            ('NoNewPrivileges', 'yes'),
            ('LockPersonality', 'yes'),
            ('RestrictRealtime', 'yes'),
        ])
        mountinfo = (
            '36 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw\n'
            '40 36 0:35 / /home/tuna-test/Nextcloud rw,nosuid shared:2 - fuse.tuna-clouddrive tuna-clouddrive rw\n'
        )
        self.assertEqual(probe['fuse_mount_type'](mountinfo, '/home/tuna-test/Nextcloud'), 'fuse.tuna-clouddrive')
        self.assertIsNone(probe['fuse_mount_type'](mountinfo, '/home/tuna-test/Other'))

    def test_guest_standin_serves_goa_over_dbus_with_webdav_port(self):
        probe = CaptureLock.probe(self)
        registered = []
        bus = mock.Mock()
        bus.register_object.side_effect = lambda path, iface, call, get_prop, set_prop: (
            registered.append((path, iface, call, get_prop))
        )

        class FakeVariant:
            def __init__(self, sig, val):
                self.sig, self.val = sig, val

        def fake_own_name(_bus_type, _name, _flags, on_bus, on_acq, _on_lost):
            on_bus(bus, 'org.gnome.OnlineAccounts')
            on_acq(bus, 'org.gnome.OnlineAccounts')
            return 7

        fake_gio = mock.Mock()
        fake_gio.BusType.SESSION = 2
        fake_gio.BusNameOwnerFlags.ALLOW_REPLACEMENT = 1
        fake_gio.BusNameOwnerFlags.REPLACE = 2
        fake_gio.BusNameOwnerFlags.DO_NOT_QUEUE = 4
        fake_gio.DBusNodeInfo.new_for_xml.side_effect = lambda xml: mock.Mock(
            interfaces=[mock.Mock(name=m) for m in re.findall(r'<interface name="([^"]+)"', xml)]
        )
        fake_gio.bus_own_name.side_effect = fake_own_name
        fake_glib = mock.Mock()
        fake_glib.Variant = FakeVariant
        fake_glib.MainLoop.return_value.run.side_effect = lambda: None
        repository = mock.Mock(Gio=fake_gio, GLib=fake_glib)

        key = '0' * 16
        with tempfile.TemporaryDirectory() as runtime, \
                mock.patch.dict(sys.modules, {'gi': mock.Mock(repository=repository), 'gi.repository': repository}):
            probe['RUNTIME'] = Path(runtime)
            probe['clouddrive_standin_worker'](key)
            state = json.loads((Path(runtime) / f'tuna-vm-clouddrive-{key}.json').read_text())

            flags = fake_gio.bus_own_name.call_args[0][2]
            self.assertTrue(flags & fake_gio.BusNameOwnerFlags.DO_NOT_QUEUE)
            self.assertTrue(flags & fake_gio.BusNameOwnerFlags.REPLACE)

            self.assertTrue(state['ready'])
            self.assertTrue(state['bus_acquired'])
            self.assertIsInstance(state['port'], int)
            self.assertEqual([r[0] for r in registered], [
                '/org/gnome/OnlineAccounts',
                '/org/gnome/OnlineAccounts/Accounts/vmtest',
                '/org/gnome/OnlineAccounts/Accounts/vmtest',
                '/org/gnome/OnlineAccounts/Accounts/vmtest',
            ])
            om_call = registered[0][2]
            inv = mock.Mock()
            om_call(None, None, '/org/gnome/OnlineAccounts', 'org.freedesktop.DBus.ObjectManager',
                    'GetManagedObjects', None, inv)
            managed_variant = inv.return_value.call_args[0][0]
            self.assertEqual(managed_variant.sig, '(a{oa{sa{sv}}})')
            acc = managed_variant.val[0]['/org/gnome/OnlineAccounts/Accounts/vmtest']
            self.assertEqual(acc['org.gnome.OnlineAccounts.Account']['ProviderType'].val, 'owncloud')
            self.assertEqual(acc['org.gnome.OnlineAccounts.Files']['Uri'].val,
                             f"dav://alice@127.0.0.1:{state['port']}/cloud/remote.php/webdav")
            get_prop = registered[1][3]
            self.assertEqual(get_prop(None, None, '/org/gnome/OnlineAccounts/Accounts/vmtest',
                                      'org.gnome.OnlineAccounts.Account', 'Id').val, 'vm-nextcloud')

            pw_call = registered[3][2]
            pw_inv = mock.Mock()
            pw_call(None, None, '/org/gnome/OnlineAccounts/Accounts/vmtest',
                    'org.gnome.OnlineAccounts.PasswordBased', 'GetPassword', None, pw_inv)
            pw_variant = pw_inv.return_value.call_args[0][0]
            self.assertEqual(pw_variant.sig, '(s)')
            self.assertTrue(pw_variant.val[0])

    def test_containerfile_installs_fuse3(self):
        root = Path(__file__).resolve().parents[2]
        layer = (root / 'packaging/marlin/vm-lane/Containerfile').read_text()
        install = layer.split('pacman -Syu --needed --noconfirm qemu-guest-agent', 1)[1].split('&&', 1)[0].split()
        self.assertIn('fuse3', install)
        self.assertIn('COPY packaging/marlin/vm-lane/tuna-vm-app-integration /usr/libexec/tuna-vm-app-integration', layer)

    def test_guest_goa_bus_owner_uses_dbus_get_name_owner(self):
        probe = CaptureLock.probe(self)
        calls = []

        def fake_as_user(*args, **kwargs):
            calls.append(args)
            if args[:2] == ('busctl', '--user') and args[2] == 'get-name-owner':
                raise AssertionError('busctl has no get-name-owner verb')
            if args == (
                'busctl', '--user', 'call',
                'org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus',
                'GetNameOwner', 's', 'org.gnome.OnlineAccounts',
            ):
                return mock.Mock(returncode=0, stdout='s ":1.42"\n')
            raise AssertionError(f'unexpected command: {args}')

        probe['as_user'] = fake_as_user
        self.assertEqual(probe['_goa_bus_owner'](), ':1.42')
        self.assertEqual(len(calls), 1)

        probe['as_user'] = lambda *args, **kwargs: mock.Mock(returncode=1, stdout='')
        self.assertIsNone(probe['_goa_bus_owner']())

    def test_guest_clouddrive_observe_looks_for_nomedia_as_the_session_user(self):
        # Root cannot look into the user's FUSE mount, so exists() in the
        # root action says False for a file that the mount lists.
        probe = CaptureLock.probe(self)
        calls = []

        def fake_as_user(*args, **kwargs):
            calls.append(args)
            return mock.Mock(returncode=0, stdout='')

        probe['as_user'] = fake_as_user
        probe['OWNER'] = mock.Mock(pw_dir='/nonexistent/tuna-test', pw_uid=-1)
        probe['clouddrive_read_requests'] = lambda _key: []
        probe['_nautilus_state'] = lambda: {'windows': [], 'locations': []}
        probe['_clouddrive_thumbnailers'] = lambda: []
        observed = probe['clouddrive_observe']('0' * 16, '0.5', '0')
        self.assertIs(observed['localsearch']['nomedia_present'], True)
        self.assertIn(('test', '-e', '/nonexistent/tuna-test/Nextcloud/.nomedia'), calls)

    def test_guest_clouddrive_observe_and_read_record_the_download_decisions(self):
        probe = CaptureLock.probe(self)
        started = ('[1.0] marlin tuna-clouddrive[7]: tuna-clouddrive: download started: thread 41 "pool-1" '
                   'of process 40 "nautilus", parent "python3", open flags 0o100000')
        refused = ('[2.0] marlin tuna-clouddrive[7]: tuna-clouddrive: download refused-reader: thread 51 "x" '
                   'of process 51 "localsearch-3", parent "systemd", open flags 0o100000')
        asked = []

        def fake_as_user(*args, **kwargs):
            if args[0] == 'journalctl' and '-u' in args:
                asked.append(args)
                other = '[0.5] marlin tuna-clouddrive[7]: tuna-clouddrive: cannot open this item'
                return mock.Mock(returncode=0, stdout=f'{other}\n{started}\n{refused}\n')
            if args[0] == 'journalctl':
                return mock.Mock(returncode=0, stdout='')
            return mock.Mock(returncode=0, stdout=json.dumps({'path': 'unread.txt'}))

        probe['as_user'] = fake_as_user
        probe['OWNER'] = mock.Mock(pw_dir='/nonexistent/tuna-test', pw_uid=-1)
        probe['clouddrive_read_requests'] = lambda _key: []
        probe['_nautilus_state'] = lambda: {'windows': [], 'locations': []}
        probe['_clouddrive_thumbnailers'] = lambda: []
        probe['_clouddrive_content_files'] = lambda: []
        observed = probe['clouddrive_observe']('0' * 16, '0.5', '0')
        read = probe['clouddrive_read']('0' * 16, 'unread.txt')
        self.assertEqual(observed['downloads'], [started, refused])
        self.assertEqual(read['downloads'], [started, refused])
        for args in asked:
            self.assertEqual(args[args.index('-u') + 1], 'tuna-clouddrive.service')
            self.assertIn('--boot', args)

    @staticmethod
    def fake_process(proc, pid, parent, comm, exe, threads, uid=1000):
        """A /proc entry; exe None is one that the reader may not inspect."""
        base = proc / str(pid)
        base.mkdir()
        (base / 'stat').write_text(f'{pid} ({comm}) S {parent} 1 1\n')
        (base / 'status').write_text(f'Name:\t{comm}\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n')
        (base / 'comm').write_text(comm + '\n')
        (base / 'cmdline').write_bytes((exe or comm).encode() + b'\0--flag\0')
        if exe:
            os.symlink(exe, base / 'exe')
        for tid, wchan in threads.items():
            task = base / 'task' / str(tid)
            task.mkdir(parents=True)
            (task / 'wchan').write_text(wchan)
            (task / 'stat').write_text(f'{tid} ({comm}) S {parent} 1 1\n')

    @staticmethod
    def unreadable_exe(readlink=os.readlink):
        """What the kernel answers for the exe link of a non-dumpable process."""
        def fake(path, *args, **kwargs):
            if Path(path).name == 'exe' and not os.path.lexists(path):
                raise PermissionError(errno.EACCES, 'Permission denied')
            return readlink(path, *args, **kwargs)
        return fake

    def test_guest_clouddrive_blocked_openers_name_the_waiting_process_and_its_parents(self):
        probe = CaptureLock.probe(self)
        with tempfile.TemporaryDirectory() as temporary:
            proc = Path(temporary)
            process = functools.partial(self.fake_process, proc)
            process(1, 0, 'systemd', '/usr/lib/systemd/systemd', {1: 'ep_poll'})
            process(20, 1, 'nautilus', '/usr/bin/nautilus', {20: 'do_poll', 21: '0'})
            process(30, 20, 'loader (x) y', '/usr/bin/loader',
                    {30: 'futex_wait', 31: 'request_wait_answer'})
            process(40, 1, 'other', '/usr/bin/other', {40: '__fuse_simple_request'})
            (proc / 'self').mkdir()
            found = probe['_clouddrive_blocked_openers'](proc, skip=40, uid=1000)

        self.assertEqual(found, {'uninspected': [], 'openers': [{
            'pid': 30, 'tid': 31, 'wchan': 'request_wait_answer', 'comm': 'loader (x) y',
            'exe': '/usr/bin/loader', 'cmd': '/usr/bin/loader --flag',
            'parents': [
                {'pid': 20, 'comm': 'nautilus', 'exe': '/usr/bin/nautilus', 'cmd': '/usr/bin/nautilus --flag'},
                {'pid': 1, 'comm': 'systemd', 'exe': '/usr/lib/systemd/systemd',
                 'cmd': '/usr/lib/systemd/systemd --flag'},
            ],
        }]})

    def test_guest_clouddrive_blocked_openers_keep_processes_they_may_not_inspect(self):
        probe = CaptureLock.probe(self)
        with tempfile.TemporaryDirectory() as temporary:
            proc = Path(temporary)
            process = functools.partial(self.fake_process, proc)
            process(20, 0, 'nautilus', '/usr/bin/nautilus', {20: 'do_poll'})
            # The kernel reports wchan 0, not an error, when it denies the read.
            process(30, 20, 'sandboxed', None, {30: '0', 31: '0'})
            process(40, 0, 'root-daemon', None, {40: '0'}, uid=0)
            with mock.patch.object(os, 'readlink', self.unreadable_exe()):
                found = probe['_clouddrive_blocked_openers'](proc, skip=1, uid=1000)

        self.assertEqual(found['openers'], [])
        self.assertEqual(found['uninspected'], [{
            'pid': 30, 'comm': 'sandboxed', 'exe': 'unreadable: Permission denied',
            'cmd': 'sandboxed --flag',
            'threads': [{'tid': 30, 'state': 'S'}, {'tid': 31, 'state': 'S'}],
            'parents': [{'pid': 20, 'comm': 'nautilus', 'exe': '/usr/bin/nautilus',
                         'cmd': '/usr/bin/nautilus --flag'}],
        }])

    def test_guest_clouddrive_blocked_openers_drop_nothing_past_a_limit_or_a_failed_read(self):
        probe = CaptureLock.probe(self)
        with tempfile.TemporaryDirectory() as temporary:
            proc = Path(temporary)
            for pid in range(100, 140):
                self.fake_process(proc, pid, 0, 'reader', '/usr/bin/reader', {pid: 'request_wait_answer'})
            (proc / '100' / 'cmdline').unlink()
            found = probe['_clouddrive_blocked_openers'](proc, skip=1, uid=1000)['openers']

        self.assertEqual([entry['pid'] for entry in found], list(range(100, 140)))
        self.assertEqual((found[0]['comm'], found[0]['cmd']), ('reader', ''))

    def test_guest_webdav_server_records_who_waits_for_a_download(self):
        import urllib.request

        probe = CaptureLock.probe(self)
        waiting = [{'pid': 30, 'exe': '/usr/bin/loader'}]
        hidden = [{'pid': 31, 'comm': 'sandboxed'}]
        probe['_clouddrive_blocked_openers'] = lambda *_args, **_kwargs: {
            'openers': waiting, 'uninspected': hidden}
        with tempfile.TemporaryDirectory() as runtime:
            log_path = Path(runtime) / 'requests.jsonl'
            server = probe['CloudDriveDavServer']('pw', log_path)
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                url = f'http://127.0.0.1:{server.server_port}/cloud/remote.php/webdav/picture.png'
                auth = {'Authorization': 'Basic ' + base64.b64encode(b'alice:pw').decode()}
                for method in ('HEAD', 'GET'):
                    request = urllib.request.Request(url, method=method, headers=auth)
                    with urllib.request.urlopen(request, timeout=5) as response:
                        response.read()
            finally:
                server.shutdown()
                server.server_close()
            head, get = [json.loads(line) for line in log_path.read_text().splitlines()]
        self.assertNotIn('openers', head)
        self.assertNotIn('uninspected', head)
        self.assertEqual(get['openers'], waiting)
        self.assertEqual(get['uninspected'], hidden)

    def test_clouddrive_problems_leave_openers_to_the_evidence(self):
        request = {'method': 'GET', 'path': 'picture.png', 'openers': [{'cmd': 'x' * 2000}],
                   'uninspected': [{'cmd': 'y' * 2000}]}
        shown = "[{'method': 'GET', 'path': 'picture.png'}]"
        for name, problems, expected in (
                ('mount', app.clouddrive_mount_problems({'mount_requests': [request]}),
                 'mount/initial sync sent GET requests for online-only files: '),
                ('browse', app.clouddrive_browse_problems({'browse_requests': [request]}),
                 'listing/browsing/search sent GET requests without opening a file: '),
                ('read', app.clouddrive_read_problems({'requests': [request]}, 0),
                 'explicit open of unread.txt produced no GET on the WebDAV server: ')):
            with self.subTest(name):
                self.assertIn(expected + shown, problems)
                self.assertNotIn('xxx', str(problems))
                self.assertNotIn('yyy', str(problems))

    def test_guest_clouddrive_browse_requires_nextcloud_location_not_window_count(self):
        probe = CaptureLock.probe(self)
        states = iter([
            {'windows': [99], 'locations': ['file:///home/tuna-test'], 'focused': 99},
            {'windows': [99], 'locations': ['file:///home/tuna-test/Nextcloud'], 'focused': 99},
        ])
        probe['OWNER'] = mock.Mock(pw_dir='/home/tuna-test')
        probe['spawn_user'] = lambda *args, **kwargs: None
        probe['_nautilus_state'] = lambda: next(states)
        seen = []

        def fake_wait(predicate, timeout, message):
            while True:
                val = predicate()
                seen.append(val)
                if val:
                    return val

        probe['wait_for'] = fake_wait
        result = probe['clouddrive_browse']('0' * 16)
        self.assertEqual(len(seen), 2)
        self.assertIsNone(seen[0])
        self.assertEqual(result['locations'], ['file:///home/tuna-test/Nextcloud'])

    def test_guest_clouddrive_start_stops_goa_daemon_and_verifies_standin_owner(self):
        probe = CaptureLock.probe(self)
        key = '0' * 16
        with tempfile.TemporaryDirectory() as runtime, tempfile.TemporaryDirectory() as home:
            runtime_path = Path(runtime)
            home_path = Path(home)
            example = runtime_path / 'placeholders.conf'
            example.write_text('[Service]\nExecStart=\nExecStart=/usr/bin/tuna-clouddrive --placeholders\n')
            probe['RUNTIME'] = runtime_path
            probe['OWNER'] = mock.Mock(pw_dir=str(home_path), pw_uid=os.getuid())
            probe['CLOUDDRIVE_SYSTEM_PATHS'] = {'unit': runtime_path / 'u.service', 'example': example}

            state = {'goa': 'daemon', 'standin_pid': 4242, 'killed': []}

            def fake_as_user(*args, **kwargs):
                if args == ('busctl', '--user', 'call', 'org.freedesktop.DBus', '/org/freedesktop/DBus',
                            'org.freedesktop.DBus', 'GetNameOwner', 's', 'org.gnome.OnlineAccounts'):
                    if state['goa'] == 'daemon':
                        return mock.Mock(returncode=0, stdout='s ":1.12"\n')
                    if state['goa'] == 'standin':
                        return mock.Mock(returncode=0, stdout='s ":1.55"\n')
                    return mock.Mock(returncode=1, stdout='')
                if args[:6] == ('busctl', '--user', 'call', 'org.freedesktop.DBus', '/org/freedesktop/DBus',
                                'org.freedesktop.DBus') and args[6] == 'GetConnectionUnixProcessID':
                    pid = 1111 if args[8] == ':1.12' else state['standin_pid']
                    return mock.Mock(returncode=0, stdout=f'u {pid}\n')
                if args[:3] == ('systemctl', '--user', 'show'):
                    return mock.Mock(returncode=0, stdout=(
                        'ExecStart={ path=/usr/bin/tuna-clouddrive ; argv[]=/usr/bin/tuna-clouddrive --placeholders ; }\n'
                        'NoNewPrivileges=no\nLockPersonality=no\nRestrictRealtime=no\n'
                    ))
                if args == ('systemctl', '--user', 'is-active', 'tuna-clouddrive.service'):
                    return mock.Mock(returncode=0, stdout='active\n')
                if args[:2] == ('ls', '-1A'):
                    if args[2].endswith('/docs'):
                        return mock.Mock(returncode=0, stdout='subfile.txt\n')
                    return mock.Mock(returncode=0, stdout='.nomedia\ndiagram.svg\ndocs\npicture.png\nreadme.txt\nunread.txt\n')
                return mock.Mock(returncode=0, stdout='')

            def fake_spawn(*args, **kwargs):
                state['goa'] = 'standin'
                state_file = runtime_path / f'tuna-vm-clouddrive-{key}.json'
                state_file.write_text(json.dumps({
                    'pid': state['standin_pid'], 'ready': True, 'bus_acquired': True, 'port': 41234,
                }))
                os.chmod(state_file, 0o600)

            def fake_kill(pid, sig):
                state['killed'].append((pid, sig))
                state['goa'] = None

            orig_readlink = os.readlink
            orig_read_text = Path.read_text

            def fake_readlink(path):
                if str(path) == '/proc/1111/exe':
                    return '/usr/lib/goa-daemon'
                return orig_readlink(path)

            def fake_read_text(path_obj, *args, **kwargs):
                if str(path_obj) == '/proc/1/mountinfo':
                    return f'40 36 0:35 / {home_path}/Nextcloud rw - fuse.tuna-clouddrive tuna-clouddrive rw\n'
                return orig_read_text(path_obj, *args, **kwargs)

            probe['as_user'] = fake_as_user
            probe['spawn_user'] = fake_spawn
            probe['time'] = Clock()
            with mock.patch('os.kill', side_effect=fake_kill), \
                    mock.patch('os.readlink', side_effect=fake_readlink), \
                    mock.patch.object(Path, 'read_text', fake_read_text):
                res = probe['clouddrive_start'](key)
            self.assertEqual(state['killed'], [(1111, signal.SIGTERM)])
            self.assertTrue(res['prior_goa_stopped'])
            self.assertEqual(res['goa_owner'], ':1.55')
            self.assertEqual(res['goa_owner_pid'], 4242)

    def test_guest_clouddrive_cleanup_restores_stopped_goa_daemon(self):
        probe = CaptureLock.probe(self)
        key = '0' * 16
        with tempfile.TemporaryDirectory() as runtime, tempfile.TemporaryDirectory() as home:
            runtime_path = Path(runtime)
            home_path = Path(home)
            (runtime_path / f'tuna-vm-clouddrive-meta-{key}.json').write_text(
                json.dumps({'prior_goa_stopped': True}))
            probe['RUNTIME'] = runtime_path
            probe['OWNER'] = mock.Mock(pw_dir=str(home_path), pw_uid=os.getuid())
            probe['media_files_close'] = lambda: None
            probe['_clouddrive_standin_pids'] = lambda _k: []
            probe['scene'] = lambda: {'windows': []}
            state = {'owner': None, 'activated': False}

            def fake_as_user(*args, **kwargs):
                if args == ('busctl', '--user', 'call', 'org.freedesktop.DBus', '/org/freedesktop/DBus',
                            'org.freedesktop.DBus', 'StartServiceByName', 'su', 'org.gnome.OnlineAccounts', '0'):
                    state['activated'] = True
                    state['owner'] = ':1.88'
                    return mock.Mock(returncode=0, stdout='u 1\n')
                if args == ('busctl', '--user', 'call', 'org.freedesktop.DBus', '/org/freedesktop/DBus',
                            'org.freedesktop.DBus', 'GetNameOwner', 's', 'org.gnome.OnlineAccounts'):
                    if state['owner']:
                        return mock.Mock(returncode=0, stdout=f's "{state["owner"]}"\n')
                    return mock.Mock(returncode=1, stdout='')
                if args[:7] == ('busctl', '--user', 'call', 'org.freedesktop.DBus', '/org/freedesktop/DBus',
                                'org.freedesktop.DBus', 'GetConnectionUnixProcessID'):
                    return mock.Mock(returncode=0, stdout='u 8888\n')
                if args[:3] == ('systemctl', '--user', 'cat'):
                    return mock.Mock(returncode=0, stdout=(
                        'ExecStart=/usr/bin/tuna-clouddrive\n'
                        'NoNewPrivileges=yes\nLockPersonality=yes\nRestrictRealtime=yes\n'
                    ))
                if args[:3] == ('systemctl', '--user', 'is-active'):
                    return mock.Mock(returncode=3, stdout='inactive\n')
                return mock.Mock(returncode=0, stdout='')

            orig_read_text = Path.read_text

            def fake_read_text(path_obj, *args, **kwargs):
                if str(path_obj) == '/proc/1/mountinfo':
                    return '36 1 8:1 / / rw - ext4 /dev/sda1 rw\n'
                return orig_read_text(path_obj, *args, **kwargs)

            probe['as_user'] = fake_as_user
            with mock.patch.object(Path, 'read_text', fake_read_text):
                res = probe['clouddrive_cleanup'](key)
            self.assertTrue(state['activated'])
            self.assertTrue(res['prior_goa_stopped'])
            self.assertEqual(res['goa_owner'], ':1.88')
            self.assertEqual(res['goa_pid'], 8888)
            self.assertFalse((runtime_path / f'tuna-vm-clouddrive-meta-{key}.json').exists())

    def test_guest_clouddrive_user_subcommands_dispatch_through_main(self):
        import io
        probe = CaptureLock.probe(self)
        key = '0' * 16
        probe['OWNER'] = mock.Mock(pw_name='tuna-test', pw_uid=1000, pw_dir='/home/tuna-test')
        probe['user_env'] = lambda: {'WAYLAND_DISPLAY': 'wayland-0'}
        probe['scene'] = lambda: {'windows': [{'id': 99, 'app_id': 'org.gnome.Nautilus'}], 'focused': 99}
        probe['clouddrive_read_requests'] = lambda _k: []
        probe['_clouddrive_content_files'] = lambda: []
        probe['user_clouddrive_nautilus'] = lambda: {
            'locations': ['file:///home/tuna-test/Nextcloud'],
            'search_texts': ['readme'],
        }
        probe['user_clouddrive_read'] = lambda rel: {
            'path': rel, 'size': 24, 'sha256': 'abc', 'error': None,
        }

        def fake_run(cmd, **kwargs):
            if 'journalctl' in cmd:
                return mock.Mock(returncode=0, stdout='', stderr='')
            idx = cmd.index(probe['__file__'])
            argv = cmd[idx:]
            buf = io.StringIO()
            try:
                with mock.patch.object(sys, 'argv', argv), \
                        mock.patch('os.geteuid', return_value=1000), \
                        mock.patch('sys.stdout', buf):
                    probe['main']()
            except Exception as error:
                buf.write(json.dumps({'app_error': f'{type(error).__name__}: {error}'[:600]}))
            return mock.Mock(returncode=0, stdout=buf.getvalue(), stderr='')

        with mock.patch('subprocess.run', side_effect=fake_run):
            nautilus_buf = io.StringIO()
            with mock.patch.object(sys, 'argv', [probe['__file__'], 'app-clouddrive-nautilus', key]), \
                    mock.patch('os.geteuid', return_value=0), \
                    mock.patch('sys.stdout', nautilus_buf):
                probe['main']()
            nautilus = json.loads(nautilus_buf.getvalue())
            self.assertEqual(nautilus['windows'], [99])
            self.assertEqual(nautilus['locations'], ['file:///home/tuna-test/Nextcloud'])
            self.assertEqual(nautilus['search_texts'], ['readme'])

            read_buf = io.StringIO()
            with mock.patch.object(sys, 'argv', [probe['__file__'], 'app-clouddrive-read', key, 'unread.txt']), \
                    mock.patch('os.geteuid', return_value=0), \
                    mock.patch('sys.stdout', read_buf):
                probe['main']()
            read_ok = json.loads(read_buf.getvalue())
            self.assertEqual(read_ok['path'], 'unread.txt')
            self.assertEqual(read_ok['size'], 24)
            self.assertIsNone(read_ok['error'])

            def fail_read(_rel):
                raise FileNotFoundError('missing')

            probe['user_clouddrive_read'] = fail_read
            err_buf = io.StringIO()
            with mock.patch.object(sys, 'argv', [probe['__file__'], 'app-clouddrive-read', key, 'unread.txt']), \
                    mock.patch('os.geteuid', return_value=0), \
                    mock.patch('sys.stdout', err_buf):
                probe['main']()
            read_err = json.loads(err_buf.getvalue())
            self.assertIn('FileNotFoundError', read_err['error'])


class SettingsAppsGuest:
    """Simulated GNOME Settings > Apps session for V-SETTINGS-APPS."""
    WINDOW = [100, 60, 960, 640]
    SETTINGS_ID = 71

    def __init__(self, broken=None, toggles=('background', 'notifications'), native='Files',
                 start_focused=True, scrolled=True, initial_store=None):
        self.broken = broken
        self.toggles = tuple(toggles)
        self.native = native
        self.scrolled = scrolled
        self.installed = False
        self.open_panel = None
        self.focused = self.SETTINGS_ID if start_focused else None
        self.page = False
        self.list_polls = 0
        self.tree_calls = 0
        self.tabs = 0
        self.frames = []
        self.store = (dict(initial_store) if initial_store is not None
                      else {'background': None, 'notifications': None})
        self.camera = None
        self.camera_asked = []
        self.microphone = None
        self.microphone_clicks = []
        self.ui_override = {}
        self.restores = []
        self.portal_asked = []
        self.notified = []
        self.removed = []
        self.banners = {}
        self.banner_reads = 0
        self.pids = {'store': 500, 'settings': 9001}
        self.opens = 0
        self.store_restarts = 0

    def entries(self):
        return {'app': app.SETTINGS_APPS_ID, **self.store, 'camera': self.camera,
                'microphone': self.microphone}

    def scene(self):
        windows = ([{'id': self.SETTINGS_ID, 'app_id': 'org.gnome.Settings', 'rect': list(self.WINDOW)}]
                   if self.open_panel is not None else [])
        return {'windows': windows, 'focused': self.focused,
                'outputs': [{'name': 'Virtual-1', 'primary': True, 'rect': [0, 0, 1280, 800]}]}

    def cmd(self, command, **args):
        assert command == 'input-send-event', command
        event = args['events'][0]
        if event['type'] == 'abs':
            self.pointer = (round(event['data']['value'] * 1280 / 32767),
                            self.pointer[1] if hasattr(self, 'pointer') else 0)
            if event['data']['axis'] == 'y':
                self.pointer = (self.pointer[0], round(event['data']['value'] * 800 / 32767))
        elif event['type'] == 'btn' and event['data']['down'] and self.open_panel is not None:
            self.focused = self.SETTINGS_ID

    def keys(self, *names):
        if names == ('tab',) and self.open_panel is not None and not self.page:
            self.tabs += 1
            if self.broken != 'tab stuck' and self.tabs >= 2:
                self.scrolled = False

    def click(self, x, y):
        for node in self.nodes():
            box = node['extents']
            left, top = self.WINDOW[0] + box[0], self.WINDOW[1] + box[1]
            if not (left <= x < left + box[2] and top <= y < top + box[3]):
                continue
            if not self.page and node['role'] == 'label' and node['name'] == app.SETTINGS_APPS_NAME:
                if self.broken != 'page never opens':
                    self.page = True
                return
            if self.page and node['role'] == 'switch':
                title = node['name'].replace('_', '')
                key = {'Run in Background': 'background', 'Notifications': 'notifications'}.get(title)
                if title == 'Camera' and self.broken != 'camera store dead':
                    self.camera = ['no'] if self.camera == ['yes'] else ['yes']
                if title == 'Microphone':
                    if self.broken != 'microphone store dead':
                        self.microphone = ['no'] if self.microphone == ['yes'] else ['yes']
                        self.microphone_clicks.append(self.microphone)
                if key is None:
                    return
                if self.broken == f'{key} store dead':
                    return
                if self.broken == f'{key} no entry':
                    cur = self.ui_override.get(key, self.store[key] is None or self.store[key] == ['yes'])
                    self.ui_override[key] = not cur
                    return
                if self.broken == f'{key} unset on restore' and self.store[key] == ['no']:
                    self.store[key] = None
                    return
                cur = self.store[key]
                allowed = cur is None or cur == ['yes']
                self.store[key] = ['no'] if allowed else ['yes']
                return

    def frame(self, path):
        self.frames.append(Path(path).name)

    def nodes(self):
        def item(role, name, depth, top, **extra):
            return {'role': role, 'name': name, 'depth': depth, 'toplevel': 'Settings',
                    'description': '', 'checked': False, 'focused': False,
                    'extents': [20, top, 320, 32], **extra}

        nodes = [item('frame', 'Settings', 1, 0, extents=[0, 0, *self.WINDOW[2:]])]
        if not self.page:
            if self.broken == 'no apps found':
                nodes.append(item('label', 'No Apps Found', 2, 120))
                return nodes
            if self.broken == 'unable to list':
                nodes.append(item('label', 'Unable to List Apps', 2, 120))
                return nodes
            self.list_polls += 1
            if self.list_polls < 2:
                return nodes  # async list population
            if self.native and self.broken != 'no native app':
                nodes += [item('list item', '', 2, 100), item('label', self.native, 3, 100)]
            if self.installed and self.broken != 'no flatpak app':
                top = 720 if self.scrolled else 160
                nodes += [item('list item', '', 2, top, focused=(not self.scrolled)),
                          item('label', app.SETTINGS_APPS_NAME, 3, top)]
            return nodes

        nodes += [item('label', 'App Settings', 2, 60),
                  item('label', 'Permissions', 2, 100)]
        if self.broken == 'not sandboxed':
            nodes.append(item('label', 'App is not sandboxed', 2, 80))
        top = 150
        for key, label, subtitle in (
                ('background', '_Run in Background', 'Allow activity when the app is closed'),
                ('notifications', '_Notifications', 'Show system notifications'),
        ):
            if key not in self.toggles:
                continue
            checked = self.ui_override.get(key, self.store[key] is None or self.store[key] == ['yes'])
            nodes += [item('switch', label, 2, top, checked=checked),
                      item('label', label, 3, top),
                      item('label', subtitle, 3, top + 16),
                      item('switch', '', 3, top, checked=checked)]
            top += 60
        # GNOME Settings shows Camera only when the store has an entry for the app.
        if self.camera is not None and self.broken != 'no camera row':
            checked = self.camera != ['no'] and self.broken != 'camera switch starts off'
            nodes += [item('switch', 'C_amera', 2, top, checked=checked),
                      item('label', 'C_amera', 3, top),
                      item('label', 'Take pictures with the camera', 3, top + 16)]
            top += 60
        if self.microphone is not None and self.broken != 'no microphone row':
            checked = self.microphone != ['no'] and self.broken != 'microphone switch starts off'
            nodes += [item('switch', 'M_icrophone', 2, top, checked=checked),
                      item('label', 'M_icrophone', 3, top),
                      item('label', 'Record audio with the microphone', 3, top + 16)]
        return nodes

    def run(self, action, *args, timeout=60):
        if action == 'app-flatpak-apps-install':
            self.installed = True
            return {'installed': app.SETTINGS_APPS_ID, 'metadata': ['[Application]', f'name={app.SETTINGS_APPS_ID}']}
        if action == 'app-settings-apps-store':
            if args[0] == 'get':
                return self.entries()
            if args[0] == 'restore':
                self.restores.append(args[1:])
                bg, notif = json.loads(args[1]), json.loads(args[2])
                if len(args) >= 4:
                    self.camera = json.loads(args[3])
                if len(args) == 5:
                    self.microphone = json.loads(args[4])
                self.store['background'] = bg
                self.store['notifications'] = notif
                return self.entries()
        if action == 'app-settings-apps-camera':
            self.camera_asked.append(self.camera)
            if self.broken == 'camera portal unanswered':
                return {'event': 'refused', 'stage': 'Response', 'error': 'no Response from the portal'}
            response = 1 if self.camera == ['no'] else 0
            if self.broken == 'camera granted despite no':
                response = 0
            if self.broken == 'camera denied despite yes':
                response = 1
            return {'event': 'camera', 'sandboxed': self.broken != 'camera host caller', 'response': response}
        if action == 'app-settings-apps-background':
            self.portal_asked.append(self.store['background'])
            if self.broken == 'portal unanswered':
                return {'event': 'refused', 'stage': 'Response', 'error': 'no Response from the portal'}
            granted = self.store['background'] != ['no']
            if self.broken == 'portal grants despite no':
                granted = True
            if self.broken == 'portal denies despite yes':
                granted = False
            return {'event': 'background', 'sandboxed': self.broken != 'host caller',
                    'response': 0 if granted else 1, 'background': granted}
        if action == 'app-settings-apps-notify':
            ident, title = args
            self.notified.append((ident, title, self.store['notifications']))
            if self.broken == 'notification portal unanswered':
                return {'event': 'refused', 'stage': 'AddNotification', 'error': 'no reply'}
            if self.broken == 'notification connection refused':
                return {'event': 'refused', 'stage': 'connect', 'error': 'no session bus'}
            allowed = self.store['notifications'] != ['no']
            if self.broken == 'notification shown despite no':
                allowed = True
            if self.broken == 'notification hidden despite yes':
                allowed = False
            if allowed:
                self.banners[ident] = title
            return {'event': 'notify', 'sandboxed': self.broken != 'notification host caller', 'id': ident}
        if action == 'app-settings-apps-unnotify':
            self.removed.append(args[0])
            if self.broken == 'unnotify fails':
                return {'app_error': 'RuntimeError: RemoveNotification refused'}
            if self.broken == 'unnotify refused':
                return {'event': 'refused', 'stage': 'RemoveNotification', 'error': 'D-Bus error: refused'}
            if self.broken == 'unnotify host caller':
                self.banners.pop(args[0], None)
                return {'event': 'unnotify', 'sandboxed': False, 'id': args[0]}
            self.banners.pop(args[0], None)
            return {'event': 'unnotify', 'sandboxed': True, 'id': args[0]}
        if action == 'gates-a11y':
            assert args == ('Notifications',), args
            self.banner_reads += 1
            if self.broken == 'banner tree unreadable' or self.banner_reads == 1:
                return {'gates_error': "RuntimeError: the application's accessibility root is not unique (0 roots)"}
            return {'nodes': [{'role': 'label', 'name': title, 'toplevel': 'Notifications', 'depth': 3}
                              for title in self.banners.values()]}
        if action == 'app-settings-apps-identity':
            return {name: {'pid': pid, 'start_ticks': pid * 10} for name, pid in self.pids.items()}
        if action == 'app-settings-apps-restart-store':
            assert self.open_panel is None, 'Settings must be closed before the store restarts'
            self.store_restarts += 1
            if self.broken != 'store not restarted':
                self.pids['store'] += 1
            if self.broken == 'background value lost':
                self.store['background'] = None
            if self.broken == 'notifications value lost':
                self.store['notifications'] = None
            return {'restarted': 'xdg-permission-store.service'}
        if action == 'wm-settings':
            if args[0] == 'open':
                assert args[2:] == ('applications',), args
                self.open_panel = args[2]
                self.opens += 1
                if self.opens > 1:
                    self.page, self.list_polls, self.ui_override = False, 0, {}
                    if self.broken != 'settings not restarted':
                        self.pids['settings'] += 1
                    for key in ('background', 'notifications'):
                        if self.broken == f'{key} switch stale':
                            self.ui_override[key] = True
                return {'pid': self.pids['settings']}
            if args[0] == 'tree':
                self.tree_calls += 1
                if self.tree_calls == 1:
                    return {'gates_error': "RuntimeError: the application's accessibility root is not unique (0 roots)"}
                return {'nodes': self.nodes()}
            if args[0] == 'close':
                self.open_panel = None
                return {'closed': [9001]}
        if action == 'app-scene':
            return self.scene()
        raise AssertionError(f'unexpected action {action} {args}')

    def close(self):
        pass


class SettingsApps(unittest.TestCase):
    """V-SETTINGS-APPS (#361, P-ST-09)."""
    SOURCE = CaptureLock.SOURCE

    def drive(self, **options):
        guest = SettingsAppsGuest(**options)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_settings_apps()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/settings-apps.json').read_text())
        self.assertIsNone(guest.open_panel, 'wm-settings must always be closed in finally')
        return failures, evidence, guest

    def test_settings_apps_lists_apps_opens_permissions_and_toggles_stores(self):
        failures, evidence, guest = self.drive(start_focused=False)
        self.assertEqual(failures, [])
        self.assertEqual(evidence['listed'], {'native': 'Files', 'flatpak': app.SETTINGS_APPS_NAME})
        self.assertTrue(evidence['permissions_shown'])
        self.assertFalse(evidence['not_sandboxed_shown'])
        self.assertEqual(evidence['toggles']['background']['before']['background'], None)
        self.assertEqual(evidence['toggles']['background']['toggled']['background'], ['no'])
        self.assertEqual(evidence['toggles']['background']['restored']['background'], ['yes'])
        self.assertEqual(evidence['toggles']['notifications']['before']['notifications'], None)
        self.assertEqual(evidence['toggles']['notifications']['toggled']['notifications'], ['no'])
        self.assertEqual(evidence['toggles']['notifications']['restored']['notifications'], ['yes'])
        self.assertEqual(guest.store, {'background': None, 'notifications': None})
        self.assertIn('settings-apps-list.png', guest.frames)
        self.assertIn('settings-apps.png', guest.frames)

    def test_settings_apps_accepts_either_native_app(self):
        for native in ('Files', 'Settings'):
            with self.subTest(native=native):
                failures, evidence, _ = self.drive(native=native, scrolled=False)
                self.assertEqual(failures, [])
                self.assertEqual(evidence['listed']['native'], native)
                self.assertEqual(set(evidence['toggles']), {'background', 'notifications'})

    def test_settings_apps_fails_when_a_permission_switch_is_missing(self):
        for toggles, snippet in (
                (('notifications',), 'Run in Background'),
                (('background',), 'Notifications'),
                ((), 'Run in Background'),
        ):
            with self.subTest(toggles=toggles):
                failures, _, guest = self.drive(toggles=toggles, scrolled=False)
                self.assertTrue(failures)
                self.assertIn(snippet, '; '.join(failures))
                self.assertEqual(guest.store, {'background': None, 'notifications': None})

    def test_settings_apps_fails_each_missing_or_broken_contract_and_restores(self):
        for broken, snippet in (
                ('no apps found', 'No Apps Found'),
                ('unable to list', 'Unable to List Apps'),
                ('no native app', 'native app and the Flatpak app'),
                ('no flatpak app', 'native app and the Flatpak app'),
                ('page never opens', 'Permissions page'),
                ('not sandboxed', 'App is not sandboxed'),
                ('background store dead', 'Run in Background'),
                ('notifications store dead', 'Notifications'),
                ('background no entry', 'Run in Background'),
                ('notifications no entry', 'Notifications'),
                ('background unset on restore', 'Run in Background'),
                ('notifications unset on restore', 'Notifications'),
        ):
            with self.subTest(broken=broken):
                failures, _, guest = self.drive(broken=broken, scrolled=False)
                self.assertTrue(failures)
                self.assertIn(snippet, '; '.join(failures))
                self.assertEqual(guest.store, {'background': None, 'notifications': None})

    def test_settings_apps_restores_exact_non_boolean_store_values_or_fails_cleanup(self):
        initial = {'background': ['custom'], 'notifications': ['ask', 'extra']}
        failures, _, guest = self.drive(broken='background store dead', scrolled=False, initial_store=initial)
        self.assertTrue(failures)
        self.assertEqual(guest.store, initial)

        for bad_store in ({'background': 'corrupt', 'notifications': None}, {'background': None}):
            with self.subTest(bad_store=bad_store):
                failures, _, _ = self.drive(broken='page never opens', scrolled=False, initial_store=bad_store)
                self.assertIn('cleanup:', '; '.join(failures))

    def test_settings_apps_background_portal_refuses_no_and_grants_yes(self):
        initial = {'background': ['custom'], 'notifications': ['ask']}
        failures, evidence, guest = self.drive(scrolled=False, initial_store=initial)
        self.assertEqual(failures, [])
        self.assertEqual(guest.portal_asked, [['no'], ['yes']])
        control = evidence['background_control']
        self.assertEqual(control['no']['store']['background'], ['no'])
        self.assertEqual((control['no']['reply']['response'], control['no']['reply']['background']), (1, False))
        self.assertEqual(control['yes']['store']['background'], ['yes'])
        self.assertEqual((control['yes']['reply']['response'], control['yes']['reply']['background']), (0, True))
        self.assertEqual(guest.store, initial)

    def test_settings_apps_background_control_fails_and_restores(self):
        for broken, snippet in (
                ('portal grants despite no', "store at 'no'"),
                ('portal denies despite yes', "store at 'yes'"),
                ('portal unanswered', 'no Response from the portal'),
                ('host caller', 'Flatpak sandbox'),
        ):
            for initial in ({'background': None, 'notifications': None},
                            {'background': ['custom'], 'notifications': ['ask']}):
                with self.subTest(broken=broken, initial=initial):
                    failures, _, guest = self.drive(broken=broken, scrolled=False, initial_store=initial)
                    self.assertIn(snippet, '; '.join(failures))
                    self.assertEqual(guest.store, initial)

    def test_settings_apps_switches_persist_across_settings_and_store_restarts(self):
        failures, evidence, guest = self.drive(scrolled=False)
        self.assertEqual(failures, [])
        self.assertEqual((guest.opens, guest.store_restarts), (4, 1))
        record = evidence['persistence']
        for when in ('before', 'after'):
            self.assertEqual(record[when]['store']['background'], ['no'])
            self.assertEqual(record[when]['store']['notifications'], ['no'])
        for name in ('store', 'settings'):
            self.assertNotEqual(record['before']['processes'][name], record['after']['processes'][name])
        self.assertEqual(record['switches_after'], {'background': False, 'notifications': False})
        self.assertIn('settings-apps-restarted.png', guest.frames)
        self.assertEqual(guest.store, {'background': None, 'notifications': None})

    def test_settings_apps_persistence_fails_and_restores(self):
        for broken, snippet in (
                ('background value lost', "lost the background value"),
                ('notifications value lost', "lost the notifications value"),
                ('background switch stale', "'Run in Background' switch shows the old state"),
                ('notifications switch stale', "'Notifications' switch shows the old state"),
                ('store not restarted', 'store is the same process'),
                ('settings not restarted', 'settings is the same process'),
        ):
            for initial in ({'background': None, 'notifications': None},
                            {'background': ['custom'], 'notifications': ['ask']}):
                with self.subTest(broken=broken, initial=initial):
                    failures, _, guest = self.drive(broken=broken, scrolled=False, initial_store=initial)
                    self.assertIn(snippet, '; '.join(failures))
                    self.assertEqual(guest.store, initial)

    def test_settings_apps_camera_switch_and_portal_follow_the_store(self):
        for initial in (None, ['no'], ['ask']):
            with self.subTest(initial=initial):
                guest = SettingsAppsGuest(scrolled=False)
                guest.camera = initial
                with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
                    lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
                    self.assertEqual(lane.run_settings_apps(), [])
                    lane.close()
                    record = json.loads((Path(out) / 'app-integration/settings-apps.json').read_text())['camera']
                toggle = record['toggles']['camera']
                self.assertTrue(toggle['initial_checked'])
                self.assertEqual(toggle['toggled']['camera'], ['no'])
                self.assertEqual(toggle['restored']['camera'], ['yes'])
                self.assertEqual(guest.camera_asked, [['no'], ['yes']])
                self.assertEqual(record['control']['no']['reply']['response'], 1)
                self.assertEqual(record['control']['yes']['reply']['response'], 0)
                self.assertIn('settings-apps-camera.png', guest.frames)
                self.assertEqual(guest.camera, initial)
                self.assertEqual(guest.store, {'background': None, 'notifications': None})

    def test_settings_apps_camera_fails_and_restores(self):
        for broken, snippet in (
                ('no camera row', "'Camera' switch"),
                ('camera switch starts off', "'Camera' switch is off"),
                ('camera store dead', "toggling 'Camera'"),
                ('camera granted despite no', "camera store at 'no'"),
                ('camera denied despite yes', "camera store at 'yes'"),
                ('camera portal unanswered', 'no Response from the portal'),
                ('camera host caller', 'Flatpak sandbox'),
        ):
            for initial in (None, ['ask']):
                with self.subTest(broken=broken, initial=initial):
                    guest = SettingsAppsGuest(broken=broken, scrolled=False)
                    guest.camera = initial
                    with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
                        lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
                        failures = lane.run_settings_apps()
                        lane.close()
                    self.assertIn(snippet, '; '.join(failures))
                    self.assertEqual(guest.camera, initial)
                    self.assertEqual(guest.store, {'background': None, 'notifications': None})

    def drive_microphone(self, initial, broken=None):
        guest = SettingsAppsGuest(broken=broken, scrolled=False)
        guest.microphone = initial
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_settings_apps()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/settings-apps.json').read_text())
        return failures, evidence, guest

    def test_settings_apps_microphone_switch_follows_the_store(self):
        for initial in (None, ['no'], ['ask']):
            with self.subTest(initial=initial):
                failures, evidence, guest = self.drive_microphone(initial)
                self.assertEqual(failures, [])
                record = evidence['microphone']
                self.assertEqual(record['seeded']['microphone'], ['yes'])
                toggle = record['toggles']['microphone']
                self.assertTrue(toggle['initial_checked'])
                self.assertEqual(toggle['toggled']['microphone'], ['no'])
                self.assertEqual(toggle['restored']['microphone'], ['yes'])
                self.assertEqual(guest.microphone_clicks, [['no'], ['yes']])
                self.assertEqual(record['enforcement'], 'unmeasured')
                self.assertIn('camera', evidence)
                self.assertIn('settings-apps-microphone.png', guest.frames)
                self.assertEqual(guest.microphone, initial)
                self.assertIsNone(guest.camera)
                self.assertEqual(guest.store, {'background': None, 'notifications': None})

    def test_settings_apps_microphone_fails_and_restores(self):
        for broken, snippet in (
                ('no microphone row', "'Microphone' switch"),
                ('microphone switch starts off', "'Microphone' switch is off"),
                ('microphone store dead', "toggling 'Microphone'"),
        ):
            for initial in (None, ['ask']):
                with self.subTest(broken=broken, initial=initial):
                    failures, evidence, guest = self.drive_microphone(initial, broken)
                    self.assertIn(snippet, '; '.join(failures))
                    self.assertEqual(evidence['camera']['control']['yes']['reply']['response'], 0)
                    self.assertEqual(guest.microphone, initial)
                    self.assertIsNone(guest.camera)
                    self.assertEqual(guest.store, {'background': None, 'notifications': None})

    def test_settings_apps_notifications_are_enforced_from_the_sandbox(self):
        for initial in (None, ['no'], ['ask']):
            with self.subTest(initial=initial):
                failures, evidence, guest = self.drive(scrolled=False, initial_store={
                    'background': None, 'notifications': initial})
                self.assertEqual(failures, [])
                control = evidence['notification_control']
                self.assertEqual([entry[2] for entry in guest.notified], [['no'], ['yes']])
                self.assertEqual(control['no']['store']['notifications'], ['no'])
                self.assertEqual(control['yes']['store']['notifications'], ['yes'])
                self.assertGreaterEqual(control['no']['trees_read'], app.SETTINGS_APPS_READS)
                self.assertIn(control['yes']['title'], [n['name'] for n in control['yes']['tree']])
                self.assertNotIn(control['no']['title'], [n['name'] for n in control['yes']['tree']])
                self.assertEqual(control['cleanup_problems'], [])
                self.assertEqual(guest.removed, [entry[0] for entry in guest.notified])
                self.assertEqual(guest.banners, {})
                self.assertIn('settings-apps-notification.png', guest.frames)
                self.assertEqual(guest.store, {'background': None, 'notifications': initial})

    def test_settings_apps_notifications_fail_clean_up_and_restore(self):
        for broken, snippet in (
                ('notification shown despite no', "showed with the notifications store at 'no'"),
                ('notification hidden despite yes', "never showed"),
                ('notification portal unanswered', 'AddNotification got no answer'),
                ('notification host caller', 'Flatpak sandbox'),
                ('banner tree unreadable', 'could not be read'),
        ):
            for initial in (None, ['ask']):
                with self.subTest(broken=broken, initial=initial):
                    failures, evidence, guest = self.drive(broken=broken, scrolled=False, initial_store={
                        'background': None, 'notifications': initial})
                    self.assertIn(snippet, '; '.join(failures))
                    self.assertEqual(guest.removed, [entry[0] for entry in guest.notified])
                    self.assertEqual(guest.banners, {})
                    self.assertEqual(guest.store, {'background': None, 'notifications': initial})

    def test_settings_apps_notification_cleanup_failure_is_reported(self):
        failures, evidence, guest = self.drive(broken='unnotify fails', scrolled=False)
        self.assertIn('RemoveNotification', '; '.join(failures))
        self.assertEqual(len(evidence['notification_control']['cleanup_problems']), 2)
        self.assertEqual(guest.store, {'background': None, 'notifications': None})

    def test_settings_apps_notification_cleanup_refusal_is_reported(self):
        for broken, snippet in (('unnotify refused', 'RemoveNotification'),
                                ('unnotify host caller', 'inside a Flatpak sandbox')):
            with self.subTest(broken=broken):
                failures, evidence, guest = self.drive(broken=broken, scrolled=False)
                self.assertIn(snippet, '; '.join(failures))
                problems = evidence['notification_control']['cleanup_problems']
                self.assertEqual(len(problems), 2)
                self.assertTrue(all(snippet in problem for problem in problems), problems)
                self.assertEqual(guest.removed, [entry[0] for entry in guest.notified])
                self.assertEqual(guest.store, {'background': None, 'notifications': None})

    def test_settings_apps_a_failed_connection_is_not_enforcement(self):
        failures, evidence, guest = self.drive(broken='notification connection refused', scrolled=False)
        self.assertIn('not answered by the portal', '; '.join(failures))
        self.assertEqual(guest.removed, [entry[0] for entry in guest.notified])
        self.assertEqual(guest.store, {'background': None, 'notifications': None})

    def test_guest_notification_calls_run_inside_the_apps_sandbox(self):
        probe = CaptureLock.probe(self)
        calls = []

        def as_user(*command, **options):
            calls.append(command)
            return mock.Mock(stdout='{"event": "notify", "sandboxed": true, "id": "one"}\n', stderr='', returncode=0)

        with mock.patch.dict(probe, {'as_user': as_user}):
            self.assertEqual(probe['settings_apps_notify']('one', 'A title')['event'], 'notify')
            probe['settings_apps_unnotify']('one')
        base = ('flatpak', 'run', '--command=tuna-vm-shortcuts-client', app.SETTINGS_APPS_ID)
        self.assertEqual(calls, [base + ('--notify', 'one', 'A title'), base + ('--unnotify', 'one')])
        client = Path(__file__).resolve().parents[2] / 'packaging/marlin/vm-lane/tuna-vm-shortcuts-client.c'
        text = client.read_text()
        for needle in ('"org.freedesktop.portal.Notification"', '"AddNotification"', '"RemoveNotification"',
                       '"/.flatpak-info"', '"--notify"', '"--unnotify"'):
            self.assertIn(needle, text)
        lane = Path(__file__).resolve().parents[2] / 'packaging/marlin/vm-lane/tuna-vm-app-integration'
        for action in ('app-settings-apps-notify', 'app-settings-apps-unnotify'):
            self.assertIn(f'"{action}"', lane.read_text())

    def test_guest_camera_request_runs_inside_the_apps_sandbox(self):
        probe = CaptureLock.probe(self)
        calls = []

        def as_user(*command, **options):
            calls.append(command)
            return mock.Mock(stdout='{"event": "camera", "sandboxed": true, "response": 1}\n',
                             stderr='', returncode=0)

        with mock.patch.dict(probe, {'as_user': as_user}):
            self.assertEqual(probe['settings_apps_camera']()['response'], 1)
        self.assertEqual(calls, [('flatpak', 'run', '--command=tuna-vm-shortcuts-client',
                                  app.SETTINGS_APPS_ID, '--camera')])
        with mock.patch.dict(probe, {'consent_permissions': lambda *cmd: {'cmd': cmd}}):
            self.assertEqual(probe['settings_apps_store']('restore', 'null', 'null', '["no"]'),
                             {'cmd': ('user-settings-apps-store', 'restore', 'null', 'null', '["no"]')})
            with self.assertRaises(ValueError):
                probe['settings_apps_store']('restore', 'null', 'null', 'no')
        client = Path(__file__).resolve().parents[2] / 'packaging/marlin/vm-lane/tuna-vm-shortcuts-client.c'
        self.assertIn('"org.freedesktop.portal.Camera", "AccessCamera"', client.read_text())

    def test_guest_settings_apps_identity_and_store_restart(self):
        probe = CaptureLock.probe(self)
        calls = []

        def as_user(*command, **options):
            calls.append(command)
            return mock.Mock(stdout='{"store": 41}\n')

        with mock.patch.dict(probe, {'as_user': as_user, 'ime_pids': lambda match: [52],
                                     'process_identity': lambda pid: {'pid': pid}}):
            self.assertEqual(probe['settings_apps_identity'](),
                             {'store': {'pid': 41}, 'settings': {'pid': 52}})
            probe['settings_apps_restart_store']()
        self.assertEqual(calls[0][-1], 'user-settings-apps-owner')
        self.assertEqual(calls[1], ('systemctl', '--user', 'restart', 'xdg-permission-store.service'))
        with mock.patch.dict(probe, {'as_user': lambda *a, **k: mock.Mock(stdout='{"store": null}'),
                                     'ime_pids': lambda match: []}):
            self.assertEqual(probe['settings_apps_identity'](), {'store': None, 'settings': None})

    def test_guest_background_request_runs_inside_the_apps_sandbox(self):
        probe = CaptureLock.probe(self)
        calls = []

        def as_user(*command, **options):
            calls.append(command)
            return mock.Mock(stdout='{"event": "background", "sandboxed": true, "response": 1, '
                                    '"background": false}\n', stderr='', returncode=0)

        with mock.patch.dict(probe, {'as_user': as_user}):
            reply = probe['settings_apps_background']()
        self.assertEqual(calls, [('flatpak', 'run', '--command=tuna-vm-shortcuts-client',
                                  app.SETTINGS_APPS_ID, '--background')])
        self.assertEqual((reply['response'], reply['background']), (1, False))

        silent = mock.Mock(stdout='', stderr='error: app not installed', returncode=1)
        with mock.patch.dict(probe, {'as_user': lambda *a, **k: silent}), \
                self.assertRaisesRegex(RuntimeError, 'app not installed'):
            probe['settings_apps_background']()

    def test_the_apps_flatpak_holds_the_background_caller(self):
        build = (Path(__file__).resolve().parents[2] / 'packaging/marlin/vm-lane/tuna-vm-flatpak-build').read_text()
        self.assertIn('"$apps/files/bin/tuna-vm-shortcuts-client"', build)

    def test_the_visible_flatpak_app_is_built_without_nodisplay(self):
        lane = Path(__file__).resolve().parents[2] / 'packaging/marlin/vm-lane'
        build = (lane / 'tuna-vm-flatpak-build').read_text()
        self.assertIn(f'name={app.SETTINGS_APPS_ID}\n', build)
        desktop = build[build.index(f'{app.SETTINGS_APPS_ID}.desktop'):].split('\nEOF\n', 1)[0]
        self.assertNotIn('NoDisplay=true', desktop)
        self.assertIn(f'Name={app.SETTINGS_APPS_NAME}\n', desktop)
        self.assertIn('Exec=tuna-vm-sandbox-client', desktop)
        guest = (lane / 'tuna-vm-app-integration').read_text()
        self.assertIn(f'SETTINGS_APPS_APP = "{app.SETTINGS_APPS_ID}"', guest)
        self.assertNotIn('org.gnome.desktop.notifications.application', guest)
        self.assertIn('"notifications": ("notifications", "notification")', guest)

    def test_guest_settings_apps_helpers_validate_and_dispatch(self):
        probe = CaptureLock.probe(self)
        with mock.patch.dict(probe, {'flatpak_install': lambda name: {'installed': name}}):
            self.assertEqual(probe['flatpak']('apps-install'), {'installed': app.SETTINGS_APPS_ID})
        with mock.patch.dict(probe, {'consent_permissions': lambda *cmd: {'cmd': cmd}}):
            entries = ('null', 'null', 'null', '["no"]')
            self.assertEqual(probe['settings_apps_store']('restore', *entries),
                             {'cmd': ('user-settings-apps-store', 'restore', *entries)})
            self.assertEqual(probe['settings_apps_store']('get'),
                             {'cmd': ('user-settings-apps-store', 'get')})
            self.assertEqual(probe['settings_apps_store']('restore', 'null', 'null'),
                             {'cmd': ('user-settings-apps-store', 'restore', 'null', 'null')})
            self.assertEqual(probe['settings_apps_store']('restore', '["yes"]', '["no"]'),
                             {'cmd': ('user-settings-apps-store', 'restore', '["yes"]', '["no"]')})
            self.assertEqual(probe['settings_apps_store']('restore', '["custom"]', '[]'),
                             {'cmd': ('user-settings-apps-store', 'restore', '["custom"]', '[]')})
            for bad in (('get', 'extra'), ('restore',), ('restore', 'none', 'null'),
                        ('restore', 'maybe', 'null'), ('restore', '["yes"]', 'true'),
                        ('restore', '["yes"]', '[1]'), ('restore', '{}', 'null'), ('delete',)):
                with self.subTest(bad=bad), self.assertRaises(ValueError):
                    probe['settings_apps_store'](*bad)

    def test_guest_settings_apps_restore_calls_the_permission_store(self):
        probe = CaptureLock.probe(self)
        store = 'org.freedesktop.impl.portal.PermissionStore'
        calls = []

        class Bus:
            def call_sync(self, name, path, interface, method, parameters, *_):
                calls.append((method, *parameters))
                found = ({app.SETTINGS_APPS_ID: ['yes']}, False)
                return mock.Mock(unpack=lambda: found if method == 'Lookup' else ())

        repository = mock.Mock()
        repository.Gio.bus_get_sync.return_value = Bus()
        repository.GLib.Variant = lambda signature, arguments: (signature, arguments)
        repository.GLib.Error = type('Error', (Exception,), {})
        with mock.patch.dict(sys.modules, {'gi': mock.Mock(repository=repository),
                                           'gi.repository': repository}):
            probe['user_settings_apps_store']('restore', '["no"]', 'null')
            restored = len(calls)
            probe['user_settings_apps_store']('restore', 'null', 'null', '["no"]')
        self.assertIn(('SetPermission', '(sbssas)',
                       ('devices', True, 'camera', app.SETTINGS_APPS_ID, ['no'])), calls[restored:])
        del calls[restored:]
        with mock.patch.dict(sys.modules, {'gi': mock.Mock(repository=repository),
                                           'gi.repository': repository}):
            probe['user_settings_apps_store']('restore', 'null', 'null', 'null', '["ask"]')
            self.assertIn(('SetPermission', '(sbssas)',
                           ('devices', True, 'microphone', app.SETTINGS_APPS_ID, ['ask'])), calls[restored:])
            del calls[restored:]
            # An entry that was absent is deleted again.
            probe['user_settings_apps_store']('restore', 'null', 'null', 'null', 'null')
            self.assertIn(('DeletePermission', '(sss)',
                           ('devices', 'microphone', app.SETTINGS_APPS_ID)), calls[restored:])
            del calls[restored:]

        self.assertEqual(calls[:3], [
            ('SetPermission', '(sbssas)',
             ('background', True, 'background', app.SETTINGS_APPS_ID, ['no'])),
            ('Lookup', '(ss)', ('notifications', 'notification')),
            ('DeletePermission', '(sss)',
             ('notifications', 'notification', app.SETTINGS_APPS_ID)),
        ])
        self.assertEqual(calls[3:], [('Lookup', '(ss)', ('background', 'background')),
                                     ('Lookup', '(ss)', ('notifications', 'notification')),
                                     ('Lookup', '(ss)', ('devices', 'camera')),
                                     ('Lookup', '(ss)', ('devices', 'microphone'))])


class DefaultHandlersGuest(SettingsAppsGuest):
    """Simulated Settings > Apps > Default Apps and the user's handlers for V-DEFAULT-HANDLERS."""
    NAMES = {'org.tuna.VmHandlerA.desktop': 'Tuna VM handler A', 'org.tuna.VmHandlerB.desktop': 'Tuna VM handler B',
             'org.example.Viewer.desktop': 'Image Viewer'}
    KEYS = {'org.tuna.VmHandlerA.desktop': 'a', 'org.tuna.VmHandlerB.desktop': 'b'}
    ORIGINAL = 'org.example.Viewer.desktop'

    def __init__(self, broken=None):
        super().__init__(start_focused=True)
        self.broken = broken
        self.listing, self.focus, self.cleaned = False, 0, False
        self.defaults = {mime: self.ORIGINAL for mime in app.DEFAULT_HANDLERS_TYPES}
        self.opened = []
        self.keys_sent = []

    def order(self):
        first = self.defaults[app.DEFAULT_HANDLERS_TYPES[0]]
        return [first] + [ident for ident in self.NAMES if ident != first]

    def select(self, ident):
        for mime in app.DEFAULT_HANDLERS_TYPES[:1 if self.broken == 'only jpeg' else None]:
            self.defaults[mime] = ident

    def state(self):
        stale = self.broken == 'mimeapps stale'
        return {'defaults': dict(self.defaults),
                'mimeapps': {mime: None if stale else ident for mime, ident in self.defaults.items()},
                'opened': self.opened, 'fixture': '/run/user/1000/tuna-vm-handlers/fixture.png'}

    def keys(self, *names):
        self.keys_sent.append(names)
        if self.listing and names == ('down',):
            self.focus = min(self.focus + 1, len(self.order()) - 1)
        elif self.listing and names == ('ret',):
            if self.broken != 'settings writes nothing':
                self.select(self.order()[self.focus])
            self.listing = False

    def click(self, x, y):
        for node in self.nodes():
            box = node['extents']
            left, top = self.WINDOW[0] + box[0], self.WINDOW[1] + box[1]
            if node['role'] == 'frame' or not (left <= x < left + box[2] and top <= y < top + box[3]):
                continue
            if not self.page and node['role'] == 'label' and node['name'].replace('_', '') == 'Default Apps':
                self.page = True
            elif self.page and node['role'] == 'combo box' and not self.listing:
                self.listing, self.focus = self.broken != 'list never opens', 0
            return

    def nodes(self):
        def item(role, name, depth, top, **extra):
            return {'role': role, 'name': name, 'depth': depth, 'toplevel': 'Settings', 'description': '',
                    'checked': False, 'focused': False, 'extents': [20, top, 320, 32], **extra}

        nodes = [item('frame', 'Settings', 1, 0, extents=[0, 0, *self.WINDOW[2:]])]
        if not self.page:
            return nodes + [item('label', '_Default Apps', 2, 60), item('label', 'Files', 2, 200)]
        shown = self.defaults[app.DEFAULT_HANDLERS_TYPES[0]]
        if self.broken == 'row stale' and self.opens > 1:
            shown = 'org.tuna.VmHandlerA.desktop'
        nodes += [item('label', 'Default Apps', 2, 30), item('combo box', '_Photos', 2, 200),
                  item('label', '_Photos', 3, 200), item('label', self.NAMES[shown], 3, 216)]
        if self.listing:
            for index, ident in enumerate(self.order()):
                top = 260 + 40 * index
                nodes += [item('list item', '', 3, top, focused=index == self.focus),
                          item('label', self.NAMES[ident], 4, top)]
        return nodes

    def run(self, action, *args, timeout=60):
        if action == 'app-default-handlers':
            if args[0] == 'prepare':
                if self.broken == 'not offered':
                    return {'app_error': 'RuntimeError: GIO does not offer the proof apps'}
                original = self.state()
                self.select('org.tuna.VmHandlerA.desktop')
                return {'original': original, **self.state()}
            if args[0] == 'set':
                if self.broken != 'restore ignored':
                    self.select('org.tuna.VmHandlerA.desktop' if args[1] == 'a' else 'org.tuna.VmHandlerB.desktop')
                return self.state()
            if args[0] == 'open':
                key = 'a' if self.broken == 'wrong handler' else self.KEYS.get(self.defaults['image/png'], 'x')
                fixture = self.state()['fixture']
                self.opened = [[key, fixture]] * (2 if self.broken == 'double launch' else 1)
                return self.state()
            if args[0] == 'cleanup':
                self.cleaned = True
                self.defaults = {mime: self.ORIGINAL for mime in app.DEFAULT_HANDLERS_TYPES}
                return {'cleaned': True, 'left': ['org.tuna.VmHandlerA'] if self.broken == 'left behind' else []}
            return self.state()
        if action == 'wm-settings':
            if args[0] == 'open':
                assert args[2:] == ('applications',), args
                self.open_panel, self.page, self.listing = args[2], False, False
                self.opens += 1
                return {'pid': 9000 + self.opens}
            if args[0] == 'tree':
                return {'nodes': self.nodes()}
            if args[0] == 'close':
                self.open_panel = None
                return {'closed': [9001]}
        if action == 'app-scene':
            return self.scene()
        raise AssertionError(f'unexpected action {action} {args}')


class DefaultHandlers(unittest.TestCase):
    """V-DEFAULT-HANDLERS (#361, P-ST-09)."""

    def drive(self, **options):
        guest = DefaultHandlersGuest(**options)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', Clock()):
            lane = app.Lane(guest, lambda: guest, out, None, 'unix:path=/unused')
            failures = lane.run_default_handlers()
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/default-handlers.json').read_text())
        self.assertIsNone(guest.open_panel, 'Settings must always be closed in finally')
        self.assertTrue(guest.cleaned, 'the proof apps must always be removed in finally')
        return failures, evidence, guest

    def test_real_keys_switch_the_handler_and_gio_opens_the_fixture_with_it(self):
        failures, evidence, guest = self.drive()
        self.assertEqual(failures, [])
        b = 'org.tuna.VmHandlerB.desktop'
        self.assertEqual(evidence['prepare']['original']['defaults']['image/png'], guest.ORIGINAL)
        self.assertEqual(evidence['switched']['defaults'], {'image/jpeg': b, 'image/png': b})
        self.assertEqual(evidence['switched_open']['opened'], [['b', evidence['switched_open']['fixture']]])
        self.assertEqual(evidence['baseline_open']['opened'][0][0], 'a')
        self.assertEqual(evidence['restored_open']['opened'][0][0], 'a')
        self.assertEqual(evidence['cleanup']['left'], [])
        # The chosen app is second in the list, behind the current default.
        self.assertEqual(guest.keys_sent, [('down',), ('ret',)])
        self.assertIn('default-handlers.png', guest.frames)
        self.assertIn('default-handlers-restarted.png', guest.frames)

    def test_each_broken_contract_fails_and_still_cleans_up(self):
        for broken, snippet in (
                ('not offered', 'GIO does not offer'),
                ('list never opens', 'list did not open'),
                ('settings writes nothing', 'did not show'),
                ('only jpeg', 'image/png'),
                ('mimeapps stale', 'mimeapps says'),
                ('wrong handler', 'launched'),
                ('double launch', 'launched'),
                ('row stale', 'lost'),
                ('restore ignored', 'after restoring'),
                ('left behind', 'still installed'),
        ):
            with self.subTest(broken=broken):
                failures, evidence, _ = self.drive(broken=broken)
                self.assertIn(snippet, '; '.join(failures))
                if broken == 'settings writes nothing':
                    self.assertTrue(evidence.get('failure_tree') or evidence.get('failure_tree_diagnostic'))

    def test_choice_and_row_helpers_read_only_the_row_and_the_open_list(self):
        def node(role, name, depth, focused=False):
            return {'role': role, 'name': name, 'depth': depth, 'focused': focused}

        nodes = [node('combo box', '_Photos', 1), node('label', 'Photos', 2), node('label', 'Image Viewer', 2),
                 node('list item', '', 2), node('label', 'Tuna VM handler B', 3)]
        self.assertTrue(app.default_apps_row_shows(nodes, 'Image Viewer'))
        self.assertIsNone(app.default_apps_list_labels(nodes))
        # The current app is drawn in a list item, as AdwComboRow does.
        self.assertTrue(app.default_apps_row_shows(nodes, 'Tuna VM handler B'))
        nodes[3]['focused'] = True
        self.assertFalse(app.default_apps_row_shows(nodes, 'Tuna VM handler B'))
        self.assertEqual(app.default_apps_list_labels(nodes), ['Tuna VM handler B'])
        with self.assertRaises(app.GateError):
            app.default_apps_row(nodes + [node('combo box', 'Photos', 1)])


class DefaultHandlersGuestProbe(unittest.TestCase):
    """The guest side of V-DEFAULT-HANDLERS."""
    SOURCE = CaptureLock.SOURCE

    def test_cleanup_puts_back_mimeapps_and_removes_the_proof_apps(self):
        probe = CaptureLock.probe(self)
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            applications, mimeapps = root / 'applications', root / 'mimeapps.list'
            work = root / 'work'
            applications.mkdir()
            work.mkdir()
            for app_id, _ in probe['HANDLER_APPS'].values():
                (applications / f'{app_id}.desktop').write_text('[Desktop Entry]\n')
            (applications / 'mimeinfo.cache').write_text('made by the proof\n')
            mimeapps.write_text('[Default Applications]\nimage/png=org.tuna.VmHandlerB.desktop;\n')
            (work / 'backup.json').write_text(json.dumps({'mimeapps': '[Default Applications]\n', 'cache': False}))
            probe.update(HANDLER_DIR=work, HANDLER_BACKUP=work / 'backup.json',
                         handler_paths=lambda: (applications, mimeapps),
                         handler_run=lambda *command, check=True: mock.Mock(stdout=''))
            result = probe['handler_cleanup']()
            self.assertEqual(result, {'cleaned': True, 'mimeapps_restored': True, 'left': []})
            self.assertEqual(mimeapps.read_text(), '[Default Applications]\n')
            self.assertEqual(list(applications.iterdir()), [])
            self.assertFalse(work.exists())

    def test_only_known_requests_run(self):
        probe = CaptureLock.probe(self)
        for bad in (('frob',), ('set',), ('set', 'c'), ('state', 'a')):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                probe['user_default_handlers'](*bad)


if __name__ == '__main__':
    unittest.main()
