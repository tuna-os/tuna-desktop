#!/usr/bin/python3
"""Unit tests for the dual-GPU second-compositor explicit-sync VM proof."""
import base64
import copy
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts/lib'))
import explicit_sync_vm as host

spec = importlib.util.spec_from_file_location(
    'explicit_sync_guest', ROOT / 'scripts/lib/tuna-explicit-sync-guest.py')
guest = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guest)

ADMITTED_PROOF_FILES = (
    ('client_sha256', '/usr/libexec/tuna-explicit-sync-client'),
    ('protocol_xml_hash_list_sha256', '/usr/share/tuna-explicit-sync/protocol-xml.sha256'),
    ('protocol_source_sha256', '/usr/share/tuna-explicit-sync/protocol-source.json'),
)


def make_ppm(rgb):
    return f'P6\n64 64\n255\n'.encode() + bytes(rgb) * (64 * 64)


def make_image():
    image = {
        'schema': 1,
        'commit': 'a' * 40,
        'image_id': 'sha256:' + 'b' * 64,
        'package_sha256': 'c' * 64,
        'member_sha256': {
            '/usr/bin/tuna-compositor': 'd' * 64,
            '/usr/bin/tuna-shell-gtk': 'e' * 64,
        },
    }
    image['member_sha256'].update({
        path: hashlib.sha256(path.encode()).hexdigest() for _, path in ADMITTED_PROOF_FILES
    })
    return image


def make_guest_state(nonce, image, owner, proof_pid=234, seatd_pid=233):
    lock_bytes = (ROOT / 'Cargo.lock').read_bytes()
    package = next(row for row in tomllib.loads(lock_bytes.decode())['package']
                   if row['name'] == 'wayland-protocols')
    guest_helper_sha = hashlib.sha256((ROOT / 'scripts/lib/tuna-explicit-sync-guest.py').read_bytes()).hexdigest()
    state = {
        'schema': 1,
        'nonce': nonce,
        'compositor': {
            'pid': owner['pid'],
            'start_ticks': owner['start_ticks'],
            'uid': owner['uid'],
            'executable': '/usr/bin/tuna-compositor',
            'executable_identity': [1, 2, 3, 4, 5],
            'sha256': image['member_sha256']['/usr/bin/tuna-compositor'],
        },
        'backend': 'drm',
        'shell_sha256': image['member_sha256']['/usr/bin/tuna-shell-gtk'],
        'guest_helper_sha256': guest_helper_sha,
        'protocol_source': {
            'cargo_lock_sha256': hashlib.sha256(lock_bytes).hexdigest(),
            'package': package['name'],
            'version': package['version'],
            'registry_package_sha256': package['checksum'],
            'verified_registry_archive_sha256': package['checksum'],
        },
        'system': {
            'kernel_release': '7.0.0-arch1-1',
            'machine': 'x86_64',
            'packages': {
                'mesa': '1:25.0-1',
                'libdrm': '2.4.124-1',
                'wayland': '1.23.0-1',
                'tuna-desktop': '1.0.0-1',
                'seatd': '0.9.1-1',
            },
        },
        'display_instance': {
            'compositor': {
                'pid': owner['pid'],
                'start_ticks': owner['start_ticks'],
                'uid': owner['uid'],
                'executable': '/usr/bin/tuna-compositor',
                'sha256': image['member_sha256']['/usr/bin/tuna-compositor'],
            },
            'backend': 'drm',
            'gpu': {
                'card': '/dev/dri/card0',
                'driver': 'bochs-drm',
                'boot_vga': '1',
                'held_drm_fds': ['/dev/dri/card0'],
            },
            'kms_state': [{'connector': 'card0-Virtual-1', 'status': 'connected', 'enabled': 'enabled'}],
            'socket': {'path': '/run/user/1000/tuna-nested-123', 'inode': 11, 'uid': 1000},
            'client': {'role': 'display-session', 'session_uid': 1000},
        },
        'proof_instance': {
            'compositor': {
                'pid': proof_pid,
                'start_ticks': 999,
                'uid': owner['uid'],
                'executable': '/usr/bin/tuna-compositor',
                'sha256': image['member_sha256']['/usr/bin/tuna-compositor'],
            },
            'seatd': {'pid': seatd_pid, 'start_ticks': 998, 'uid': 0, 'executable': '/usr/bin/seatd'},
            'backend': 'drm',
            'drm_device_env': '/dev/dri/card1',
            'socket_name': 'tuna-syncobj-proof',
            'runtime_dir': '/run/tuna-explicit-sync-proof/nonce/proof/run',
            'shell_bin': '/usr/bin/tuna-shell-gtk',
            'gpu': {
                'card': '/dev/dri/card1',
                'driver': 'virtio_gpu',
                'render_node': '/dev/dri/renderD128',
                'render_driver': 'virtio_gpu',
                'held_drm_fds': ['/dev/dri/card1', '/dev/dri/renderD128'],
            },
            'kms_state_before': [{'connector': 'card1-Virtual-1', 'status': 'connected', 'enabled': 'disabled'}],
            'kms_state': [{'connector': 'card1-Virtual-1', 'status': 'connected', 'enabled': 'enabled'}],
            'drm_output_log': 'tuna-compositor: drm: output Virtual-1 1280x800 at 0,0 scale 1 transform Normal',
            'explicit_sync_log': 'tuna-compositor: explicit sync (linux-drm-syncobj v1) on /dev/dri/renderD128',
            'socket': {'path': '/run/tuna-explicit-sync-proof/nonce/proof/run/tuna-syncobj-proof',
                       'inode': 22, 'uid': 1000},
            'ready': True,
        },
        'cases': {},
        'active': None,
        'complete': False,
    }
    for key, path in ADMITTED_PROOF_FILES:
        state[key] = image['member_sha256'][path]
    return state


