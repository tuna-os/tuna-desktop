"""V-SWITCH-MONITOR gate logic on a simulated guest; no VM or QEMU."""
import copy
import json
from pathlib import Path
import sys
import tempfile
import unittest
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
                mock.patch.object(app.Lane, 'app', lambda lane, action, *args, **kwargs: {}), \
                mock.patch.object(app.Lane, 'run_picker', lambda lane, role: []), \
                mock.patch.object(app.Lane, 'run_picker_locked', lambda lane, role: []), \
                mock.patch.object(app.Lane, 'run_screen_size', lambda lane, multi: []), \
                mock.patch.object(app.Lane, 'run_sandbox', lambda lane: []), \
                mock.patch.object(app.Lane, 'run_switch_monitor', lambda lane: ['Mirror never applied']), \
                mock.patch.object(app.Lane, 'run_scale_mixed', lambda lane: []):
            app.run(guest, lambda: guest, out, lambda gate, ok, desc: recorded.append((gate, ok, desc)), 'unused')
        self.assertEqual([gate for gate, _, _ in recorded], list(app.GATES))
        self.assertEqual(recorded[-2], ('V-SWITCH-MONITOR', False, 'Mirror never applied'))
        self.assertEqual(recorded[-1][0:2], ('V-SCALE-MIXED', True))


class Gtk3PortalGate(unittest.TestCase):
    def test_gtk3_picker_passes_when_caller_is_gtk3_and_all_outcomes_succeed(self):
        clock = Clock()
        parent_id, child_id = 10, 20
        bystander_id = 11
        token_counter = {'clicks': 1, 'keys': 1, 'dialog_open': False, 'responses': []}
        state_client = {
            'role': 'gtk3', 'toolkit': 'gtk3', 'gtk_version': [3, 24, 49],
            'pid': 1001, 'uid': 1000, 'app_id': 'org.tuna.VmPicker.Gtk3.n1',
            'mapped': True, 'active': True, 'allocation': [1100, 700],
            'button_allocation': [1100, 700], 'xid': None, 'handle': 'wayland:h1',
            'clicks': 0, 'keys': 0, 'requests': [], 'responses': [], 'errors': [],
        }
        bystander_client = {
            'role': 'bystander', 'toolkit': 'gtk4', 'gtk_version': [4, 14, 0],
            'pid': 1002, 'uid': 1000, 'app_id': 'org.tuna.VmPicker.Bystander.n2',
            'mapped': True, 'active': False, 'allocation': [640, 420],
            'button_allocation': [640, 420], 'xid': None, 'handle': None,
            'clicks': 0, 'keys': 0, 'requests': [], 'responses': [], 'errors': [],
        }
        armed = {}
        parent_win = {'id': parent_id, 'app_id': state_client['app_id'], 'rect': [90, 50, 1100, 700]}
        child_win = {'id': child_id, 'app_id': 'org.gnome.Nautilus', 'parent_window_id': parent_id,
                     'rect': [290, 150, 700, 500]}

        class FakeQmp:
            def click(self, x, y):
                if token_counter['dialog_open']:
                    return  # modal blocks exposed parent clicks
                state_client['clicks'] += 1
                if armed.get('active'):
                    armed['active'] = False
                    token_counter['dialog_open'] = True

            def keys(self, *keys):
                if token_counter['dialog_open']:
                    if keys == ('esc',):
                        token_counter['dialog_open'] = False
                        state_client['responses'].append({'response': 1, 'uris': []})
                    elif keys == ('ret',):
                        token_counter['dialog_open'] = False
                        state_client['responses'].append({
                            'response': 0, 'uris': [f"file://{armed['destination']}"],
                        })
                else:
                    state_client['keys'] += 1

            def frame(self, path):
                pass

        class FakeAgent:
            def run(self, action, *args, timeout=60):
                if action == 'app-picker-start':
                    return {'client': dict(state_client if args[0] == 'gtk3' else bystander_client)}
                if action == 'app-picker-state':
                    role = args[0]
                    if role == 'bystander':
                        return {'client': dict(bystander_client), 'window': {'id': bystander_id}, 'scene': {}}
                    windows = [dict(parent_win)]
                    focused = parent_id
                    if token_counter['dialog_open']:
                        windows.append(dict(child_win))
                        focused = child_id
                    return {'client': copy.deepcopy(state_client), 'window': dict(parent_win),
                            'scene': {'focused': focused, 'windows': windows}}
                if action == 'app-picker-arm':
                    role, _key, method, token = args
                    dest = f'/home/tuna-test/tuna-vm-picker-{token}.txt'
                    armed.update({'active': True, 'method': method, 'token': token, 'destination': dest,
                                  'caller_key': _key})
                    return {'armed': {'method': method, 'token': token}, 'destination': dest}
                if action == 'app-picker-file':
                    return {'path': armed['destination'], 'exists': True,
                            'owner_uid': 1000,
                            'content': f"tuna-vm-picker {armed['caller_key']} {armed['token']}\n"}
                if action == 'app-picker-stop':
                    return {'stopped': 1001 if args[0] == 'gtk3' else 1002}
                raise AssertionError(action)

            def close(self):
                pass

        qmp, agent = FakeQmp(), FakeAgent()
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(qmp, lambda: agent, out, None, 'unix:path=/unused')
            failures = lane.run_picker('gtk3')
            lane.close()
            evidence = json.loads((Path(out) / 'app-integration/picker-gtk3.json').read_text())
        self.assertEqual(failures, [])
        self.assertEqual(evidence['role'], 'gtk3')
        self.assertEqual(len(evidence['cases']), 4)

    def test_gtk3_picker_rejects_non_gtk3_caller(self):
        clock = Clock()
        agent = FakeGtk4Agent()
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, 'time', clock):
            lane = app.Lane(FakeNoopQmp(), lambda: agent, out, None, 'unix:path=/unused')
            failures = lane.run_picker('gtk3')
            lane.close()
        self.assertTrue(any('did not run GTK 3' in f for f in failures), failures)

    def test_guest_picker_and_app_integration_accept_gtk3_role(self):
        root = Path(__file__).resolve().parents[2]
        picker = (root / 'packaging/marlin/vm-lane/tuna-vm-picker').read_text()
        probe = (root / 'packaging/marlin/vm-lane/tuna-vm-app-integration').read_text()
        container = (root / 'packaging/marlin/vm-lane/Containerfile').read_text()
        self.assertIn('"gtk3"', picker)
        self.assertIn('WaylandWindow', picker)
        self.assertIn('"gtk3"', probe)
        self.assertIn('tuna_picker_gtk3.py', container)
        self.assertIn('gtk3', container)