class HostTransportBoundaries(unittest.TestCase):
    def exercise(self, uncertain, uninitialized=False):
        with tempfile.TemporaryDirectory() as directory:
            calls = []
            acquisitions = []

            class Agent:
                guest_exec_state = 'none'
                closed = False

                def run(self, action, operation, raw, *, timeout):
                    calls.append((action, operation, json.loads(raw), timeout))
                    if operation == 'init':
                        self.guest_exec_state = 'unknown' if uncertain else 'none'
                        raise TimeoutError('test finite request failure')
                    if uninitialized and operation == 'cleanup':
                        raise RuntimeError('guest lifecycle explicit-sync failed (exit=1): {"message": "initialize did not complete"}')
                    return {'active': None, 'cases': {}, 'proof_instance_cleanup': {'compositor_reaped': True, 'seatd_reaped': True}}

                def close(self):
                    self.closed = True

            agents = []

            def factory(*, deadline):
                acquisitions.append(deadline)
                agent = Agent()
                agents.append(agent)
                return agent

            class Vm:
                def poll(self):
                    return None

            image = make_image()
            inventory = {'session_uid': 1000, 'processes': [
                {'pid': 123, 'uid': 1000, 'start_ticks': 456, 'executable': 'tuna-compositor'}]}
            before = time.monotonic()
            with self.assertRaises((RuntimeError, TimeoutError)):
                host.run(None, factory, directory, image, inventory, Vm())
            receipt = json.loads((Path(directory) / 'explicit-sync/receipt.json').read_text())
            self.assertFalse(receipt['complete'])
            self.assertEqual(receipt['image_admission'], image)
            self.assertTrue(all(agent.closed for agent in agents))
            self.assertTrue(all(0 < call[3] <= 7 for call in calls))
            self.assertTrue(all(before < end <= time.monotonic() + 7 for end in acquisitions))
            self.assertTrue(all(call[0] == 'explicit-sync' for call in calls))
            self.assertEqual(set(calls[0][2]), {'nonce', 'pid', 'uid', 'start_ticks', 'sha256'})
            return calls, receipt

    def test_unknown_action_departure_never_opens_a_cleanup_stream(self):
        calls, receipt = self.exercise(True)
        self.assertEqual([call[1] for call in calls], ['init'])
        self.assertIn('departure unconfirmed', receipt['cleanup_failure'])

    def test_known_terminal_failure_still_runs_finite_cleanup(self):
        calls, receipt = self.exercise(False)
        self.assertEqual([call[1] for call in calls], ['init', 'file', 'cleanup'])
        self.assertNotIn('cleanup_failure', receipt)

    def test_cleanup_after_failed_init_is_not_a_second_failure(self):
        calls, receipt = self.exercise(False, uninitialized=True)
        self.assertEqual([call[1] for call in calls], ['init', 'file', 'cleanup'])
        self.assertNotIn('cleanup_failure', receipt)
        self.assertIn('test finite request failure', receipt['failure'])


class SecondCompositorDisambiguation(unittest.TestCase):
    def run_mocked(self, mutate_state=None, mutate_file=None, hw_cursor=None, destination=None):
        image = make_image()
        owner = {'pid': 123, 'uid': 1000, 'start_ticks': 456, 'executable': 'tuna-compositor'}
        inventory = {'session_uid': 1000, 'processes': [owner]}
        state_box = {}
        files = {
            ('_proof', 'proof-compositor.log'): b'tuna-compositor: explicit sync (linux-drm-syncobj v1) on /dev/dri/renderD128\n',
            ('_proof', 'seatd.log'): b'',
        }

        def case_events(case, peer_pid):
            rows = [
                {'event': 'wayland-peer', 'pid': peer_pid, 'uid': 1000},
                {'event': 'device', 'path': '/dev/dri/renderD128', 'driver': 'virtio_gpu', 'timeline': True, 'eventfd': True},
                {'event': 'graphics', 'egl_vendor': 'Mesa Project', 'egl_version': '1.5',
                 'gl_vendor': 'Mesa', 'gl_renderer': 'virgl (llvmpipe)', 'gl_version': 'OpenGL ES 3.2', 'client_compiler': 'gcc'},
            ]
            if case == 'ordering':
                for name in host.CHECKPOINTS:
                    rows.append({'event': 'checkpoint', 'name': name, 'rgb': [0, 0, 0]})
                for name in ('red', 'green', 'blue'):
                    rows.append({'event': 'presented', 'name': name})
                for point in (2, 2, 4):
                    rows.append({'event': 'release', 'point': point})
            rows.append({'event': 'case-pass', 'case': case})
            return ''.join(json.dumps(row) + '\n' for row in rows).encode()

        class Agent:
            guest_exec_state = 'none'

            def run(self, action, operation, raw, *, timeout):
                args = json.loads(raw)
                if operation == 'init':
                    state = make_guest_state(args['nonce'], image, owner)
                    if mutate_state:
                        mutate_state(state)
                    state_box['state'] = state
                    return copy.deepcopy(state)
                state = state_box['state']
                if operation == 'state':
                    return copy.deepcopy(state)
                if operation == 'start':
                    case = args['case']
                    attempt = hashlib.md5(case.encode()).hexdigest()
                    state['active'] = {'case': case, 'attempt': attempt}
                    peer_pid = state['proof_instance']['compositor']['pid']
                    files[(case, 'events.jsonl')] = case_events(case, peer_pid)
                    files[(case, 'stderr.log')] = b''
                    if case == 'ordering':
                        files[(case, 'producer-red.ppm')] = make_ppm((240, 16, 16))
                        files[(case, 'producer-green.ppm')] = make_ppm((16, 240, 16))
                        files[(case, 'producer-blue.ppm')] = make_ppm((16, 16, 240))
                    elif case == 'legacy-v3':
                        files[(case, 'producer-legacy-v3-red.ppm')] = make_ppm((240, 16, 16))
                    state['cases'][case] = {
                        'attempt': attempt,
                        'finished': True,
                        'client_reaped': True,
                        'exit_code': 0,
                        'client': {'pid': 500, 'uid': 1000, 'executable': '/usr/libexec/tuna-explicit-sync-client'},
                        'wayland_peer': {'event': 'wayland-peer', 'pid': peer_pid, 'uid': 1000},
                        'device': {'driver': 'virtio_gpu'},
                        'graphics': {'gl_renderer': 'virgl (llvmpipe)'},
                    }
                    return copy.deepcopy(state)
                if operation == 'finish':
                    case = state['active']['case']
                    state['cases'][case]['worker_departed'] = True
                    state['active'] = None
                    if len(state['cases']) == len(host.CASES):
                        state['complete'] = True
                    return copy.deepcopy(state)
                if operation == 'hw-cursor':
                    return hw_cursor or {'display': {'flag': None}, 'proof': {'flag': None}}
                if operation == 'cleanup':
                    state['active'] = None
                    state['proof_instance_cleanup'] = {
                        'compositor_reaped': True,
                        'seatd_reaped': True,
                        'seatd_socket_present': False,
                    }
                    return copy.deepcopy(state)
                if operation == 'file':
                    key = (args['case'], args['name'])
                    if key not in files:
                        return {'missing': True}
                    blob = mutate_file(key, files[key]) if mutate_file else files[key]
                    chunk = blob[args['offset']:args['offset'] + 32768]
                    return {'data': base64.b64encode(chunk).decode(), 'size': len(blob)}
                raise AssertionError('unexpected operation ' + operation)

            def close(self):
                pass

        class Vm:
            def poll(self):
                return None

        with tempfile.TemporaryDirectory() as directory:
            try:
                host.run(None, lambda *, deadline: Agent(), directory, image, inventory, Vm())
            finally:
                if destination is not None:
                    destination.update(
                        {path.name: path.read_text() for path in (Path(directory) / 'explicit-sync').glob('hw-cursor.json')})
            return json.loads((Path(directory) / 'explicit-sync/receipt.json').read_text())

    def test_dual_instance_receipt_disambiguates_display_and_proof_compositors(self):
        receipt = self.run_mocked()
        self.assertTrue(receipt['complete'])
        self.assertEqual(receipt['gpu_profile'], 'std-vga-plus-virtio-gl-render-v4')
        self.assertNotEqual(receipt['display_instance']['compositor']['pid'],
                            receipt['proof_instance']['compositor']['pid'])
        self.assertEqual(receipt['display_instance']['gpu']['driver'], 'bochs-drm')
        self.assertEqual(receipt['proof_instance']['gpu']['driver'], 'virtio_gpu')
        self.assertNotEqual(receipt['display_instance']['socket']['path'],
                            receipt['proof_instance']['socket']['path'])
        self.assertEqual(set(receipt['cases']), set(host.CASES))
        self.assertTrue(all(row['wayland_peer']['pid'] == receipt['proof_instance']['compositor']['pid']
                            for row in receipt['cases'].values()))

    @staticmethod
    def hw_sample(threads=('tuna-compositor', 'tuna-input'), log=''):
        return {'flag': '1', 'pid': 7, 'threads': list(threads), 'log': log}

    def test_without_the_flag_no_hw_cursor_artifact_is_written(self):
        written = {}
        self.assertTrue(self.run_mocked(destination=written)['complete'])
        self.assertEqual(written, {})

    def test_with_the_flag_both_compositors_are_checked_and_recorded(self):
        written = {}
        sample = {'display': self.hw_sample(), 'proof': self.hw_sample()}
        self.assertTrue(self.run_mocked(hw_cursor=sample, destination=written)['complete'])
        record = json.loads(written['hw-cursor.json'])
        self.assertEqual(record['display']['lifecycle'], 'native-explicit-sync-display')
        self.assertEqual(record['proof']['lifecycle'], 'native-explicit-sync-proof')
        self.assertEqual((record['display']['problems'], record['proof']['problems']), ([], []))

    def test_a_compositor_without_the_thread_or_the_flag_fails_the_leg(self):
        refused = 'tuna-compositor: drm: Virtual-1: cursor plane show: No such device; drawing the cursor'
        for sample, display_is_healthy in (
                ({'display': self.hw_sample(), 'proof': self.hw_sample(threads=('tuna-compositor',))}, True),
                ({'display': self.hw_sample(), 'proof': self.hw_sample(log=refused)}, True),
                ({'display': self.hw_sample(threads=('tuna-compositor',)), 'proof': self.hw_sample()}, False),
                ({'display': self.hw_sample(), 'proof': {'flag': None}}, True)):
            written = {}
            with self.subTest(sample=sample), self.assertRaisesRegex(RuntimeError, 'TUNA_HW_CURSOR=1 did not reach'):
                self.run_mocked(hw_cursor=sample, destination=written)
            self.assertIn('hw-cursor.json', written)
            record = json.loads(written['hw-cursor.json'])
            # The proof compositor's failures stay out of the display's own record.
            self.assertEqual(record['display']['problems'] == [], display_is_healthy)
            self.assertFalse(any('proof compositor' in problem for problem in record['display']['problems']))

    def test_the_display_compositor_on_std_vga_may_log_a_refused_plane_call(self):
        # bochs-drm has no cursor plane: the refusal is the composited cursor
        # taking over, so it is recorded, not failed. The virtio-gpu proof
        # compositor has a plane and still must log none.
        refused = 'tuna-compositor: drm: Virtual-1: cursor plane show: No such device; drawing the cursor'
        written = {}
        sample = {'display': self.hw_sample(log=refused), 'proof': self.hw_sample()}
        self.assertTrue(self.run_mocked(hw_cursor=sample, destination=written)['complete'])
        record = json.loads(written['hw-cursor.json'])
        self.assertEqual(record['display']['refused'], [refused])
        self.assertEqual((record['display']['problems'], record['proof']['problems']), ([], []))
        self.assertNotIn('refused', record['proof'])

    def test_rejects_proof_sharing_display_pid_card_or_socket(self):
        for mutator in (
            lambda s: s['proof_instance']['compositor'].update(pid=123),
            lambda s: s['proof_instance']['gpu'].update(card='/dev/dri/card0'),
            lambda s: s['proof_instance']['socket'].update(path=s['display_instance']['socket']['path']),
            lambda s: s['proof_instance']['kms_state'][0].update(enabled='disabled'),
        ):
            with self.subTest(mutator=mutator), self.assertRaises(RuntimeError):
                self.run_mocked(mutate_state=mutator)