class FakeNoopQmp:
    def click(self, *_):
        pass

    def keys(self, *_):
        pass

    def frame(self, *_):
        pass


class FakeGtk4Agent:
    def run(self, action, *args, timeout=60):
        if action == 'app-picker-start':
            return {'client': {'role': args[0], 'toolkit': 'gtk4', 'gtk_version': [4, 14, 0],
                               'allocation': [1100, 700], 'clicks': 0, 'keys': 0, 'responses': [], 'errors': []}}
        if action == 'app-picker-state':
            role = args[0]
            if role == 'bystander':
                return {'client': {'clicks': 0, 'keys': 0}, 'window': {'id': 2}, 'scene': {}}
            return {'client': {'role': 'gtk3', 'toolkit': 'gtk4', 'gtk_version': [4, 14, 0],
                               'allocation': [1100, 700], 'clicks': 0, 'keys': 0, 'responses': [], 'errors': []},
                    'window': {'id': 1, 'rect': [90, 50, 1100, 700]},
                    'scene': {'focused': 99, 'windows': [{'id': 1, 'rect': [90, 50, 1100, 700]}]}}
        if action == 'app-picker-stop':
            return {'stopped': 1}
        raise AssertionError(action)

    def close(self):
        pass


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


if __name__ == '__main__':
    unittest.main()