class CompositorBackendResolution(unittest.TestCase):
    """The installed session launches tuna-compositor without --backend, so
    the default auto resolves to DRM exactly when no host display is set."""

    def backend(self, arguments, **environment):
        env = {key: value for key, value in os.environ.items()
               if key not in ('WAYLAND_DISPLAY', 'DISPLAY')}
        env.update(environment)
        child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)', *arguments],
                                 env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                if b'time.sleep' in Path('/proc', str(child.pid), 'cmdline').read_bytes():
                    break
                time.sleep(0.01)
            return guest.backend(child.pid)
        finally:
            child.kill()
            child.wait()

    def test_default_auto_is_drm_without_a_host_display(self):
        self.assertTrue(self.backend([]))
        self.assertTrue(self.backend(['--backend', 'auto']))
        self.assertTrue(self.backend(['--backend=auto'], WAYLAND_DISPLAY=''))

    def test_a_host_display_makes_auto_nested(self):
        self.assertFalse(self.backend([], WAYLAND_DISPLAY='wayland-0'))
        self.assertFalse(self.backend(['--backend', 'auto'], DISPLAY=':0'))

    def test_explicit_choices_are_honoured(self):
        self.assertTrue(self.backend(['--backend', 'drm'], WAYLAND_DISPLAY='wayland-0'))
        self.assertTrue(self.backend(['--backend=kms'], DISPLAY=':0'))
        self.assertFalse(self.backend(['--backend', 'winit']))
        self.assertFalse(self.backend(['--backend=nested']))


class DrmInventoryAndSchemas(unittest.TestCase):
    def test_drm_inventory_disambiguates_bochs_and_virtio_devices(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bochs_dev = root / 'devices/pci0/drm_bochs'
            virtio_dev = root / 'devices/virtio0'
            (root / 'drivers/bochs-drm').mkdir(parents=True)
            (root / 'drivers/virtio_gpu').mkdir(parents=True)
            bochs_dev.mkdir(parents=True)
            virtio_dev.mkdir(parents=True)
            (bochs_dev / 'boot_vga').write_text('1\n')
            (bochs_dev / 'driver').symlink_to(root / 'drivers/bochs-drm')
            (virtio_dev / 'driver').symlink_to(root / 'drivers/virtio_gpu')

            sysfs = root / 'class_drm'
            sysfs.mkdir()
            (sysfs / 'card0/device').parent.mkdir()
            (sysfs / 'card0/device').symlink_to(bochs_dev)
            (sysfs / 'card0-Virtual-1').mkdir()
            (sysfs / 'card0-Virtual-1/status').write_text('connected\n')
            (sysfs / 'card0-Virtual-1/enabled').write_text('enabled\n')

            (sysfs / 'card1/device').parent.mkdir()
            (sysfs / 'card1/device').symlink_to(virtio_dev)
            (sysfs / 'card1-Virtual-1').mkdir()
            (sysfs / 'card1-Virtual-1/status').write_text('connected\n')
            (sysfs / 'card1-Virtual-1/enabled').write_text('disabled\n')

            (sysfs / 'renderD128/device').parent.mkdir()
            (sysfs / 'renderD128/device').symlink_to(virtio_dev)

            inventory = guest.drm_inventory(sysfs)
            self.assertEqual(inventory['virtio_card']['dev_path'], '/dev/dri/card1')
            self.assertEqual(inventory['virtio_render']['dev_path'], '/dev/dri/renderD128')
            self.assertEqual([c['driver'] for c in inventory['cards']], ['bochs-drm', 'virtio_gpu'])

    def test_drm_inventory_reads_virtio_gpu_through_virtio_pci_bus_driver(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bochs_dev = root / 'devices/pci0/drm_bochs'
            pci_dev = root / 'devices/pci0000:00/0000:00:03.0/0000:01:00.0'
            virtio_dev = pci_dev / 'virtio0'
            (root / 'drivers/bochs-drm').mkdir(parents=True)
            (root / 'drivers/virtio-pci').mkdir(parents=True)
            (root / 'drivers/virtio_gpu').mkdir(parents=True)
            bochs_dev.mkdir(parents=True)
            virtio_dev.mkdir(parents=True)
            (bochs_dev / 'boot_vga').write_text('1\n')
            (bochs_dev / 'driver').symlink_to(root / 'drivers/bochs-drm')
            (pci_dev / 'driver').symlink_to(root / 'drivers/virtio-pci')
            (virtio_dev / 'driver').symlink_to(root / 'drivers/virtio_gpu')

            sysfs = root / 'class_drm'
            sysfs.mkdir()
            (sysfs / 'card0/device').parent.mkdir()
            (sysfs / 'card0/device').symlink_to(bochs_dev)
            (sysfs / 'card0-Virtual-1').mkdir()
            (sysfs / 'card0-Virtual-1/status').write_text('connected\n')
            (sysfs / 'card0-Virtual-1/enabled').write_text('enabled\n')

            (sysfs / 'card1/device').parent.mkdir()
            (sysfs / 'card1/device').symlink_to(pci_dev)
            (sysfs / 'card1-Virtual-2').mkdir()
            (sysfs / 'card1-Virtual-2/status').write_text('connected\n')
            (sysfs / 'card1-Virtual-2/enabled').write_text('enabled\n')

            (sysfs / 'renderD128/device').parent.mkdir()
            (sysfs / 'renderD128/device').symlink_to(pci_dev)

            inventory = guest.drm_inventory(sysfs)
            self.assertEqual(inventory['virtio_card']['dev_path'], '/dev/dri/card1')
            self.assertEqual(inventory['virtio_render']['dev_path'], '/dev/dri/renderD128')
            self.assertEqual([c['driver'] for c in inventory['cards']], ['bochs-drm', 'virtio_gpu'])
            self.assertEqual(inventory['renders'][0]['driver'], 'virtio_gpu')

    def test_drm_inventory_virtio_pci_without_virtio_child_fails_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            pci_dev = root / 'devices/pci0000:00/0000:00:03.0/0000:01:00.0'
            (root / 'drivers/virtio-pci').mkdir(parents=True)
            pci_dev.mkdir(parents=True)
            (pci_dev / 'driver').symlink_to(root / 'drivers/virtio-pci')

            sysfs = root / 'class_drm'
            sysfs.mkdir()
            (sysfs / 'card0/device').parent.mkdir()
            (sysfs / 'card0/device').symlink_to(pci_dev)

            with self.assertRaises(RuntimeError) as caught:
                guest.drm_inventory(sysfs)
            self.assertIn('expected one virtio_gpu DRM card, found 0', str(caught.exception))
            self.assertEqual(caught.exception.inventory['cards'][0]['driver'], 'virtio-pci')
            self.assertEqual(caught.exception.inventory['counts'], 'cards=1 renders=0 virtio_cards=0')

    def test_guest_request_validates_strict_schemas(self):
        nonce = 'a' * 32
        self.assertEqual(guest.request('state', json.dumps({'nonce': nonce})), {'nonce': nonce})
        self.assertEqual(guest.request('file', json.dumps(
            {'nonce': nonce, 'case': '_proof', 'name': 'proof-compositor.log', 'offset': 0}))['case'], '_proof')
        with self.assertRaises(ValueError):
            guest.request('file', json.dumps(
                {'nonce': nonce, 'case': '_proof', 'name': 'state.json', 'offset': 0}))
        with self.assertRaises(ValueError):
            guest.request('ack', json.dumps({'nonce': nonce}))

    def test_guest_shell_is_a_binary_the_package_installs_and_admission_hashes(self):
        # tuna-shell-host is a library crate the package builds but never
        # installs; the native fixture image ships tuna-shell-gtk.
        pkgbuild = (ROOT / 'packaging/arch/PKGBUILD').read_text()
        installed = pkgbuild.split('for bin in tuna-compositor tuna-session', 1)[1].split(';', 1)[0]
        shell = guest.SHELL_BIN
        self.assertEqual(shell.parent, Path('/usr/bin'))
        self.assertIn(shell.name, installed.split())
        containerfile = (ROOT / 'packaging/marlin/vm-lane/Containerfile.explicit-sync').read_text()
        self.assertIn(f'test -x {shell}', containerfile)
        sys.path.insert(0, str(ROOT / 'scripts/lib'))
        import vm_strip_image
        self.assertIn(str(shell), vm_strip_image.inspection_program('explicit-sync'))


class StageReportTests(unittest.TestCase):
    def load(self):
        from importlib.machinery import SourceFileLoader
        return SourceFileLoader('stage', str(ROOT / 'scripts/tuna-explicit-sync-stage')).load_module()

    def drm_failure_line(self, virtio_card_count):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = root / 'drivers/virtio_gpu'
            driver.mkdir(parents=True)
            sysfs = root / 'class_drm'
            for index in range(virtio_card_count):
                device = root / f'devices/virtio{index}'
                device.mkdir(parents=True)
                (device / 'driver').symlink_to(driver)
                card = sysfs / f'card{index}'
                card.mkdir(parents=True)
                (card / 'device').symlink_to(device)
            with self.assertRaises(RuntimeError) as caught:
                guest.drm_inventory(sysfs)
            record = guest.failure_record(caught.exception)
            return f"V-SYNCOBJ fail {record['message']}\n"

    def report_slug(self, stage, stage_text, assertions=None):
        import contextlib
        import io
        with tempfile.TemporaryDirectory() as directory:
            if stage_text:
                Path(directory, 'explicit-sync-stage.txt').write_text(stage_text)
            if assertions is not None:
                Path(directory, 'assertions.txt').write_text(assertions)
            output = Path(directory, 'github-output')
            old = os.environ.get('GITHUB_OUTPUT')
            os.environ['GITHUB_OUTPUT'] = str(output)
            try:
                with contextlib.redirect_stdout(io.StringIO()) as buffer:
                    stage.report(directory, '')
            finally:
                if old is None:
                    os.environ.pop('GITHUB_OUTPUT', None)
                else:
                    os.environ['GITHUB_OUTPUT'] = old
            slug = output.read_text().strip().removeprefix('slug=')
            return slug, buffer.getvalue()

    def test_run_records_failing_stage_and_reason_and_keeps_exit_status(self):
        stage = self.load()
        with tempfile.TemporaryDirectory() as directory:
            code = stage.main(['--dir', directory, 'run', 'image-build', '--', 'sh', '-c',
                               'echo first; echo "test -x /usr/bin/x failed" >&2; exit 3'])
            self.assertEqual(code, 3)
            self.assertEqual(stage.main(['--dir', directory, 'run', 'lane', '--', 'true']), 0)
            lines = Path(directory, 'explicit-sync-stage.txt').read_text().splitlines()
            self.assertEqual(lines, ['stage=image-build status=fail reason=exit 3: test -x /usr/bin/x failed',
                                     'stage=lane status=ok reason='])

    def test_report_is_compact_and_names_stage_and_assertions(self):
        import contextlib
        import io
        stage = self.load()
        with tempfile.TemporaryDirectory() as directory:
            Path(directory, 'explicit-sync-stage.txt').write_text(
                'stage=lane status=fail reason=exit 1: tuna-vm-lane: FAILED V-SYNCOBJ\n')
            Path(directory, 'assertions.txt').write_text(
                'V-SESSION pass ok\n' + ''.join(f'V-X{i} fail broke {i}\n' for i in range(20))
                + 'V-SYNCOBJ fail admission lacks installed compositor/shell hash\n')
            buffer = io.StringIO()
            with contextlib.redirect_stdout(buffer):
                stage.report(directory, '')
            lines = [l for l in buffer.getvalue().splitlines()
                     if not l.startswith('::') and not l.startswith('explicit-sync slug=')]
            self.assertLessEqual(len(lines), 10)
            self.assertIn('stage=lane', lines[0])
            self.assertTrue(lines[-1].startswith('V-SYNCOBJ fail'))

    def test_report_falls_back_to_the_failed_step_outcome(self):
        import contextlib
        import io
        stage = self.load()
        with tempfile.TemporaryDirectory() as directory:
            buffer = io.StringIO()
            with contextlib.redirect_stdout(buffer):
                stage.report(directory, json.dumps({'a': {'outcome': 'success'}, 'bind-image': {'outcome': 'failure'}}))
            self.assertIn('stage=bind-image', buffer.getvalue())
            self.assertIn('no assertions.txt', buffer.getvalue())

    def report_output(self, stage, directory, steps='', summary=None):
        import contextlib
        import io
        buffer = io.StringIO()
        old = os.environ.pop('GITHUB_STEP_SUMMARY', None)
        if summary:
            os.environ['GITHUB_STEP_SUMMARY'] = summary
        try:
            with contextlib.redirect_stdout(buffer):
                stage.report(directory, steps)
        finally:
            os.environ.pop('GITHUB_STEP_SUMMARY', None)
            if old is not None:
                os.environ['GITHUB_STEP_SUMMARY'] = old
        return buffer.getvalue()

    def test_report_annotates_escapes_caps_and_summarises(self):
        stage = self.load()
        self.assertEqual(stage.escape('a%b\r\nc'), 'a%25b%0D%0Ac')
        with tempfile.TemporaryDirectory() as directory:
            stage.record(directory, 'image-build', 'fail', '100% bad')
            with open(os.path.join(directory, 'assertions.txt'), 'w') as stream:
                for index in range(20):
                    stream.write(f'A-{index} fail detail\n')
            summary = os.path.join(directory, 'summary.md')
            text = self.report_output(stage, directory, summary=summary)
            annotations = [l for l in text.splitlines() if l.startswith('::error title=explicit-sync stage::')]
            self.assertEqual(len(annotations), 8)
            self.assertEqual(len([l for l in text.splitlines()
                                  if not l.startswith('::') and not l.startswith('explicit-sync slug=')]), 8)
            self.assertIn('100%25 bad', annotations[0])
            with open(summary) as stream:
                self.assertEqual(stream.read().count('\n- `'), 8)

    def test_report_falls_back_to_steps_json_without_stage_file(self):
        stage = self.load()
        with tempfile.TemporaryDirectory() as directory:
            text = self.report_output(stage, directory, json.dumps({'bind-image': {'outcome': 'failure'}}))
            self.assertIn('::error title=explicit-sync stage::explicit-sync failed stage=bind-image', text)

    def test_report_slug_output_and_failure_directory(self):
        stage = self.load()
        long_stage = 'x' * 80
        cases = [
            ('stage=lane status=fail reason=r\n', 'V-A pass ok\nV-B fail no\nV-SYNCOBJ fail no\n', '', 'lane-V-B-no'),
            ('stage=lane status=fail reason=r\n', 'V-LIFECYCLE-X fail no\n', '', 'lane-V-LIFECYCLE-X-no'),
            ('stage=image-build status=fail reason=exit 2: no output\n', None, '', 'image-build-exit-2'),
            (None, None, json.dumps({'a': {'outcome': 'success'}, 'bind-image': {'outcome': 'failure'}}), 'bind-image'),
            (None, None, '', 'unknown'),
            (f'stage={long_stage} status=fail reason=exit 1: x\n', None, '', long_stage + '-exit-1'),
            ('stage=we!rd/st age status=fail reason=r\n', None, '', 'we-rd-st'),
        ]
        for stage_text, assertions, steps, expected in cases:
            with tempfile.TemporaryDirectory() as directory:
                if stage_text:
                    Path(directory, 'explicit-sync-stage.txt').write_text(stage_text)
                if assertions:
                    Path(directory, 'assertions.txt').write_text(assertions)
                output = os.path.join(directory, 'out.txt')
                failure = os.path.join(directory, 'failure')
                old = os.environ.get('GITHUB_OUTPUT')
                os.environ['GITHUB_OUTPUT'] = output
                try:
                    import contextlib
                    import io
                    with contextlib.redirect_stdout(io.StringIO()) as buffer:
                        self.assertEqual(stage.report(directory, steps, failure), 0)
                finally:
                    if old is None:
                        os.environ.pop('GITHUB_OUTPUT', None)
                    else:
                        os.environ['GITHUB_OUTPUT'] = old
                self.assertTrue(Path(output).read_text().startswith(f'slug={expected}'), (expected, Path(output).read_text()))
                printed = [l for l in buffer.getvalue().splitlines()
                           if not l.startswith('::') and not l.startswith('explicit-sync slug=')]
                self.assertEqual(Path(failure, 'report.txt').read_text().splitlines(), printed)
                self.assertEqual(buffer.getvalue().splitlines()[-1], f'explicit-sync slug={expected}')
                self.assertEqual(Path(failure, 'explicit-sync-stage.txt').exists(), bool(stage_text))
                self.assertEqual(Path(failure, 'assertions.txt').exists(), bool(assertions))

    def test_report_slug_includes_real_render_inventory_counts(self):
        stage = self.load()
        slug, output = self.report_slug(
            stage, 'stage=lane status=fail reason=exit 1: tuna-vm-lane failed\n',
            self.drm_failure_line(1))
        self.assertEqual(slug, 'lane-V-SYNCOBJ-render-found-0-cards-1-renders-0-virtio-1')
        self.assertEqual(output.splitlines()[-1], f'explicit-sync slug={slug}')

    def test_report_slug_includes_real_card_inventory_counts(self):
        stage = self.load()
        slug, _ = self.report_slug(
            stage, 'stage=lane status=fail reason=exit 1: tuna-vm-lane failed\n',
            self.drm_failure_line(2))
        self.assertEqual(slug, 'lane-V-SYNCOBJ-card-found-2-cards-2-renders-0-virtio-2')

    def test_report_slug_marks_initialize_incomplete(self):
        stage = self.load()
        slug, _ = self.report_slug(
            stage, 'stage=lane status=fail reason=exit 1: lane failed\n',
            'V-SYNCOBJ fail initialize did not complete\n')
        self.assertEqual(slug, 'lane-V-SYNCOBJ-initialize-incomplete')

    def test_report_slug_for_stage_exit_without_assertions_is_safe_and_capped(self):
        stage = self.load()
        stage_text = 'stage=' + ('a' * 120) + ' status=fail reason=exit 7: ' + ('b' * 120) + '\n'
        slug, _ = self.report_slug(stage, stage_text)
        self.assertEqual(len(slug), 100)
        self.assertRegex(slug, r'^[A-Za-z0-9-]+$')
        self.assertFalse(any(char in slug for char in ' :<>|*?/\\\r\n'))

    def test_run_failure_emits_annotation_immediately(self):
        import contextlib
        import io
        stage = self.load()
        with tempfile.TemporaryDirectory() as directory:
            buffer = io.StringIO()
            with contextlib.redirect_stdout(buffer):
                code = stage.run(directory, 'image-build', ['sh', '-c', 'echo 50% done >&2; exit 2'])
            self.assertEqual(code, 2)
            self.assertIn('::error title=explicit-sync image-build::exit 2: 50%25 done', buffer.getvalue())


class BuildReceiptHandoffTests(unittest.TestCase):
    def test_build_consumes_receipt_from_staged_artifact_root(self):
        protocols = (
            'stable/xdg-shell/xdg-shell.xml',
            'stable/presentation-time/presentation-time.xml',
            'stable/linux-dmabuf/linux-dmabuf-v1.xml',
            'staging/linux-drm-syncobj/linux-drm-syncobj-v1.xml',
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            staged = root / 'wayland-protocols'
            protocol_root = staged / 'protocols'
            for relative in protocols:
                path = protocol_root / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b'<protocol/>\n')
            receipt = {
                'file_sha256': {
                    'protocols/' + relative: hashlib.sha256(
                        (protocol_root / relative).read_bytes()).hexdigest()
                    for relative in protocols
                },
            }
            (staged / 'source.json').write_text(json.dumps(receipt))
            fake_bin = root / 'bin'
            fake_bin.mkdir()
            scanner = fake_bin / 'wayland-scanner'
            scanner.write_text(
                '#!/usr/bin/env python3\n'
                'from pathlib import Path\n'
                'import sys\n'
                'Path(sys.argv[-1]).write_text("generated")\n')
            scanner.chmod(0o755)
            pkg_config = fake_bin / 'pkg-config'
            pkg_config.write_text('#!/bin/sh\nexit 0\n')
            pkg_config.chmod(0o755)
            compiler = fake_bin / 'cc'
            compiler.write_text(
                '#!/usr/bin/env python3\n'
                'from pathlib import Path\n'
                'import sys\n'
                'Path(sys.argv[-1]).write_text("client")\n')
            compiler.chmod(0o755)
            output = root / 'out'
            environment = os.environ.copy()
            environment['PATH'] = str(fake_bin) + os.pathsep + environment['PATH']
            environment['WAYLAND_PROTOCOLS_DIR'] = str(staged)
            completed = subprocess.run(
                ['bash', str(ROOT / 'scripts/tuna-explicit-sync-build'), str(output)],
                env=environment, capture_output=True, text=True)
            self.assertEqual(completed.returncode, 0, completed.stderr)
            self.assertEqual(
                json.loads((output / 'protocol-source.json').read_text()), receipt)
            self.assertTrue((output / 'native-build.json').is_file())
            containerfile = (ROOT / 'packaging/marlin/vm-lane/Containerfile.explicit-sync').read_text()
            self.assertIn('COPY protocol-xml/wayland-protocols /build/protocols', containerfile)
            self.assertIn('WAYLAND_PROTOCOLS_DIR=/build/protocols', containerfile)


class RejectedImportReport(unittest.TestCase):
    """The client's failed-dmabuf case names what broke before it exits."""

    SOURCE = (ROOT / 'scripts/lib/tuna-explicit-sync-client.c').read_text()

    def report(self, fields, expired, connection_error):
        """Compile the client's own report function and return its output."""
        struct = re.search(r'^struct rejected_import \{.*?\};$', self.SOURCE, re.M | re.S)
        function = re.search(r'^static void report_rejected_import\(.*?^\}$', self.SOURCE, re.M | re.S)
        self.assertIsNotNone(struct)
        self.assertIsNotNone(function, 'the client has no rejected-import report')
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'report.c'
            source.write_text(
                '#include <stdbool.h>\n#include <stdio.h>\n'
                + struct.group() + '\n' + function.group() + '\n'
                + 'int main(void) { struct rejected_import result = {' + fields + '};\n'
                + f'report_rejected_import(&result, {expired}, {connection_error}); return 0; }}\n')
            binary = Path(directory) / 'report'
            subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror', str(source), '-o', str(binary)],
                           check=True)
            output = subprocess.run([str(binary)], check=True, capture_output=True, text=True).stdout
        self.assertTrue(output.endswith('\n'))
        return json.loads(output)

    def test_each_broken_part_is_named(self):
        base = {'event': 'case-fail', 'case': 'failed-dmabuf', 'done': False, 'failed': False,
                'created': False, 'deadline_expired': False, 'connection_error': 0}
        self.assertEqual(self.report('0', 'true', 0), {**base, 'deadline_expired': True})
        self.assertEqual(self.report('.done = true, .created = true', 'false', 0),
                         {**base, 'done': True, 'created': True})
        self.assertEqual(self.report('.done = true, .failed = true, .created = true', 'false', 0),
                         {**base, 'done': True, 'failed': True, 'created': True})
        self.assertEqual(self.report('0', 'false', 71), {**base, 'connection_error': 71})

    def test_report_precedes_the_unchanged_requirement(self):
        case = self.SOURCE.split('if (!strcmp(scenario, "failed-dmabuf")) {', 1)[1].split('case-pass', 1)[0]
        self.assertIn('dispatch_for(DEADLINE_MS, &result.done)', case)
        report = case.index('report_rejected_import(')
        requirement = case.index('REQUIRE(answered && result.failed && !result.created,')
        self.assertLess(report, requirement)
        self.assertIn('failed import must leave the real connection usable', case[requirement:])


class FailureRecordTests(unittest.TestCase):
    def test_guest_failure_record_passes_its_validator(self):
        import vm_guest_agent
        key, valid = vm_guest_agent.FAILURE_RECORDS['explicit-sync']
        self.assertIs(valid, vm_guest_agent.valid_explicit_sync_error)
        for error in (RuntimeError('x'), FileNotFoundError(2, 'gone'), KeyError('k'), ZeroDivisionError()):
            try:
                raise error
            except Exception as caught:
                record = guest.failure_record(caught)
            self.assertEqual(key, 'explicit_sync_error')
            self.assertTrue(valid(record), record)
        self.assertFalse(valid({**record, 'stage': 'state-read'}))
        self.assertFalse(valid({**record, 'extra': 1}))


class FailureMessageTests(unittest.TestCase):
    def setUp(self):
        import contextlib
        self.original_locked = guest.locked
        guest.locked = lambda directory: contextlib.nullcontext()  # needs root ownership otherwise

    def tearDown(self):
        guest.locked = self.original_locked

    def sysfs_without_render(self, root):
        virtio_dev = root / 'devices/virtio0'
        (root / 'drivers/virtio_gpu').mkdir(parents=True)
        virtio_dev.mkdir(parents=True)
        (virtio_dev / 'driver').symlink_to(root / 'drivers/virtio_gpu')
        sysfs = root / 'class_drm'
        (sysfs / 'card0').mkdir(parents=True)
        (sysfs / 'card0/device').symlink_to(virtio_dev)
        return sysfs

    def test_render_node_failure_message_reaches_validator(self):
        import vm_guest_agent
        key, valid = vm_guest_agent.FAILURE_RECORDS['explicit-sync']
        with tempfile.TemporaryDirectory() as directory:
            try:
                guest.drm_inventory(self.sysfs_without_render(Path(directory)))
            except RuntimeError as caught:
                error = caught
                record = guest.failure_record(caught)
        self.assertIn('expected one virtio_gpu render node, found 0', record['message'])
        self.assertIn('cards=1 renders=0 virtio_cards=1', record['message'])
        self.assertEqual(error.inventory['counts'], 'cards=1 renders=0 virtio_cards=1')
        self.assertTrue(valid(record), record)
        self.assertEqual(key, 'explicit_sync_error')

    def test_message_bounds_and_ascii_enforced(self):
        import vm_guest_agent
        valid = vm_guest_agent.valid_explicit_sync_error
        record = guest.failure_record(RuntimeError('x' * 500 + '\u00e9\n'))
        self.assertEqual(len(record['message']), 200)
        self.assertTrue(valid(record))
        self.assertEqual(guest.failure_record(RuntimeError('caf\u00e9\n'))['message'], 'caf??')
        self.assertFalse(valid({**record, 'message': 'x' * 201}))
        self.assertFalse(valid({**record, 'message': 'caf\u00e9'}))
        self.assertFalse(valid({**record, 'message': 'line\nbreak'}))
        self.assertFalse(valid({**record, 'message': 5}))

    def test_dispatch_after_failed_init_names_the_cause(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            nonce = 'b' * 32
            (root / nonce).mkdir()
            original = guest.ROOT
            guest.ROOT = root
            try:
                with self.assertRaisesRegex(RuntimeError, 'initialize did not complete'):
                    guest.dispatch('state', {'nonce': nonce})
                with self.assertRaisesRegex(RuntimeError, 'initialize did not complete'):
                    guest.dispatch('cleanup', {'nonce': nonce})
            finally:
                guest.ROOT = original

    def test_failed_init_inventory_is_readable_without_state(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            nonce = 'c' * 32
            (root / nonce).mkdir()
            error = RuntimeError('expected one virtio_gpu render node, found 0 (x)')
            error.inventory = {'cards': [], 'renders': [], 'counts': 'x'}
            original = guest.ROOT
            guest.ROOT = root
            try:
                guest.record_inventory_failure(root / nonce, error)
                part = guest.dispatch('file', {'nonce': nonce, 'case': '_proof',
                                               'name': guest.INVENTORY_FILE, 'offset': 0})
            finally:
                guest.ROOT = original
            data = json.loads(base64.b64decode(part['data']))
            self.assertEqual(data['counts'], 'x')
            self.assertIn('virtio_kernel_log', data)
            self.assertIn('explicit-sync-drm-inventory.json', guest.PROOF_LOGS)


class ProofRuntimeTests(unittest.TestCase):
    def test_every_socket_path_fits_a_unix_socket_address(self):
        runtime = guest.ROOT / ('a' * 32) / guest.PROOF_RUNTIME
        for name in (guest.PROOF_SOCKET_NAME, f'tuna-{guest.PROOF_SOCKET_NAME}.control'):
            self.assertLessEqual(len(str(runtime / name)), 107, name)

    def test_a_proof_process_that_is_gone_is_named(self):
        process = subprocess.Popen(['true'])
        process.wait()
        with self.assertRaisesRegex(RuntimeError, 'proof compositor exited'):
            guest.check_proof_alive({'proof_instance': {'compositor': {'pid': process.pid}}})


if __name__ == '__main__':
    unittest.main()
