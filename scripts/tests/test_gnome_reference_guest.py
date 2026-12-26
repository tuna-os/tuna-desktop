"""Guest helper regressions. Controlled Gio/AT-SPI data is NOT native qualification.

Process/filesystem tests use this machine's real kernel and temporary files;
none claims a stock GDM, GNOME, accessibility or physical-input runtime result.
"""
import base64
import copy
import gzip
import re
import hashlib
import importlib.machinery
import importlib.util
import io
import json
import os
from pathlib import Path
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import unittest
from types import SimpleNamespace
from unittest import mock

SOURCE = Path(__file__).resolve().parents[2] / 'packaging/marlin/vm-lane/tuna-vm-gnome-reference'
LOADER = importlib.machinery.SourceFileLoader('gnome_reference_guest', str(SOURCE))
SPEC = importlib.util.spec_from_loader(LOADER.name, LOADER)
GUEST = importlib.util.module_from_spec(SPEC)
LOADER.exec_module(GUEST)
NONCE = 'a' * 32


class Arguments(unittest.TestCase):
    def test_all_fixed_operations_and_finite_local_budget(self):
        for op in ('admit', 'prepare', 'observe', 'stop', 'file', 'overview', 'hw-cursor'):
            value = {'budget_s': 25}
            if op != 'file':
                value['profile'] = 'gnome'
            if op not in ('admit', 'hw-cursor'):
                value['nonce'] = NONCE
            if op == 'file':
                value['name'] = 'snapshot.json'
            self.assertGreater(GUEST.payload(op, value).remaining(), 0)
        for budget in (0, -1, 25.1, True, '20', float('nan'), float('inf')):
            with self.subTest(budget=budget), self.assertRaises(ValueError):
                GUEST.payload('admit', {'profile': 'gnome', 'budget_s': budget})

    def test_prepare_alone_gets_headroom_others_stay_capped(self):
        base = {'profile': 'gnome', 'nonce': NONCE}
        self.assertGreater(GUEST.payload('prepare', {**base, 'budget_s': 240}).remaining(), 0)
        with self.assertRaises(ValueError):
            GUEST.payload('prepare', {**base, 'budget_s': 241})
        with self.assertRaises(ValueError):
            GUEST.payload('observe', {**base, 'budget_s': 26})
        with self.assertRaises(ValueError):
            GUEST.payload('stop', {**base, 'budget_s': 60})
        with self.assertRaises(ValueError):
            GUEST.payload('overview', {**base, 'budget_s': 26})
        with self.assertRaises(ValueError):
            GUEST.payload('overview', {'profile': 'gnome', 'budget_s': 25})
        with self.assertRaises(ValueError):
            GUEST.payload('hw-cursor', {'profile': 'tuna', 'budget_s': 26})
        with self.assertRaises(ValueError):
            GUEST.payload('hw-cursor', {'profile': 'tuna', 'nonce': NONCE})

    def test_no_override_exec_alias_path_or_nonce_coercion(self):
        for extra in ('command', 'env', 'client_name', 'unsafeEval', 'TUNA_STATE', 'WAYLAND_DEBUG'):
            with self.subTest(extra=extra), self.assertRaises(ValueError):
                GUEST.payload('prepare', {'profile': 'gnome', 'nonce': NONCE, extra: 'anything'})
        for nonce in (None, 123, '', '../' + 'a' * 29, 'A' * 32, 'a' * 31 + '\n', 'a' * 33):
            with self.subTest(nonce=nonce), self.assertRaises(ValueError):
                GUEST.payload('observe', {'profile': 'tuna', 'nonce': nonce})
        for name in ('../claim.json', '/etc/passwd', 'snapshot.json.new', 'unknown.json'):
            with self.subTest(name=name), self.assertRaises(ValueError):
                GUEST.payload('file', {'nonce': NONCE, 'name': name})
        with self.assertRaises(ValueError):
            GUEST.payload('exec', {})
        with self.assertRaises(ValueError):
            GUEST.payload('admit', {'profile': 'gnome-reference'})

    def test_expired_deadline_never_grants_more_time(self):
        deadline = GUEST.Deadline(1)
        deadline.end = 0
        with self.assertRaises(TimeoutError):
            deadline.remaining()

    def test_exact_stock_version_boundary(self):
        for version in ('51.1', '51.1-1', '1:51.1-2', '51.1.1-1'):
            self.assertTrue(GUEST.version_51_1(version))
        for version in ('51.0-1', '51.10-1', '151.1', '51.1junk', ''):
            self.assertFalse(GUEST.version_51_1(version))

    def test_socket_basename_does_not_misclassify_native_tuna_as_nested(self):
        for value in ('wayland-0', 'tuna-nested-12345', 'native_display.sock', 'native:reference', 'native display'):
            self.assertEqual(GUEST.wayland_basename(value), value)
        for value in ('', '.', '..', '../wayland-0', '/run/user/1000/wayland-0', 'a/b', 'a\x00b', None):
            with self.subTest(value=value), self.assertRaises(RuntimeError):
                GUEST.wayland_basename(value)

    def test_chunk_arguments_and_immutable_allowlist_are_bounded(self):
        value = {'nonce': NONCE, 'name': 'observe-000001.json', 'offset': 262144, 'limit': 262144}
        self.assertGreater(GUEST.payload('file', value).remaining(), 0)
        for key, bad in (('offset', -1), ('offset', True), ('offset', 1.5), ('limit', 0), ('limit', 262145), ('limit', True)):
            with self.subTest(key=key, bad=bad), self.assertRaises(ValueError):
                GUEST.payload('file', dict(value, **{key: bad}))
        for name in ('observe-1.json', 'observe-000001.json/extra', '../observe-000001.json', 'exec-000001.json'):
            self.assertFalse(GUEST.allowed_receipt(name))
        with self.assertRaises(RuntimeError):
            GUEST.wire_bytes({'controlled_large_value': 'x' * (GUEST.MAX_WIRE_BYTES + 1)}, 'admit')


class DrmDriverObservation(unittest.TestCase):
    def test_actual_character_device_ioctl_uses_kernel_name_not_bus_driver(self):
        calls = []
        def kernel_version(descriptor, request, version, mutate):
            self.assertTrue(stat.S_ISCHR(os.fstat(descriptor).st_mode))
            self.assertTrue(mutate)
            calls.append(request)
            if version.name:
                GUEST.ctypes.memmove(version.name, b'virtio_gpu', 10)
            version.name_len = 10
            return 0
        with mock.patch.object(GUEST.fcntl, 'ioctl', side_effect=kernel_version):
            self.assertEqual(GUEST.drm_driver(Path('/dev/null')), 'virtio_gpu')
        self.assertEqual(len(calls), 2)
        self.assertEqual(calls[0], calls[1])

    def test_real_non_drm_ioctl_failure_has_no_sysfs_or_bus_fallback(self):
        with self.assertRaises(OSError):
            GUEST.drm_driver(Path('/dev/null'))

    def test_regular_device_substitution_is_rejected_before_ioctl(self):
        with tempfile.NamedTemporaryFile() as file:
            with mock.patch.object(GUEST.fcntl, 'ioctl') as query:
                with self.assertRaisesRegex(RuntimeError, 'original device identity'):
                    GUEST.drm_driver(Path(file.name))
                query.assert_not_called()

    def test_driver_query_bounds_and_changed_length_fail_closed(self):
        for length in (0, 257):
            with self.subTest(length=length):
                def malformed(descriptor, request, version, mutate):
                    version.name_len = length
                with mock.patch.object(GUEST.fcntl, 'ioctl', side_effect=malformed):
                    with self.assertRaisesRegex(RuntimeError, 'length exceeds bound'):
                        GUEST.drm_driver(Path('/dev/null'))
        def changed(descriptor, request, version, mutate):
            version.name_len = 11 if version.name else 10
        with mock.patch.object(GUEST.fcntl, 'ioctl', side_effect=changed):
            with self.assertRaisesRegex(RuntimeError, 'changed during query'):
                GUEST.drm_driver(Path('/dev/null'))


class RealFilesystem(unittest.TestCase):
    def test_metadata_is_exclusive_private_and_not_followed(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / 'nonce'
            record = GUEST.private_directory(path, os.getuid(), create=True)
            self.assertEqual(record['mode'], 0o700)
            with self.assertRaises(FileExistsError):
                GUEST.private_directory(path, os.getuid(), create=True)
            with self.assertRaises(RuntimeError):
                GUEST.private_directory(path, os.getuid() + 1)
            path.chmod(0o755)
            with self.assertRaises(RuntimeError):
                GUEST.private_directory(path, os.getuid())
            link = Path(temporary) / 'link'
            link.symlink_to(path, target_is_directory=True)
            with self.assertRaises(RuntimeError):
                GUEST.private_directory(link, os.getuid())

    def test_actual_saved_bytes_hash_and_read_after_principal_exit(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            GUEST.save(directory, 'snapshot.json', {'actual': 'bytes', 'nonce': NONCE})
            child = subprocess.Popen(['/usr/bin/true'])
            child.wait(timeout=3)
            actual_read = GUEST.read_bytes
            with mock.patch.object(GUEST, 'read_bytes', side_effect=lambda path: actual_read(path, os.getuid())):
                result = GUEST.retrieve_file(directory, 'snapshot.json')
            actual = (directory / 'snapshot.json').read_bytes()
            self.assertEqual(base64.b64decode(result['base64'], validate=True), actual)
            self.assertEqual(result['sha256'], hashlib.sha256(actual).hexdigest())
            self.assertEqual(result['size'], len(actual))
            self.assertEqual(stat.S_IMODE((directory / 'snapshot.json').stat().st_mode), 0o600)
            self.assertEqual(GUEST.retained_files(directory), ['snapshot.json'])
            with self.assertRaises(ValueError):
                GUEST.retrieve_file(directory, '../snapshot.json')

    def test_large_immutable_response_chunks_preserve_full_bytes_without_qga_overflow(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            response = {'schema': 1, 'profile': 'gnome', 'nonce': NONCE, 'ready': True,
                        'controlled_transport_data': 'x' * (1024 * 1024 + 123)}
            envelope = GUEST.response_envelope(directory, 'observe', response, GUEST.Deadline(5))
            name = envelope['response_file']['name']
            actual = (directory / name).read_bytes()
            self.assertEqual((directory / 'snapshot.json').read_bytes(), actual)
            self.assertEqual(json.loads(actual), response)
            self.assertIn(name, response['files'])
            self.assertNotIn('response_file', response)
            self.assertLess(len(GUEST.wire_bytes(envelope, 'observe')), GUEST.MAX_WIRE_BYTES)
            self.assertEqual(envelope['response_file']['sha256'], hashlib.sha256(actual).hexdigest())
            assembled = bytearray()
            actual_read = GUEST.read_bytes
            with mock.patch.object(GUEST, 'read_bytes', side_effect=lambda path: actual_read(path, os.getuid())):
                while len(assembled) < len(actual):
                    chunk = GUEST.retrieve_file(directory, name, len(assembled), 262144)
                    decoded = base64.b64decode(chunk['base64'], validate=True)
                    self.assertEqual(chunk['length'], len(decoded))
                    self.assertEqual(chunk['size'], len(actual))
                    self.assertEqual(chunk['chunk_sha256'], hashlib.sha256(decoded).hexdigest())
                    self.assertEqual(chunk['sha256'], envelope['response_file']['sha256'])
                    self.assertEqual(chunk['offset'], len(assembled))
                    self.assertLess(len(base64.b64encode(GUEST.wire_bytes(chunk, 'file'))), 1024 * 1024)
                    assembled.extend(decoded)
                    self.assertEqual(chunk['eof'], len(assembled) == len(actual))
                final = GUEST.retrieve_file(directory, name, len(actual), 1)
                self.assertEqual(final['length'], 0)
                self.assertTrue(final['eof'])
                with self.assertRaises(ValueError):
                    GUEST.retrieve_file(directory, name, len(actual) + 1)
            self.assertEqual(bytes(assembled), actual)
            later = GUEST.response_envelope(directory, 'observe',
                {'schema': 1, 'profile': 'gnome', 'nonce': NONCE, 'ready': False},
                GUEST.Deadline(5))
            self.assertNotEqual(later['response_file']['name'], name)
            self.assertEqual((directory / name).read_bytes(), actual)
            self.assertEqual(stat.S_IMODE((directory / name).stat().st_mode), 0o600)

    def test_retained_file_replacement_during_read_cannot_mix_identity_or_bytes(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            path = directory / 'snapshot.json'
            GUEST.save(directory, 'snapshot.json', {'original': True})
            actual_read = os.read
            def replace(fd, size):
                data = actual_read(fd, size)
                replacement = directory / 'replacement'
                replacement.write_bytes(b'changed')
                replacement.chmod(0o600)
                replacement.replace(path)
                return data
            with mock.patch.object(GUEST.os, 'read', side_effect=replace):
                with self.assertRaisesRegex(RuntimeError, 'changed'):
                    GUEST.read_bytes(path, os.getuid())

    def test_receipt_rejects_foreign_mode_symlink_hardlink_and_large_bytes(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / 'snapshot.json'
            path.write_bytes(b'actual')
            path.chmod(0o600)
            self.assertEqual(GUEST.read_bytes(path, os.getuid()), b'actual')
            with self.assertRaises(RuntimeError):
                GUEST.read_bytes(path, os.getuid() + 1)
            path.chmod(0o644)
            with self.assertRaises(RuntimeError):
                GUEST.read_bytes(path, os.getuid())
            path.chmod(0o600)
            alias = Path(temporary) / 'alias'
            alias.symlink_to(path)
            with self.assertRaises(OSError):
                GUEST.read_bytes(alias, os.getuid())
            alias.unlink()
            os.link(path, alias)
            with self.assertRaises(RuntimeError):
                GUEST.read_bytes(path, os.getuid())
            alias.unlink()
            with mock.patch.object(GUEST, 'MAX_BYTES', 4), self.assertRaises(RuntimeError):
                GUEST.read_bytes(path, os.getuid())

    def test_directory_cleanup_refuses_changed_identity_and_unowned_contents(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / 'owned'
            original = GUEST.private_directory(path, os.getuid(), create=True)
            changed = dict(original, inode=original['inode'] + 1)
            with self.assertRaises(RuntimeError):
                GUEST.remove_directory(changed)
            (path / 'not-created-by-fixture').write_text('preserve')
            with self.assertRaises(OSError):
                GUEST.remove_directory(original)
            self.assertEqual((path / 'not-created-by-fixture').read_text(), 'preserve')
            (path / 'not-created-by-fixture').unlink()
            self.assertTrue(GUEST.remove_directory(original)['removed'])
            self.assertFalse(path.exists())

    def test_socket_credentials_are_actual_kernel_peer(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = str(Path(temporary) / 'bus')
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as server:
                server.bind(path)
                server.listen(1)
                peer = GUEST.check_socket_peer(path, os.getuid(), GUEST.Deadline(3))
                connection, _ = server.accept()
                connection.close()
                self.assertEqual(peer['pid'], os.getpid())
                self.assertEqual(peer['uid'], os.getuid())
                with self.assertRaises(RuntimeError):
                    GUEST.check_socket_peer(path, os.getuid() + 1, GUEST.Deadline(3))


class RealProcess(unittest.TestCase):
    def child(self):
        process = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)'],
                                   stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                   stderr=subprocess.DEVNULL)
        def close():
            if process.poll() is None:
                process.kill()
            process.wait(timeout=3)
        self.addCleanup(close)
        return process

    def test_identity_records_real_elf_and_generation(self):
        child = self.child()
        actual = GUEST.proc_identity(child.pid, os.getuid())
        self.assertEqual(actual['pid'], child.pid)
        self.assertEqual(actual['exe_sha256'], hashlib.sha256(Path(f'/proc/{child.pid}/exe').read_bytes()).hexdigest())
        self.assertEqual(actual['boot_id'], Path('/proc/sys/kernel/random/boot_id').read_text().strip())
        with self.assertRaises(RuntimeError):
            GUEST.proc_identity(child.pid, os.getuid() + 1)
        for key, value in (('start_ticks', actual['start_ticks'] + 1), ('exe_sha256', '0' * 64), ('uid', actual['uid'] + 1), ('boot_id', 'foreign')):
            with self.subTest(key=key), self.assertRaises(RuntimeError):
                GUEST.same_process(dict(actual, **{key: value}), actual)

    def test_session_selector_matches_actual_unfiltered_logind_properties(self):
        try:
            listed = subprocess.run(['/usr/bin/loginctl', 'list-sessions', '--no-legend', '--no-pager'],
                                    stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                    text=True, timeout=3)
        except subprocess.TimeoutExpired:
            self.skipTest('host logind did not answer; installed native admission remains mandatory')
        if listed.returncode or not listed.stdout.strip():
            self.skipTest('no actual host logind session; installed native admission remains mandatory')
        expected = {}
        for line in listed.stdout.splitlines():
            sid = line.split()[0]
            raw = subprocess.check_output(['/usr/bin/loginctl', 'show-session', sid,
                                           '--all', '--no-pager'], text=True, timeout=3)
            expected[sid] = GUEST.properties(raw)
        observed = GUEST.sessions(GUEST.Deadline(3))
        self.assertEqual(len(observed), len(expected))
        for session in observed:
            self.assertIn(session.get('Id'), expected)
            actual = expected[session['Id']]
            self.assertEqual({key: session.get(key) for key in ('Id', 'User', 'Type', 'Class', 'Service')},
                             {key: actual.get(key) for key in ('Id', 'User', 'Type', 'Class', 'Service')})

    @unittest.skipUnless(hasattr(os, 'pidfd_open'), 'kernel pidfd interface required')
    def test_pidfd_cleanup_retires_only_actual_owned_child(self):
        child = self.child()
        unrelated = self.child()
        identity = GUEST.proc_identity(child.pid, os.getuid())
        result = GUEST.retire(identity, GUEST.Deadline(3))
        self.assertTrue(result['retired'])
        self.assertEqual(result['method'], 'pidfd')
        child.wait(timeout=3)
        self.assertIsNone(unrelated.poll())

    @unittest.skipUnless(hasattr(os, 'pidfd_open'), 'kernel pidfd interface required')
    def test_stale_or_foreign_identity_never_signals_live_child(self):
        child = self.child()
        identity = GUEST.proc_identity(child.pid, os.getuid())
        for field, value in (('start_ticks', identity['start_ticks'] + 1), ('uid', identity['uid'] + 1), ('exe_sha256', '0' * 64)):
            with self.subTest(field=field), self.assertRaises(RuntimeError):
                GUEST.retire(dict(identity, **{field: value}), GUEST.Deadline(3))
            self.assertIsNone(child.poll())
        deadline = GUEST.Deadline(1)
        deadline.end = 0
        with self.assertRaises(TimeoutError):
            GUEST.retire(identity, deadline)
        self.assertIsNone(child.poll())

    def test_actual_exited_child_is_reported_without_signaling(self):
        child = self.child()
        identity = GUEST.proc_identity(child.pid, os.getuid())
        child.terminate()
        child.wait(timeout=3)
        with mock.patch.object(GUEST.signal, 'pidfd_send_signal') as send:
            self.assertTrue(GUEST.retire(identity, GUEST.Deadline(3))['retired'])
        send.assert_not_called()

    def test_actual_process_without_drm_cannot_be_called_native_gpu(self):
        child = self.child()
        identity = GUEST.proc_identity(child.pid, os.getuid())
        with mock.patch.object(GUEST, 'UID', os.getuid()), self.assertRaisesRegex(RuntimeError, 'native DRM'):
            GUEST.native_gpu(identity, GUEST.Deadline(3))

    def test_original_package_manifest_hash_checked_against_actual_process_elf(self):
        child = self.child()
        identity = GUEST.proc_identity(child.pid, os.getuid())
        with tempfile.TemporaryDirectory() as temporary:
            database = Path(temporary) / 'retained-image-pacman'
            local = database / 'local'
            local.mkdir(parents=True)
            package = local / 'controlled-package-1-1'
            package.mkdir()
            manifest = package / 'mtree'
            for digest in (identity['exe_sha256'], '0' * 64, None):
                fields = '' if digest is None else ' sha256digest=' + digest
                with gzip.open(manifest, 'wt') as stream:
                    stream.write('./' + identity['exe'].lstrip('/') + ' type=file' + fields + '\n')
                with mock.patch.object(GUEST, 'run', side_effect=['controlled-package\n', 'controlled-package 1-1\n', str(database) + '\n']):
                    if digest == identity['exe_sha256']:
                        actual = GUEST.packaged(identity, GUEST.Deadline(3), {})
                        self.assertEqual(actual['package']['manifest_sha256'], digest)
                    else:
                        with self.assertRaises(RuntimeError):
                            GUEST.packaged(identity, GUEST.Deadline(3), {})

    def test_installed_nonstandard_database_path_is_derived_and_cached(self):
        with tempfile.TemporaryDirectory() as temporary:
            database = Path(temporary) / 'sysimage-pacman'
            local = database / 'local'
            local.mkdir(parents=True)
            cache = {}
            with mock.patch.object(GUEST, 'run', return_value=str(database) + '\n') as command:
                self.assertEqual(GUEST.local_package_database(GUEST.Deadline(3), cache), local)
                self.assertEqual(GUEST.local_package_database(GUEST.Deadline(3), cache), local)
            self.assertEqual(command.call_count, 1)
            self.assertEqual(command.call_args.args[0], ['/usr/bin/pacman-conf', 'DBPath'])

    def test_missing_malformed_or_absent_installed_database_never_uses_var_alias(self):
        with tempfile.TemporaryDirectory() as temporary:
            missing = str(Path(temporary) / 'not-created')
            for value in ('', 'relative/database', '/one\n/two\n', missing):
                with self.subTest(value=value), mock.patch.object(GUEST, 'run', return_value=value):
                    with self.assertRaises((RuntimeError, FileNotFoundError)):
                        GUEST.local_package_database(GUEST.Deadline(3), {})


class ControlledImageReceipts(unittest.TestCase):
    def test_packages_require_complete_distinct_actual_entries(self):
        self.assertEqual(GUEST.package_list(b'gdm 51.1-1\nnautilus 51.1-1\n'),
                         {'gdm': '51.1-1', 'nautilus': '51.1-1'})
        for data in (b'', b'gdm\n', b'gdm 51.1-1 extra\n', b'gdm 51.1-1\ngdm 51.1-2\n'):
            with self.subTest(data=data), self.assertRaises(RuntimeError):
                GUEST.package_list(data)

    def test_manifest_duplicate_identical_entries_are_real_layer_format(self):
        digest = 'a' * 64
        row = digest + '  /usr/bin/gdm\n'
        self.assertEqual(GUEST.hash_manifest((row + row).encode()), {'/usr/bin/gdm': digest})
        for data in (b'', b'not-a-hash  /usr/bin/gdm\n',
                     (digest + '  relative\n').encode(),
                     (row + 'b' * 64 + '  /usr/bin/gdm\n').encode()):
            with self.subTest(data=data), self.assertRaises(RuntimeError):
                GUEST.hash_manifest(data)

    def test_controlled_sysfs_requires_real_pci_ancestor_files_and_driver(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            subsystem = root / 'subsystems' / 'pci'
            subsystem.mkdir(parents=True)
            driver = root / 'drivers' / 'virtio-pci'
            driver.mkdir(parents=True)
            pci = root / '0000:00:02.0'
            pci.mkdir()
            (pci / 'subsystem').symlink_to(subsystem)
            (pci / 'driver').symlink_to(driver)
            (pci / 'vendor').write_text('0x1af4\n')
            (pci / 'device').write_text('0x1050\n')
            gpu = pci / 'virtio0'
            gpu.mkdir()
            evidence = GUEST.pci_identity(gpu)
            self.assertEqual(evidence['address'], '0000:00:02.0')
            self.assertEqual(evidence['vendor'], '0x1af4')
            self.assertEqual(evidence['driver'], 'virtio-pci')
            (pci / 'vendor').write_text('invented')
            with self.assertRaises(RuntimeError):
                GUEST.pci_identity(gpu)


class ControlledClaims(unittest.TestCase):
    def claim(self):
        return {'schema': 1, 'nonce': NONCE, 'profile': 'gnome',
                'boot_id': Path('/proc/sys/kernel/random/boot_id').read_text().strip(),
                'fixture': {'directories': [], 'directory_identities': [], 'processes': []}}

    def test_empty_claim_has_no_effects_but_missing_ownership_is_not_accepted(self):
        args = {'nonce': NONCE, 'profile': 'gnome'}
        claim = self.claim()
        self.assertIs(GUEST.validate_claim(claim, args), claim)
        for change in ({'fixture': None}, {'fixture': {}}, {'profile': 'tuna'}, {'nonce': 'b' * 32}, {'boot_id': 'stale'}):
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                GUEST.validate_claim(dict(claim, **change), args)

    def test_foreign_paths_and_malformed_ownership_rejected(self):
        for fixture in ({'directories': ['/tmp/foreign']}, {'processes': [{}]},
                        {'directory_identities': [{'path': '/tmp/foreign', 'uid': 1000, 'mode': 0o700, 'device': 1, 'inode': 1}]},
                        {'processes': 'not-a-list'}):
            claim = self.claim()
            claim['fixture'].update(fixture)
            with self.subTest(fixture=fixture), self.assertRaises(RuntimeError):
                GUEST.validate_claim(claim, {'nonce': NONCE, 'profile': 'gnome'})

    def test_cleanup_surfaces_failure_and_preserves_directories(self):
        claim = self.claim()
        claim['fixture']['processes'] = [{'pid': 321}]
        claim['fixture']['directory_identities'] = [{'path': 'must-not-remove'}]
        with tempfile.TemporaryDirectory() as temporary:
            with mock.patch.object(GUEST, 'retire', side_effect=RuntimeError('identity changed')), mock.patch.object(GUEST, 'remove_directory') as remove:
                result = GUEST.cleanup({'nonce': NONCE, 'profile': 'gnome'}, claim, Path(temporary), GUEST.Deadline(3))
            self.assertFalse(result['ready'])
            self.assertFalse(result['cleaned'])
            self.assertEqual(result['errors'], ['identity changed'])
            remove.assert_not_called()
            self.assertEqual(json.loads((Path(temporary) / 'stop.json').read_text()), result)


class ControlledAdmission(unittest.TestCase):
    """Controlled service/logind replies exercise login routing, not real GDM."""
    def admit(self, started, native=True, integrity=True, lingering_greeter=False, greeter_shells=None):
        boot = 'controlled-boot'
        def identity(pid, uid, exe, package):
            return {'pid': pid, 'uid': uid, 'start_ticks': pid, 'exe': exe,
                    'exe_sha256': 'a' * 64, 'boot_id': boot,
                    'package': {'name': package, 'version': '51.1-1'}}
        gdm = identity(10, 0, '/usr/bin/gdm', 'gdm')
        greeter = identity(20, 120, '/usr/bin/gnome-shell', 'gnome-shell')
        shell = identity(30, 1000, '/usr/bin/gnome-shell', 'gnome-shell')
        bus = identity(40, 1000, '/usr/bin/dbus-broker', 'dbus-broker')
        current = {'Id': 'c2', 'User': '1000', 'Name': 'tuna-test', 'Class': 'user',
                   'Service': 'gdm-password', 'Type': 'wayland', 'Active': 'yes',
                   'Remote': 'no', 'Seat': 'seat0', 'State': 'active', 'VTNr': '2'}
        login = {'Id': 'c1', 'User': '120', 'Name': 'gdm', 'Class': 'greeter',
                 'Service': 'gdm-launch-environment', 'Type': 'wayland', 'Active': 'yes',
                 'Remote': 'no', 'Seat': 'seat0', 'State': 'active', 'VTNr': '2'}
        listed = [current, login] if started and lingering_greeter else ([current] if started else [login])
        if greeter_shells == 'ambiguous':
            shells = [greeter, identity(21, 120, '/usr/bin/gnome-shell', 'gnome-shell')]
        else:
            shells = greeter_shells if greeter_shells is not None else [greeter]
        def candidates(paths, uid, deadline):
            if uid == 120:
                return shells
            if '/usr/bin/gnome-shell' in paths:
                return [shell] if native else []
            return []
        def path(value):
            if value == '/sys/class/tty/tty0/active':
                return SimpleNamespace(read_text=lambda: 'tty2\n')
            return Path(value)
        with mock.patch.object(GUEST, 'sessions', return_value=listed), \
             mock.patch.object(GUEST, 'payload_integrity', return_value={'ready': integrity}), \
             mock.patch.object(GUEST, 'run', return_value='MainPID=10\nActiveState=active\nSubState=running\n'), \
             mock.patch.object(GUEST, 'proc_identity', side_effect=lambda pid, uid: gdm), \
             mock.patch.object(GUEST, 'packaged', side_effect=lambda value, deadline, cache: value), \
             mock.patch.object(GUEST, 'process_candidates', side_effect=candidates), \
             mock.patch.object(GUEST, 'session_environment', return_value={'WAYLAND_DISPLAY': 'wayland-0'}), \
             mock.patch.object(GUEST, 'check_socket_peer', return_value=bus), \
             mock.patch.object(GUEST, 'native_gpu', return_value={'ready': True}), \
             mock.patch.object(GUEST, 'Path', side_effect=path):
            return GUEST.admission('gnome', GUEST.Deadline(3), {})[0]

    def test_greeter_ready_is_separate_from_not_logged_in_session(self):
        actual = self.admit(False)
        self.assertTrue(actual['gdm']['ready'])
        self.assertFalse(actual['session']['started'])
        self.assertFalse(actual['session']['ready'])
        self.assertFalse(actual['ready'])

    def test_logged_in_session_never_offers_gdm_credential_entry(self):
        actual = self.admit(True)
        self.assertTrue(actual['gdm']['available'])
        self.assertFalse(actual['gdm']['ready'])
        self.assertTrue(actual['session']['started'])
        self.assertTrue(actual['session']['ready'])
        self.assertTrue(actual['ready'])

    def test_started_but_rejected_native_session_must_not_retype_password(self):
        actual = self.admit(True, native=False)
        self.assertTrue(actual['session']['started'])
        self.assertFalse(actual['session']['ready'])
        self.assertFalse(actual['gdm']['ready'])
        self.assertFalse(actual['ready'])
        self.assertTrue(actual['missing'])

    def test_missing_image_integrity_never_becomes_default_ready(self):
        actual = self.admit(True, integrity=False)
        self.assertFalse(actual['ready'])
        self.assertFalse(actual['gdm']['ready'])

    def test_post_login_shell_less_greeter_is_teardown_residue(self):
        actual = self.admit(True, lingering_greeter=True, greeter_shells=[])
        self.assertTrue(actual['ready'])
        self.assertTrue(actual['gdm']['available'])
        self.assertFalse(actual['gdm']['ready'])
        self.assertEqual(actual['gdm']['greeters'], [])
        self.assertEqual(actual['missing'], [])

    def test_post_login_ambiguous_greeter_shells_stay_fatal(self):
        actual = self.admit(True, lingering_greeter=True, greeter_shells='ambiguous')
        self.assertFalse(actual['ready'])
        self.assertFalse(actual['gdm']['ready'])
        self.assertTrue(any('not unique: 2' in entry for entry in actual['missing']))

    def test_pre_login_shell_less_greeter_stays_fatal(self):
        actual = self.admit(False, greeter_shells=[])
        self.assertFalse(actual['ready'])
        self.assertFalse(actual['gdm']['ready'])
        self.assertTrue(any('not unique: 0' in entry for entry in actual['missing']))


class OverviewState(unittest.TestCase):
    def arrange(self, trees, ready=True):
        shell = {'pid': 30, 'uid': 1000, 'exe': '/usr/bin/gnome-shell'}
        admitted = {'ready': ready, 'missing': [] if ready else ['gdm: nope'],
                    'session': {'shell': shell}}
        observation = {'trees': trees}
        patches = [mock.patch.object(GUEST, 'admission', return_value=(admitted, {})),
                   mock.patch.object(GUEST, 'public_observation', return_value=observation)]
        for entered in patches:
            entered.start()
            self.addCleanup(entered.stop)
        return shell

    def tree(self, pid, role, states, children=()):
        return {'atspi': {'bus_name': ':1.9', 'path': '/shell', 'id_domain': 'AT-SPI'},
                'name': 'GNOME Shell', 'role_name': role, 'states': states,
                'process': {'pid': pid, 'uid': 1000, 'exe': '/usr/bin/gnome-shell'},
                'children': list(children)}

    def test_visible_search_entry_reports_open(self):
        entry = self.tree(30, 'entry', [25, 30])
        self.arrange([self.tree(30, 'application', [], [entry])])
        args = {'profile': 'gnome', 'budget_s': 25, 'nonce': NONCE}
        result = GUEST.overview_state(args, GUEST.Deadline(3), {})
        self.assertTrue(result['overview_open'])
        self.assertEqual(result['shell_pid'], 30)
        self.assertEqual(result['nonce'], NONCE)
        self.assertTrue(result['ready'])

    def test_plain_desktop_reports_closed(self):
        self.arrange([self.tree(30, 'application', [])])
        args = {'profile': 'gnome', 'budget_s': 25, 'nonce': NONCE}
        result = GUEST.overview_state(args, GUEST.Deadline(3), {})
        self.assertFalse(result['overview_open'])

    def test_greeter_residue_entry_does_not_count(self):
        residue = self.tree(20, 'application', [], [self.tree(20, 'entry', [25, 30])])
        desktop = self.tree(30, 'application', [])
        shell = self.arrange([residue, desktop])
        self.assertEqual(shell['pid'], 30)
        args = {'profile': 'gnome', 'budget_s': 25, 'nonce': NONCE}
        result = GUEST.overview_state(args, GUEST.Deadline(3), {})
        self.assertFalse(result['overview_open'])

    def test_unadmitted_session_refuses_overview(self):
        self.arrange([], ready=False)
        args = {'profile': 'gnome', 'budget_s': 25, 'nonce': NONCE}
        with self.assertRaises(RuntimeError) as failed:
            GUEST.overview_state(args, GUEST.Deadline(3), {})
        self.assertIn('unadmitted native session', str(failed.exception))

    def test_main_dispatches_overview_without_claim(self):
        reported = {'schema': 1, 'ready': True, 'overview_open': False}
        argv = ['tuna-vm-gnome-reference', 'overview',
               json.dumps({'profile': 'gnome', 'budget_s': 25, 'nonce': NONCE})]
        with mock.patch.object(GUEST.sys, 'argv', argv), \
             mock.patch('os.geteuid', return_value=0), \
             mock.patch.object(GUEST, 'overview_state', return_value=reported) as state, \
             mock.patch.object(GUEST, 'load_claim') as claim:
            GUEST.main()
            state.assert_called_once()
            self.assertEqual(state.call_args.args[0]['nonce'], NONCE)
            claim.assert_not_called()

    def test_main_dispatches_hw_cursor_without_claim(self):
        reported = {'flag': '1', 'pid': 7, 'threads': ['tuna-compositor', 'tuna-input'], 'log': ''}
        argv = ['tuna-vm-gnome-reference', 'hw-cursor',
                json.dumps({'profile': 'tuna', 'budget_s': 20})]
        with mock.patch.object(GUEST.sys, 'argv', argv), \
             mock.patch('os.geteuid', return_value=0), \
             mock.patch.object(GUEST, 'hw_cursor_state', return_value=reported) as state, \
             mock.patch.object(GUEST, 'load_claim') as claim:
            GUEST.main()
            state.assert_called_once()
            self.assertEqual(state.call_args.args[0], {'profile': 'tuna', 'budget_s': 20})
            claim.assert_not_called()


class ControlledGio(unittest.TestCase):
    """A read-only controlled Gio API, not an installed schema/runtime claim."""
    def api(self, missing_schema=None, missing_key=None):
        read_keys = []
        definitions = {}
        class Definition:
            def __init__(self, name):
                self.name = name
            def has_key(self, key):
                return (self.name, key) != missing_key
        class Source:
            @staticmethod
            def get_default():
                return Source()
            def lookup(self, name, recursive):
                if name == missing_schema:
                    return None
                definitions[name] = Definition(name)
                return definitions[name]
        class Settings:
            @staticmethod
            def new_full(definition, path, backend):
                def get_value(key):
                    read_keys.append((definition.name, key))
                    if definition.name.endswith('wm.keybindings'):
                        value = ['<Alt>Tab'] if key == 'switch-applications' else ['<Super>F12', '<Alt>F11']
                    elif key == 'current-workspace-only':
                        value = definition.name.endswith('window-switcher')
                    elif key == 'sources':
                        value = [('xkb', 'us'), ('xkb', 'de')]
                    elif key == 'text-scaling-factor':
                        value = 1.25
                    else:
                        value = 'controlled:' + key
                    return SimpleNamespace(unpack=lambda: value)
                return SimpleNamespace(get_value=get_value)
        return SimpleNamespace(SettingsSchemaSource=Source, Settings=Settings), read_keys

    def test_all_six_bindings_backward_group_and_actual_values_are_read(self):
        api, reads = self.api()
        result = GUEST.read_gio_settings(api)
        self.assertEqual(set(result['bindings']), set(GUEST.BINDINGS))
        self.assertEqual(result['bindings']['switch-applications'], ['<Alt>Tab'])
        self.assertEqual(result['bindings']['switch-group-backward'], ['<Super>F12', '<Alt>F11'])
        self.assertFalse(result['app_switcher']['current-workspace-only'])
        self.assertTrue(result['window_switcher']['current-workspace-only'])
        self.assertEqual(result['interface']['text-scaling-factor'], 1.25)
        self.assertEqual(result['input_sources']['sources'], [('xkb', 'us'), ('xkb', 'de')])
        self.assertIn(('org.gnome.desktop.input-sources', 'current'), reads)
        self.assertEqual(len(reads), len(set(reads)))

    def test_missing_schema_or_key_has_no_invented_default(self):
        for schema, key in (('org.gnome.shell.app-switcher', None), (None, ('org.gnome.desktop.wm.keybindings', 'switch-group-backward'))):
            api, _ = self.api(missing_schema=schema, missing_key=key)
            with self.assertRaisesRegex(RuntimeError, 'schema/key missing'):
                GUEST.read_gio_settings(api)


class ControlledIdentityBoundary(unittest.TestCase):
    """Controlled root/child transport semantics; not native qualification."""
    user_bus = 'unix:path=/run/user/1000/bus'
    a11y_bus = 'unix:path=/run/user/1000/at-spi/bus_0'

    def principal(self, pid=42):
        return {'pid': pid, 'uid': 1000, 'start_ticks': 123, 'exe': '/usr/bin/dbus-broker',
                'exe_sha256': 'a' * 64, 'boot_id': 'controlled-boot'}

    def observer(self):
        value = GUEST.IdentityObserver.__new__(GUEST.IdentityObserver)
        value.deadline = GUEST.Deadline(3)
        value.allowed = {self.user_bus, self.a11y_bus}
        value.requests = 0
        value.connections = {self.user_bus: object(), self.a11y_bus: object()}
        value.principals = {}
        value.pinned = {address: self.principal() for address in value.allowed}
        value.GLib = SimpleNamespace(Variant=lambda signature, values: values)
        value.a11y_address = self.a11y_bus
        return value

    def test_child_reads_public_objects_but_never_proc_or_privileged_socket_identity(self):
        class Variant:
            def __init__(self, signature, value):
                self.value = value
            def unpack(self):
                return self.value
        connections = [object(), object()]
        credentials = []
        principal = self.principal()
        def identity(channel, deadline, operation, address, name=None, descriptor=None):
            credentials.append((operation, address, name, descriptor))
            return principal if operation == 'socket' else [':1.42', principal]
        # Controlled Gio stream descriptors are transferred, not interpreted by
        # the UID1000 worker. The root-side real-FD test below covers the kernel.
        streams = [SimpleNamespace(get_stream=lambda: SimpleNamespace(
            get_socket=lambda: SimpleNamespace(get_fd=lambda: 91))) for _ in connections]
        def call(connection, bus, path, interface, method, parameters, deadline, Gio):
            if method == 'GetAddress':
                return (self.a11y_bus,)
            if method == 'GetCurrentState':
                return (1, [], [], {})
            if method == 'GetChildren':
                return ([],)
            self.fail('unexpected child DBus identity query: ' + method)
        modules = {'gi': SimpleNamespace(require_version=lambda *args: None),
                   'gi.repository': SimpleNamespace(Gio=object(), GLib=SimpleNamespace(Variant=Variant))}
        with mock.patch.dict(sys.modules, modules), mock.patch.object(GUEST.os, 'geteuid', return_value=1000), \
             mock.patch.object(GUEST, 'bus_connection', side_effect=streams), \
             mock.patch.object(GUEST, 'identity_request', side_effect=identity), \
             mock.patch.object(GUEST, 'dbus_call', side_effect=call), \
             mock.patch.object(GUEST, 'read_gio_settings', return_value={}), \
             mock.patch.object(GUEST, 'proc_identity', side_effect=AssertionError('unprivileged proc read')), \
             mock.patch.object(GUEST, 'check_socket_peer', side_effect=AssertionError('unprivileged identity read')):
            result = GUEST.session_observe({'compositor': principal}, GUEST.Deadline(3), object())
        self.assertEqual(result['atspi']['session_bus_peer'], principal)
        self.assertEqual([entry[0] for entry in credentials], ['socket', 'owner', 'socket', 'owner', 'owner'])
        self.assertEqual([entry[3] for entry in credentials if entry[0] == 'socket'], [91, 91])

    def test_root_reads_actual_transferred_descriptor_not_reported_pid(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = str(Path(temporary) / 'bus')
            other_path = str(Path(temporary) / 'different-bus')
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as server, \
                 socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as other, \
                 socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client, \
                 socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as wrong:
                server.bind(path)
                server.listen(1)
                other.bind(other_path)
                other.listen(1)
                client.connect(path)
                wrong.connect(other_path)
                left, right = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
                try:
                    descriptors = GUEST.array.array('i', [client.fileno()])
                    left.sendmsg([b'actual-fd'], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, descriptors)])
                    raw, ancillary, flags, _ = right.recvmsg(64, socket.CMSG_SPACE(descriptors.itemsize))
                    received = GUEST.array.array('i')
                    received.frombytes(ancillary[0][2])
                    self.assertEqual(raw, b'actual-fd')
                    self.assertEqual(flags, 0)
                    with socket.socket(fileno=received[0]) as transferred, mock.patch.object(GUEST, 'UID', os.getuid()):
                        actual = GUEST.connection_identity(transferred, path)
                        self.assertEqual(actual['pid'], os.getpid())
                        with self.assertRaisesRegex(RuntimeError, 'fixed public bus'):
                            GUEST.connection_identity(wrong, path)
                    observer = self.observer()
                    observer.pinned[self.user_bus] = actual
                    with mock.patch.object(observer, 'connection'), \
                         mock.patch.object(GUEST, 'bus_path', return_value=path), \
                         mock.patch.object(GUEST, 'UID', os.getuid()):
                        value = {'operation': 'socket', 'address': self.user_bus, 'name': None}
                        self.assertEqual(observer.request(value, client.fileno()), actual)
                        with self.assertRaisesRegex(RuntimeError, 'fixed public bus'):
                            observer.request(value, wrong.fileno())
                        with tempfile.TemporaryFile() as regular, self.assertRaises(OSError):
                            observer.request(value, regular.fileno())
                finally:
                    left.close()
                    right.close()

    def test_foreign_kernel_uid_cannot_trigger_proc_identity(self):
        stream = SimpleNamespace(family=socket.AF_UNIX, type=socket.SOCK_STREAM,
            getpeername=lambda: '/run/user/1000/bus',
            getsockopt=lambda *args: GUEST.struct.pack('3i', 42, 999, 999))
        with mock.patch.object(GUEST, 'proc_identity') as query:
            with self.assertRaisesRegex(RuntimeError, 'foreign UID'):
                GUEST.connection_identity(stream, '/run/user/1000/bus')
            query.assert_not_called()

    def test_no_pid_exe_generic_name_address_or_unbounded_request_authority(self):
        observer = self.observer()
        valid = {'operation': 'owner', 'address': self.user_bus, 'name': 'org.a11y.Bus'}
        invalid = [dict(valid, pid=42), dict(valid, exe='/usr/bin/dbus-broker'),
                   dict(valid, operation='exec'), dict(valid, address='unix:path=/tmp/bus'),
                   dict(valid, address='unix:path=/run/user/1000/other'),
                   dict(valid, name='org.freedesktop.systemd1'),
                   dict(valid, name=':1.42'), dict(valid, address=self.a11y_bus, name='org.arbitrary.Service')]
        with mock.patch.object(observer, 'owner') as owner, mock.patch.object(observer, 'connection') as connect:
            for value in invalid:
                with self.subTest(value=value), self.assertRaises(RuntimeError):
                    observer.request(value)
            owner.assert_not_called()
            connect.assert_not_called()
            observer.requests = 12010
            with self.assertRaisesRegex(RuntimeError, 'bound'):
                observer.request(valid)
            observer.requests = 0
            observer.deadline.end = 0
            with self.assertRaises(TimeoutError):
                observer.request(valid)
            owner.assert_not_called()

    def test_owner_is_root_bus_query_and_full_generation_is_checked_before_after(self):
        for changed in (None, 'owner', 'pid', 'uid', 'generation'):
            observer = self.observer()
            principal = self.principal()
            names = iter([':1.42', ':1.43' if changed == 'owner' else ':1.42'])
            pids = iter([42, 43 if changed == 'pid' else 42])
            def call(connection, bus, path, interface, method, parameters):
                return ({'GetNameOwner': lambda: next(names),
                         'GetConnectionUnixProcessID': lambda: next(pids),
                         'GetConnectionUnixUser': lambda: 999 if changed == 'uid' else 1000}[method](),)
            identities = [principal, dict(principal, start_ticks=124) if changed == 'generation' else principal]
            with self.subTest(changed=changed), mock.patch.object(observer, 'connection', return_value=object()), \
                 mock.patch.object(observer, 'call', side_effect=call), \
                 mock.patch.object(GUEST, 'proc_identity', side_effect=identities) as query:
                if changed:
                    with self.assertRaises(RuntimeError):
                        observer.owner(self.a11y_bus, ':1.42')
                else:
                    self.assertEqual(observer.owner(self.a11y_bus, ':1.42'), (':1.42', principal))
                    self.assertEqual(query.call_args_list, [mock.call(42, 1000), mock.call(42, 1000)])

    def test_registry_membership_refreshes_for_later_fixture_apps_without_arbitrary_name_fallback(self):
        observer = self.observer()
        principal = self.principal()
        value = {'operation': 'owner', 'address': self.a11y_bus, 'name': ':1.99'}
        with mock.patch.object(observer, 'owner', return_value=(':1.42', principal)) as owner, \
             mock.patch.object(observer, 'call', side_effect=[([],), ([(':1.99', '/actual/root')],)]):
            with self.assertRaisesRegex(RuntimeError, 'non-observation principal'):
                observer.request(value)
            self.assertEqual(observer.request(value), [':1.42', principal])
            self.assertEqual(owner.call_args_list[-1], mock.call(self.a11y_bus, ':1.99'))

    def test_bus_connection_authenticates_as_session_uid_and_restores_root(self):
        observer = self.observer()
        fresh = 'unix:path=/run/user/1000/at-spi/bus_9'
        observer.allowed.add(fresh)
        observer.Gio = object()
        observer.socket_identities = {address: None for address in observer.allowed}
        principal = self.principal()
        lstat = SimpleNamespace(st_dev=1, st_ino=2, st_uid=1000, st_mode=0o100755)
        patches = lambda: (mock.patch.object(GUEST.os, 'seteuid'),
                            mock.patch.object(GUEST, 'check_socket_peer', return_value=principal),
                            mock.patch.object(GUEST, 'connection_identity', return_value=principal),
                            mock.patch.object(GUEST, 'same_process', return_value=None),
                            mock.patch.object(GUEST.Path, 'lstat', return_value=lstat),
                            mock.patch.object(GUEST.os, 'dup', return_value=99),
                            mock.patch.object(GUEST.socket, 'socket'))
        connection = mock.Mock()
        entered = patches()
        with entered[0] as euid, entered[1], entered[2], entered[3], entered[4], entered[5], entered[6], \
             mock.patch.object(GUEST, 'bus_connection', return_value=connection) as dial:
            self.assertIs(observer.connection(fresh), connection)
        self.assertEqual(dial.call_count, 1)
        self.assertEqual(euid.call_args_list, [mock.call(1000), mock.call(0)])
        # Root is restored even when the handshake itself fails.
        observer.connections.pop(fresh)
        entered = patches()
        with entered[0] as euid, entered[1], entered[2], entered[3], entered[4], entered[5], entered[6], \
             mock.patch.object(GUEST, 'bus_connection', side_effect=RuntimeError('handshake broke')):
            with self.assertRaisesRegex(RuntimeError, 'handshake broke'):
                observer.connection(fresh)
        self.assertEqual(euid.call_args_list, [mock.call(1000), mock.call(0)])

    def test_per_message_kernel_credentials_bind_actual_spawned_child_not_socketpair_creator(self):
        controller, child_channel = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        controller.setsockopt(socket.SOL_SOCKET, socket.SO_PASSCRED, 1)
        controller.settimeout(3)
        code = ('import socket,sys; s=socket.socket(fileno=int(sys.argv[1])); '
                's.sendall(b\'{"operation":"owner","address":"unix:path=/run/user/1000/bus",'
                '"name":"org.a11y.Bus"}\'); s.recv(65536)')
        child = subprocess.Popen([sys.executable, '-c', code, str(child_channel.fileno())],
                                 pass_fds=(child_channel.fileno(),), stdin=subprocess.DEVNULL)
        child_channel.close()
        try:
            principal = GUEST.proc_identity(child.pid, os.getuid())
            observer = SimpleNamespace(request=mock.Mock(return_value=[':1.42', self.principal()]))
            with mock.patch.object(GUEST, 'UID', os.getuid()):
                self.assertTrue(GUEST.dispatch_identity(controller, observer, principal, os.getgid(), GUEST.Deadline(3)))
            child.wait(timeout=3)
            self.assertEqual(child.returncode, 0)
            observer.request.assert_called_once_with(
                {'operation': 'owner', 'address': self.user_bus, 'name': 'org.a11y.Bus'}, None)
        finally:
            controller.close()
            if child.poll() is None:
                child.kill()
            child.wait(timeout=3)

    def test_truncated_forged_and_excessive_ancillary_packets_close_every_received_fd(self):
        principal = self.principal(os.getpid())
        for failure in ('truncated', 'control-truncated', 'sender', 'missing-credentials',
                        'missing-fd', 'extra-fd', 'owner-fd'):
            with self.subTest(failure=failure), tempfile.TemporaryFile() as file:
                descriptors = [os.dup(file.fileno()) for _ in range(2 if failure == 'extra-fd' else 1)]
                if failure == 'missing-fd':
                    for descriptor in descriptors:
                        os.close(descriptor)
                    descriptors = []
                credentials = GUEST.struct.pack('3i',
                    principal['pid'] + (1 if failure == 'sender' else 0), 1000, 1000)
                ancillary = [] if failure == 'missing-credentials' else [
                    (socket.SOL_SOCKET, socket.SCM_CREDENTIALS, credentials)]
                if descriptors:
                    ancillary.append((socket.SOL_SOCKET, socket.SCM_RIGHTS, GUEST.array.array('i', descriptors).tobytes()))
                operation = 'owner' if failure == 'owner-fd' else 'socket'
                raw = json.dumps({'operation': operation, 'address': self.user_bus, 'name': None}).encode()
                flags = {'truncated': socket.MSG_TRUNC, 'control-truncated': socket.MSG_CTRUNC}.get(failure, 0)
                channel = SimpleNamespace(recvmsg=lambda *args: (raw, ancillary, flags, None))
                observer = SimpleNamespace(request=mock.Mock())
                with mock.patch.object(GUEST, 'proc_identity', return_value=principal):
                    with self.assertRaises(RuntimeError):
                        GUEST.dispatch_identity(channel, observer, principal, 1000, GUEST.Deadline(3))
                observer.request.assert_not_called()
                for descriptor in descriptors:
                    with self.assertRaises(OSError):
                        os.fstat(descriptor)

    def test_root_rejects_unobserved_or_changed_child_process_receipts(self):
        observer = self.observer()
        principal = self.principal()
        observer.principals = {42: principal}
        observation = {'trees': [], 'atspi': dict.fromkeys(
            ('registry', 'session_bus_peer', 'bus_peer', 'launcher'), principal)}
        observation['atspi']['peers'] = [principal]
        with mock.patch.object(observer, 'connection'), mock.patch.object(GUEST, 'proc_identity', return_value=principal):
            observer.verify(observation)
            for changed in (dict(principal, pid=43), dict(principal, exe_sha256='b' * 64)):
                observation['atspi']['registry'] = changed
                with self.assertRaises(RuntimeError):
                    observer.verify(observation)

    def test_missing_file_and_later_cleanup_never_replace_first_terminal_prepare_failure(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            first = {'schema': 1, 'operation': 'prepare', 'error': 'original controlled permission failure'}
            GUEST.save(directory, 'failure.json', first)
            actual_read = GUEST.read_bytes
            with mock.patch.object(GUEST, 'read_bytes', side_effect=lambda path: actual_read(path, os.getuid())):
                GUEST.retain_failure(directory, 'stop', {'operation': 'stop', 'error': 'later cleanup failure'})
                with mock.patch.object(GUEST, 'ROOT', directory.parent), \
                     mock.patch.object(GUEST, 'load_claim', return_value={}), \
                     mock.patch.object(GUEST, 'private_directory'), \
                     mock.patch.object(GUEST, 'retrieve_file', side_effect=FileNotFoundError('snapshot.json')), \
                     mock.patch.object(GUEST.os, 'geteuid', return_value=0), \
                     mock.patch.object(sys, 'argv', ['helper', 'file', json.dumps({'nonce': NONCE, 'name': 'snapshot.json'})]), \
                     mock.patch.object(sys, 'stdout', new_callable=io.StringIO), \
                     mock.patch.object(GUEST, 'retained_files', return_value=['failure.json']), \
                     mock.patch.object(GUEST, 'retain_failure', wraps=GUEST.retain_failure) as retain:
                    with self.assertRaises(SystemExit):
                        GUEST.main()
                    self.assertEqual(retain.call_args.args[1], 'file')
            self.assertEqual(json.loads((directory / 'failure.json').read_bytes()), first)
            clean = directory / 'fresh'
            clean.mkdir()
            GUEST.retain_failure(clean, 'prepare', first)
            self.assertEqual(json.loads((clean / 'failure.json').read_bytes()), first)
            GUEST.retain_failure(clean, 'file', {'operation': 'file'})
            self.assertEqual(json.loads((clean / 'failure.json').read_bytes()), first)


class ControlledAtspi(unittest.TestCase):
    """Semantic validation of controlled public-object data, not native evidence."""
    def context(self):
        boot = Path('/proc/sys/kernel/random/boot_id').read_text().strip()
        def principal(pid, exe):
            return {'pid': pid, 'uid': 1000, 'start_ticks': pid * 5, 'exe': exe,
                    'exe_sha256': str(pid % 10) * 64, 'boot_id': boot}
        shell = principal(10, '/usr/bin/gnome-shell')
        files = principal(11, '/usr/bin/nautilus')
        settings = principal(12, '/usr/bin/gnome-control-center')
        def node(pid, path, name, role, states):
            process = {10: shell, 11: files, 12: settings}[pid]
            return {'atspi': {'bus_name': ':1.' + str(pid), 'path': path, 'id_domain': 'AT-SPI'},
                    'name': name, 'role_name': role, 'states': states,
                    'process': copy.deepcopy(process), 'children': []}
        roots = [node(10, '/shell', 'GNOME Shell', 'application', []),
                 node(11, '/files', 'Files', 'application', []),
                 node(12, '/settings', 'Settings', 'application', [])]
        roots[0]['children'] = [node(10, '/shell/selected', 'Files', 'push button', [23, 25, 30])]
        roots[1]['children'] = [node(11, '/files/first', 'first', 'frame', [25, 30]),
                                node(11, '/files/second', 'second', 'frame', [25, 30])]
        roots[2]['children'] = [node(12, '/settings/network', 'Settings', 'frame', [1, 25, 30])]
        row = node(12, '/settings/network/nav', '', 'list item', [23, 25, 30])
        row['children'] = [node(12, '/settings/network/nav/label', 'Network', 'label', [25, 30])]
        roots[2]['children'][0]['children'] = [row]
        fixture = {'directories': ['/run/owned/first', '/run/owned/second'], 'processes': [files, settings]}
        return roots, fixture, shell

    def test_selection_keeps_own_shell_id_and_active_window_independent(self):
        trees, fixture, shell = self.context()
        windows, selection = GUEST.window_context(trees, fixture, shell)
        self.assertEqual(len(windows), 3)
        self.assertEqual(selection['selected'][0]['atspi']['path'], '/shell/selected')
        self.assertEqual(selection['selected'][0]['process']['pid'], shell['pid'])
        self.assertEqual(selection['active_windows'][0]['role'], 'settings')
        settings_window = selection['active_windows'][0]
        self.assertEqual(settings_window['name'], 'Settings')
        self.assertEqual(settings_window['panel_evidence'][0]['selected_object']['atspi']['path'], '/settings/network/nav')
        self.assertEqual(settings_window['panel_evidence'][0]['label_objects'][0]['name'], 'Network')
        self.assertEqual(settings_window['accessibility_tree'], trees[2]['children'][0])
        self.assertNotIn(selection['selected'][0]['atspi'], [w['atspi'] for w in windows])
        self.assertEqual(selection['objects'], [trees[0]])
        trees[0]['children'][0]['states'] = []
        self.assertEqual(GUEST.window_context(trees, fixture, shell)[1]['selected'], [])

    def test_selected_network_button_carries_panel_identity_like_legacy_list_item(self):
        # Observed GNOME 51.1 tree: the sidebar exposes categories as buttons,
        # the selected Network button carrying its own label identity.
        for role in ('button', 'list item'):
            trees, fixture, shell = self.context()
            window = trees[2]['children'][0]
            row = window['children'][0]
            row['role_name'] = role
            row['name'] = 'Network'
            with self.subTest(role=role):
                windows, selection = GUEST.window_context(trees, fixture, shell)
                evidence = selection['active_windows'][0]['panel_evidence'][0]
                self.assertEqual(evidence['selected_object']['atspi']['path'], '/settings/network/nav')
                self.assertEqual(evidence['label_objects'][0]['name'], 'Network')
        trees, fixture, shell = self.context()
        row = trees[2]['children'][0]['children'][0]
        row['role_name'] = 'button'
        row['name'] = 'Network'
        row['states'] = [25, 30]
        with self.assertRaises(RuntimeError):
            GUEST.window_context(trees, fixture, shell)

    def test_network_label_requires_selected_visible_original_descendant_not_window_title(self):
        for change in ('unselected', 'hidden-label', 'foreign-label', 'title-only'):
            trees, fixture, shell = self.context()
            window = trees[2]['children'][0]
            row = window['children'][0]
            label = row['children'][0]
            if change == 'unselected':
                row['states'] = [25, 30]
            elif change == 'hidden-label':
                label['states'] = []
            elif change == 'foreign-label':
                label['process']['uid'] = 42
            else:
                window['name'] = 'Network'
                window['children'] = []
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                GUEST.window_context(trees, fixture, shell)

    def test_missing_foreign_stale_duplicate_hidden_or_extra_context_fails(self):
        changes = ('missing-shell', 'stale-shell', 'foreign-app', 'missing-window',
                   'duplicate-id', 'hidden-window', 'unowned-directory', 'wrong-panel',
                   'two-active', 'extra-window')
        for change in changes:
            trees, fixture, shell = self.context()
            if change == 'missing-shell':
                trees.pop(0)
            elif change == 'stale-shell':
                trees[0]['process']['start_ticks'] += 1
            elif change == 'foreign-app':
                trees[1]['children'][0]['process']['uid'] = 42
            elif change == 'missing-window':
                trees[1]['children'].pop()
            elif change == 'duplicate-id':
                trees[1]['children'][1]['atspi'] = trees[1]['children'][0]['atspi']
            elif change == 'hidden-window':
                trees[1]['children'][0]['states'] = [30]
            elif change == 'unowned-directory':
                trees[1]['children'][0]['name'] = 'unrelated'
            elif change == 'wrong-panel':
                trees[2]['children'][0]['children'][0]['children'][0]['name'] = 'Appearance'
            elif change == 'two-active':
                trees[1]['children'][0]['states'].append(1)
            else:
                trees[1]['children'].append(copy.deepcopy(trees[1]['children'][0]))
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                GUEST.window_context(trees, fixture, shell)

    def test_inactive_fixture_returns_observable_switcher_state(self):
        # Round-23: the app switcher holds a shell grab while Super is
        # held, so no-active-window is a pollable observation (host
        # predicates judge readiness), not FixtureNotReady. The states and
        # shell focus the old raise formatted ride in the observation.
        trees, fixture, shell = self.context()
        trees[2]['children'][0]['states'] = [25, 30]
        trees[0]['children'][0]['states'] = [12, 23, 25, 30]
        windows, selection = GUEST.window_context(trees, fixture, shell)
        self.assertEqual(selection['active_windows'], [])
        self.assertEqual(sorted(w['role'] for w in windows), ['files-first', 'files-second', 'settings'])
        self.assertTrue(all(25 in w['states'] and 30 in w['states'] for w in windows))
        settings = [w for w in windows if w['role'] == 'settings'][0]
        self.assertTrue(settings['panel_evidence'])
        self.assertEqual([n['name'] for n in selection['selected']], ['Files'])
        self.assertEqual([n['name'] for n in selection['focused']], ['Files'])

    def test_until_ready_retries_empty_active_until_settings(self):
        seen = [{'selection': {'active_windows': []}} for _ in range(2)]
        seen.append({'selection': {'active_windows': [{'role': 'settings'}]}})
        calls = []
        def probe():
            calls.append(True)
            return seen[min(len(calls) - 1, 2)]
        with mock.patch.object(GUEST, 'READINESS_POLL_GAP_S', 0):
            result = GUEST.snapshot_until_ready(probe, [], GUEST.Deadline(20))
        self.assertEqual(result, seen[2])
        self.assertEqual(len(calls), 3)

    def test_until_ready_reports_persistent_empty_active_as_not_ready(self):
        calls = []
        def probe():
            calls.append(True)
            return {'selection': {'active_windows': []}}
        deadline = GUEST.Deadline(20)
        deadline.end = GUEST.time.monotonic() + 0.25
        with mock.patch.object(GUEST, 'READINESS_POLL_GAP_S', 0):
            with self.assertRaises(RuntimeError) as failed:
                GUEST.snapshot_until_ready(probe, [], deadline)
        message = str(failed.exception)
        self.assertIn('never became ready', message)
        self.assertIn('attempts=', message)
        self.assertIsInstance(failed.exception.__cause__, GUEST.FixtureNotReady)
        self.assertIn('not actually active', str(failed.exception.__cause__))
        self.assertGreater(len(calls), 1)

    def test_light_context_skips_shell_tree_requirement(self):
        trees, fixture, shell = self.context()
        windows, selection = GUEST.window_context(trees[1:], fixture, shell, require_shell=False)
        self.assertEqual(len(windows), 3)
        self.assertEqual(selection['active_windows'][0]['role'], 'settings')
        self.assertEqual(selection['selected'], [])
        self.assertEqual(selection['focused'], [])

    def test_full_context_still_requires_original_shell_tree(self):
        trees, fixture, shell = self.context()
        with self.assertRaises(RuntimeError) as failed:
            GUEST.window_context(trees[1:], fixture, shell)
        self.assertEqual(str(failed.exception),
                         'original Shell public AT-SPI application tree unavailable or ambiguous')

    def test_light_context_reports_incomplete_inventory_as_not_ready(self):
        trees, fixture, shell = self.context()
        trees[2]['children'] = []
        with self.assertRaises(GUEST.FixtureNotReady) as failed:
            GUEST.window_context(trees[1:], fixture, shell, require_shell=False)
        self.assertIn('actual fixture window inventory is incomplete', str(failed.exception))

    def test_light_readiness_walks_fixture_applications_only(self):
        trees, fixture, shell = self.context()
        claim = {'fixture': fixture}
        admitted = {'session': {'shell': shell}}
        environment, deadline = object(), object()
        with mock.patch.object(GUEST, 'public_observation',
                               return_value={'trees': trees[1:]}) as observed:
            windows, selection = GUEST.light_readiness(claim, admitted, environment, deadline)
        observed.assert_called_once_with(environment, admitted, deadline,
                                         only_exes=set(GUEST.APPS))
        self.assertEqual(len(windows), 3)
        self.assertEqual(selection['active_windows'][0]['role'], 'settings')

    def test_probe_gates_full_snapshot_behind_light_readiness(self):
        args, claim, admitted, environment, deadline, cache = (object() for _ in range(6))
        stale = GUEST.FixtureNotReady('actual fixture window inventory is incomplete')
        with mock.patch.object(GUEST, 'light_readiness', side_effect=stale) as light, \
             mock.patch.object(GUEST, 'snapshot') as full:
            with self.assertRaises(GUEST.FixtureNotReady):
                GUEST.readiness_probe(args, claim, admitted, environment, deadline, cache)
            light.assert_called_once_with(claim, admitted, environment, deadline)
            full.assert_not_called()
        confirmed = {'selection': {'active_windows': [{'role': 'settings'}]}}
        with mock.patch.object(GUEST, 'light_readiness', return_value=None) as light, \
             mock.patch.object(GUEST, 'snapshot', return_value=confirmed) as full:
            self.assertIs(GUEST.readiness_probe(args, claim, admitted, environment, deadline, cache),
                          confirmed)
            light.assert_called_once_with(claim, admitted, environment, deadline)
            full.assert_called_once_with(args, claim, admitted, environment, deadline, cache)


class ControlledObservationEvidence(unittest.TestCase):
    """Timeout/state evidence semantics; not native qualification."""

    def test_observation_timeout_retries_as_fixture_not_ready(self):
        self.assertTrue(issubclass(GUEST.ObservationTimeout, GUEST.FixtureNotReady))
        with self.assertRaises(GUEST.FixtureNotReady):
            raise GUEST.ObservationTimeout('expired')

    def test_worker_timeout_exit_maps_to_retryable_timeout(self):
        self.assertIsNone(GUEST.check_worker_status(0, 'anything'))
        with self.assertRaises(GUEST.ObservationTimeout) as timeout:
            GUEST.check_worker_status(GUEST.WORKER_TIMEOUT_EXIT, 'observe progress nodes=2000 elapsed_ms=24000')
        self.assertIn('nodes=2000', str(timeout.exception))
        with self.assertRaises(RuntimeError) as failed:
            GUEST.check_worker_status(1, 'boom')
        self.assertNotIsInstance(failed.exception, GUEST.FixtureNotReady)
        self.assertIn('boom', str(failed.exception))

    def test_worker_main_reports_own_deadline_as_exit_ten(self):
        body = io.BytesIO(json.dumps({'compositor': {}, 'budget_s': 5}).encode())
        with mock.patch.object(GUEST.sys, 'argv', ['guest', '_observe', '99']), \
             mock.patch.object(GUEST.sys, 'stdin', SimpleNamespace(buffer=body)), \
             mock.patch.object(GUEST.socket, 'socket'), \
             mock.patch.object(GUEST.traceback, 'print_exc'), \
             mock.patch.object(GUEST, 'session_observe', side_effect=TimeoutError('expired')):
            with self.assertRaises(SystemExit) as done:
                GUEST.main()
        self.assertEqual(done.exception.code, GUEST.WORKER_TIMEOUT_EXIT)

    def test_first_state_error_survives_later_timeouts(self):
        deadline = GUEST.Deadline(25)
        calls = []

        def attempt():
            calls.append(1)
            if len(calls) == 1:
                raise GUEST.FixtureNotReady('tab inventory []')
            deadline.end = 0
            raise GUEST.ObservationTimeout('finite public observation deadline expired')

        with mock.patch.object(GUEST.time, 'sleep'):
            with self.assertRaises(RuntimeError) as failed:
                GUEST.snapshot_until_ready(attempt, [], deadline)
        message = str(failed.exception)
        self.assertIn('first: FixtureNotReady: tab inventory []', message)
        self.assertIn('last: ObservationTimeout: finite public observation deadline expired', message)
        self.assertIsInstance(failed.exception.__cause__, GUEST.ObservationTimeout)

    def test_readiness_backoff_gives_startup_air_between_samples(self):
        deadline = GUEST.Deadline(25)
        calls = []

        def attempt():
            calls.append(1)
            if len(calls) == 1:
                raise GUEST.FixtureNotReady('tab inventory []')
            raise TimeoutError('expired')

        with mock.patch.object(GUEST.time, 'sleep') as slept:
            with self.assertRaises(RuntimeError):
                GUEST.snapshot_until_ready(attempt, [], deadline)
        slept.assert_called_once_with(GUEST.READINESS_POLL_GAP_S)
        self.assertEqual(GUEST.READINESS_POLL_GAP_S, 10.0)

    def test_timeout_only_run_reports_last_without_first(self):
        deadline = GUEST.Deadline(25)
        deadline.end = 0

        def attempt():
            raise GUEST.ObservationTimeout('expired')

        with mock.patch.object(GUEST.time, 'sleep'):
            with self.assertRaises(RuntimeError) as failed:
                GUEST.snapshot_until_ready(attempt, [], deadline)
        self.assertIn('last: ObservationTimeout: expired', str(failed.exception))
        self.assertNotIn('first:', str(failed.exception))

    def test_setup_deadline_reports_retained_first_state(self):
        deadline = GUEST.Deadline(25)
        calls = []

        def attempt():
            calls.append(1)
            if len(calls) == 1:
                raise GUEST.FixtureNotReady('tab inventory []')
            raise TimeoutError('guest operation absolute monotonic deadline expired')

        with mock.patch.object(GUEST.time, 'sleep'):
            with self.assertRaises(RuntimeError) as failed:
                GUEST.snapshot_until_ready(attempt, [], deadline)
        message = str(failed.exception)
        self.assertIn('first: FixtureNotReady: tab inventory []', message)
        self.assertIn('last: TimeoutError: guest operation absolute monotonic deadline expired', message)
        self.assertIsInstance(failed.exception.__cause__, TimeoutError)

    def test_setup_deadline_without_state_reports_last(self):
        deadline = GUEST.Deadline(25)

        def attempt():
            raise TimeoutError('guest operation absolute monotonic deadline expired')

        with mock.patch.object(GUEST.time, 'sleep'):
            with self.assertRaises(RuntimeError) as failed:
                GUEST.snapshot_until_ready(attempt, [], deadline)
        self.assertIn('last: TimeoutError: guest operation absolute monotonic deadline expired',
                      str(failed.exception))
        self.assertNotIn('first:', str(failed.exception))

    def test_inactive_settings_counts_as_state_not_timeout(self):
        deadline = GUEST.Deadline(25)
        deadline.end = 0

        def attempt():
            return {'selection': {'active_windows': [
                {'role': 'files-first', 'name': 'first', 'process': {'pid': 5001}}]}}

        with mock.patch.object(GUEST.time, 'sleep'):
            with self.assertRaises(RuntimeError) as failed:
                GUEST.snapshot_until_ready(attempt, [], deadline)
        self.assertIn('original Settings Network window is not actually active', str(failed.exception))
        self.assertIn("active=('files-first', 'first', 5001)", str(failed.exception))

    def test_inactive_settings_without_identity_still_reports(self):
        deadline = GUEST.Deadline(25)
        deadline.end = 0

        def attempt():
            return {'selection': {'active_windows': [{'role': 'files-first'}]}}

        with mock.patch.object(GUEST.time, 'sleep'):
            with self.assertRaises(RuntimeError) as failed:
                GUEST.snapshot_until_ready(attempt, [], deadline)
        self.assertIn('original Settings Network window is not actually active', str(failed.exception))
        self.assertIn("active=('files-first', None, None)", str(failed.exception))

    def test_ready_snapshot_returns_without_sleep(self):
        deadline = GUEST.Deadline(25)
        expected = {'selection': {'active_windows': [{'role': 'settings'}]}}
        with mock.patch.object(GUEST.time, 'sleep') as slept:
            self.assertIs(GUEST.snapshot_until_ready(lambda: expected, [], deadline), expected)
        slept.assert_not_called()

    def test_drain_recovers_pipe_bytes_without_blocking(self):
        out_read, out_write = os.pipe()
        err_read, err_write = os.pipe()
        os.write(out_write, b'{"partial": true')
        os.write(err_write, b'observe progress nodes=2000 elapsed_ms=24000')
        os.close(out_write)
        os.close(err_write)
        out_stream = os.fdopen(out_read, 'rb')
        err_stream = os.fdopen(err_read, 'rb')
        try:
            worker = SimpleNamespace(stdout=out_stream, stderr=err_stream)
            streams = {out_stream: bytearray(), err_stream: bytearray()}
            GUEST.drain_worker_streams(worker, streams)
            self.assertEqual(bytes(streams[out_stream]), b'{"partial": true')
            self.assertEqual(bytes(streams[err_stream]), b'observe progress nodes=2000 elapsed_ms=24000')
        finally:
            out_stream.close()
            err_stream.close()

    def test_drain_leaves_empty_pipes_alone(self):
        out_read, out_write = os.pipe()
        err_read, err_write = os.pipe()
        out_stream = os.fdopen(out_read, 'rb')
        err_stream = os.fdopen(err_read, 'rb')
        try:
            worker = SimpleNamespace(stdout=out_stream, stderr=err_stream)
            streams = {out_stream: bytearray(b'kept'), err_stream: bytearray()}
            GUEST.drain_worker_streams(worker, streams)
            self.assertEqual(bytes(streams[out_stream]), b'kept')
            self.assertEqual(bytes(streams[err_stream]), b'')
        finally:
            out_stream.close()
            err_stream.close()
            os.close(out_write)
            os.close(err_write)

    def test_stale_tree_names_retry_wedged_peer_stays_fatal(self):
        for name in ('org.freedesktop.DBus.Error.UnknownMethod',
                     'org.freedesktop.DBus.Error.UnknownObject',
                     'org.freedesktop.DBus.Error.UnknownInterface',
                     'org.freedesktop.DBus.Error.ServiceUnknown'):
            with self.subTest(name=name):
                self.assertTrue(GUEST.stale_tree_message('GDBus.Error:' + name + ': gone'))
        for text in ('GDBus.Error:org.freedesktop.DBus.Error.NoReply: slow peer',
                     'g-dbus-error-quark: timeout', '', None, 19):
            with self.subTest(text=text):
                self.assertFalse(GUEST.stale_tree_message(text))

    def test_worker_stale_tree_exit_maps_to_retryable_timeout(self):
        with self.assertRaises(GUEST.ObservationTimeout) as timeout:
            GUEST.check_worker_status(GUEST.WORKER_STALE_TREE_EXIT, 'UnknownMethod on /org/tuna/Shell/a11y/x')
        self.assertIn('changed during observation', str(timeout.exception))

    def test_worker_main_reports_torn_tree_as_exit_eleven(self):
        body = io.BytesIO(json.dumps({'compositor': {}, 'budget_s': 5}).encode())
        with mock.patch.object(GUEST.sys, 'argv', ['guest', '_observe', '99']), \
             mock.patch.object(GUEST.sys, 'stdin', SimpleNamespace(buffer=body)), \
             mock.patch.object(GUEST.socket, 'socket'), \
             mock.patch.object(GUEST.traceback, 'print_exc'), \
             mock.patch.object(GUEST, 'session_observe', side_effect=GUEST.FixtureNotReady('torn')):
            with self.assertRaises(SystemExit) as done:
                GUEST.main()
        self.assertEqual(done.exception.code, GUEST.WORKER_STALE_TREE_EXIT)

    def test_torn_tree_read_retries_instead_of_crashing(self):
        user_bus = 'unix:path=/run/user/1000/bus'
        a11y_bus = 'unix:path=/run/user/1000/at-spi/bus_0'

        class Variant:
            def __init__(self, signature, value):
                self.value = value
            def unpack(self):
                return self.value

        class FakeGError(Exception):
            def __init__(self, message):
                super().__init__(message)
                self.message = message

        principal = {'pid': 42, 'uid': 1000, 'start_ticks': 123, 'exe': '/usr/bin/dbus-broker',
                     'exe_sha256': 'a' * 64, 'boot_id': 'controlled-boot'}

        def observe(churn):
            def identity(channel, deadline, operation, address, name=None, descriptor=None):
                return principal if operation == 'socket' else [':1.42', principal]
            streams = [SimpleNamespace(get_stream=lambda: SimpleNamespace(
                get_socket=lambda: SimpleNamespace(get_fd=lambda: 91))) for _ in range(2)]
            def call(connection, bus, path, interface, method, parameters, deadline, Gio):
                if method == 'GetAddress':
                    return (a11y_bus,)
                if method == 'GetCurrentState':
                    return (1, [], [], {})
                if method == 'GetChildren':
                    if path == '/org/a11y/atspi/accessible/root':
                        return ([(':1.50', '/app')],)
                    self.fail('walk reached past the torn node read')
                if method == 'GetAll':
                    raise churn
                self.fail('unexpected child DBus query: ' + method)
            modules = {'gi': SimpleNamespace(require_version=lambda *args: None),
                       'gi.repository': SimpleNamespace(
                           Gio=object(), GLib=SimpleNamespace(Variant=Variant, GError=FakeGError))}
            with mock.patch.dict(sys.modules, modules), \
                 mock.patch.object(GUEST.os, 'geteuid', return_value=1000), \
                 mock.patch.object(GUEST, 'bus_connection', side_effect=streams), \
                 mock.patch.object(GUEST, 'identity_request', side_effect=identity), \
                 mock.patch.object(GUEST, 'dbus_call', side_effect=call), \
                 mock.patch.object(GUEST, 'read_gio_settings', return_value={}), \
                 mock.patch.object(GUEST, 'proc_identity', side_effect=AssertionError('unprivileged proc read')), \
                 mock.patch.object(GUEST, 'check_socket_peer', side_effect=AssertionError('unprivileged identity read')):
                return GUEST.session_observe({'compositor': principal}, GUEST.Deadline(3), object())

        for name in ('org.freedesktop.DBus.Error.UnknownMethod',
                     'org.freedesktop.DBus.Error.UnknownObject',
                     'org.freedesktop.DBus.Error.UnknownInterface',
                     'org.freedesktop.DBus.Error.ServiceUnknown'):
            with self.subTest(name=name), self.assertRaises(GUEST.FixtureNotReady):
                observe(FakeGError('GDBus.Error:' + name + ': No such interface on object at path /org/tuna/Shell/a11y/x'))
        with self.assertRaises(FakeGError):
            observe(FakeGError('GDBus.Error:org.freedesktop.DBus.Error.NoReply: wedged peer'))

    def test_heartbeat_reports_walk_progress(self):
        start = GUEST.time.monotonic()
        self.assertIsNone(GUEST.observe_progress(0, start))
        self.assertIsNone(GUEST.observe_progress(1, start))
        self.assertIsNone(GUEST.observe_progress(499, start))
        self.assertIsNone(GUEST.observe_progress(501, start))
        self.assertIsNone(GUEST.observe_progress(1999, start))
        self.assertRegex(GUEST.observe_progress(500, start),
                         r'^observe progress nodes=500 elapsed_ms=\d+ \(early\)$')
        self.assertRegex(GUEST.observe_progress(1000, start),
                         r'^observe progress nodes=1000 elapsed_ms=\d+ \(early\)$')
        line = GUEST.observe_progress(2000, start)
        self.assertRegex(line, r'^observe progress nodes=2000 elapsed_ms=\d+$')
        self.assertRegex(GUEST.observe_progress(4000, start), r'^observe progress nodes=4000 elapsed_ms=\d+$')

    def test_slow_walk_beat_names_the_stalled_path(self):
        start = 1000.0
        self.assertIsNone(GUEST.walk_beat(10, start, start, start + 4.9, '/org/a11y/atspi/x'))
        self.assertRegex(GUEST.walk_beat(10, start, start, start + 5.0, '/org/a11y/atspi/x'),
                         r'^observe slow-walk nodes=10 elapsed_ms=5000 path=/org/a11y/atspi/x$')
        self.assertRegex(GUEST.walk_beat(499, start, start, start + 24.0, '/root/child'),
                         r'^observe slow-walk nodes=499 elapsed_ms=24000 path=/root/child$')

    def test_slow_call_line_names_bus_path_and_method(self):
        self.assertEqual(GUEST.slow_call_line(':1.5', '/org/a11y/atspi/accessible/1', 'GetAll', 1900),
                         'observe slow-call bus=:1.5 path=/org/a11y/atspi/accessible/1 method=GetAll elapsed_ms=1900')


class WaitBusName(unittest.TestCase):
    def completed(self, stdout, returncode=0, stderr=b''):
        return SimpleNamespace(returncode=returncode, stdout=stdout, stderr=stderr)

    def test_owned_name_returns_without_sleep(self):
        deadline = GUEST.Deadline(25)
        with mock.patch.object(GUEST.subprocess, 'run',
                               return_value=self.completed(b'(true,)\n')) as ran, \
                mock.patch.object(GUEST.time, 'sleep') as slept:
            GUEST.wait_bus_name('org.gnome.Nautilus', {'WAYLAND_DISPLAY': 'x'}, 1000, deadline)
        self.assertEqual(ran.call_count, 1)
        argv, kwargs = ran.call_args[0][0], ran.call_args[1]
        self.assertEqual(argv, ['/usr/bin/gdbus', 'call', '--session', '--dest', 'org.freedesktop.DBus',
                                '--object-path', '/org/freedesktop/DBus',
                                '--method', 'org.freedesktop.DBus.NameHasOwner',
                                'org.gnome.Nautilus'])
        self.assertEqual(kwargs['env'], {'WAYLAND_DISPLAY': 'x'})
        self.assertEqual(kwargs['user'], GUEST.UID)
        self.assertEqual(kwargs['group'], 1000)
        self.assertGreater(kwargs['timeout'], 0)
        slept.assert_not_called()

    def test_unowned_name_polls_until_owned(self):
        deadline = GUEST.Deadline(25)
        with mock.patch.object(GUEST.subprocess, 'run', side_effect=[
                self.completed(b'(false,)\n'), self.completed(b'(true,)\n')]) as ran, \
                mock.patch.object(GUEST.time, 'sleep') as slept:
            GUEST.wait_bus_name('org.gnome.Nautilus', {}, 1000, deadline)
        self.assertEqual(ran.call_count, 2)
        slept.assert_called_once()

    def test_bus_query_failure_is_loud(self):
        deadline = GUEST.Deadline(25)
        with mock.patch.object(GUEST.subprocess, 'run',
                               return_value=self.completed(b'', 1, b'no bus')), \
                mock.patch.object(GUEST.time, 'sleep'):
            with self.assertRaises(RuntimeError) as failed:
                GUEST.wait_bus_name('org.gnome.Nautilus', {}, 1000, deadline)
        self.assertIn('session bus name query failed', str(failed.exception))

    def test_expired_deadline_raises_timeout(self):
        deadline = GUEST.Deadline(25)
        deadline.end = 0
        with mock.patch.object(GUEST.subprocess, 'run') as ran, \
                mock.patch.object(GUEST.time, 'sleep'):
            with self.assertRaises(TimeoutError):
                GUEST.wait_bus_name('org.gnome.Nautilus', {}, 1000, deadline)
        ran.assert_not_called()


class BusPrecheck(unittest.TestCase):
    def completed(self, stdout, returncode=0, stderr=b''):
        return SimpleNamespace(returncode=returncode, stdout=stdout, stderr=stderr)

    def test_owned_and_free_names_answer_once(self):
        deadline = GUEST.Deadline(25)
        with mock.patch.object(GUEST.subprocess, 'run',
                               return_value=self.completed(b'(true,)\n')) as ran:
            self.assertTrue(GUEST.bus_name_owned('org.gnome.Settings', {}, 1000, deadline))
        self.assertEqual(ran.call_count, 1)
        with mock.patch.object(GUEST.subprocess, 'run',
                               return_value=self.completed(b'(false,)\n')):
            self.assertFalse(GUEST.bus_name_owned('org.gnome.Settings', {}, 1000, deadline))

    def test_bus_query_failure_is_loud(self):
        deadline = GUEST.Deadline(25)
        with mock.patch.object(GUEST.subprocess, 'run',
                               return_value=self.completed(b'', 1, b'no bus')):
            with self.assertRaisesRegex(RuntimeError, 'session bus name query failed'):
                GUEST.bus_name_owned('org.gnome.Settings', {}, 1000, deadline)

    def test_precheck_refuses_owned_name_and_passes_free(self):
        deadline = GUEST.Deadline(25)
        with mock.patch.object(GUEST, 'bus_name_owned', side_effect=[False, True]):
            with self.assertRaisesRegex(RuntimeError, 'preexisting org.gnome.Settings bus-name owner'):
                GUEST.precheck_bus_names({}, 1000, deadline)
        with mock.patch.object(GUEST, 'bus_name_owned', return_value=False) as checked:
            GUEST.precheck_bus_names({}, 1000, deadline)
        self.assertEqual(checked.call_count, 2)

    def test_owner_probe_reports_pid_exe_and_ppid(self):
        runs = [self.completed(b"(':1.7',)\n"), self.completed(b'(uint32 2940,)\n')]
        stat = '2940 (gnome-control-c) S 2174 2940 0 0\n'
        with mock.patch.object(GUEST.subprocess, 'run', side_effect=runs) as ran, \
                mock.patch.object(GUEST.os, 'readlink', return_value='/usr/bin/gnome-control-center'), \
                mock.patch('builtins.open', mock.mock_open(read_data=stat)):
            probed = GUEST.bus_name_owner_probe('org.gnome.Settings', {}, 1000)
        self.assertEqual(probed, {'name': 'org.gnome.Settings', 'pid': 2940,
                                  'exe': '/usr/bin/gnome-control-center', 'ppid': 2174})
        self.assertEqual(ran.call_count, 2)
        methods = [call[0][0][-2] for call in ran.call_args_list]
        self.assertEqual(methods, ['org.freedesktop.DBus.GetNameOwner',
                                   'org.freedesktop.DBus.GetConnectionUnixProcessID'])
        values = [call[0][0][-1] for call in ran.call_args_list]
        self.assertEqual(values, ["'org.gnome.Settings'", "':1.7'"])

    def test_owner_probe_unowned_is_none_and_errors_are_dicts(self):
        with mock.patch.object(GUEST.subprocess, 'run',
                               return_value=self.completed(b'', 1, b'NameHasNoOwner')):
            self.assertIsNone(GUEST.bus_name_owner_probe('org.gnome.Settings', {}, 1000))
        with mock.patch.object(GUEST.subprocess, 'run',
                               return_value=self.completed(b'', 1, b'no bus')):
            probed = GUEST.bus_name_owner_probe('org.gnome.Settings', {}, 1000)
        self.assertEqual(probed['name'], 'org.gnome.Settings')
        self.assertIn('no bus', probed['error'])
        with mock.patch.object(GUEST.subprocess, 'run', side_effect=OSError('gone')):
            probed = GUEST.bus_name_owner_probe('org.gnome.Settings', {}, 1000)
        self.assertIn('gone', probed['error'])

    def test_owner_probe_vanished_owner_is_reported(self):
        runs = [self.completed(b"(':1.7',)\n"), self.completed(b'(uint32 2940,)\n')]
        with mock.patch.object(GUEST.subprocess, 'run', side_effect=runs), \
                mock.patch.object(GUEST.os, 'readlink', side_effect=OSError('gone')):
            probed = GUEST.bus_name_owner_probe('org.gnome.Settings', {}, 1000)
        self.assertEqual(probed['pid'], 2940)
        self.assertIn('vanished', probed['error'])

    def test_child_status_separates_running_handoff_and_reuse(self):
        running = SimpleNamespace(pid=101, poll=lambda: None)
        handoff = SimpleNamespace(pid=102, poll=lambda: 0)
        reused = SimpleNamespace(pid=103, poll=lambda: None)
        plan = [(['/usr/bin/nautilus'], 'files-first'),
                (['/usr/bin/gnome-control-center'], 'settings'),
                (['/usr/bin/nautilus'], 'files-second')]

        def readlink(path):
            if '101' in path:
                return '/usr/bin/nautilus'
            if '103' in path:
                return '/usr/bin/other'
            raise OSError('gone')

        with mock.patch.object(GUEST.os, 'readlink', side_effect=readlink), \
                mock.patch('builtins.open', side_effect=OSError('gone')):
            statuses = GUEST.format_child_status([running, handoff, reused], plan)
        self.assertEqual(statuses['files-first']['pid'], 101)
        self.assertEqual(statuses['files-first']['exe'], '/usr/bin/nautilus')
        self.assertEqual((statuses['files-first']['state'], statuses['files-first']['wchan']), ('?', '?'))
        self.assertEqual(statuses['settings']['status'], 0)
        self.assertEqual(statuses['settings']['exe'], '<exited>')
        self.assertNotIn('state', statuses['settings'])
        self.assertEqual(statuses['files-second']['exe'], '/usr/bin/other')

    def test_child_status_reports_scheduler_state_and_wchan(self):
        running = SimpleNamespace(pid=101, poll=lambda: None)
        plan = [(['/usr/bin/gnome-control-center'], 'settings')]
        status = 'Name:\tgnome-control-center\nState:\tS (sleeping)\nPid:\t101\n'
        with mock.patch.object(GUEST.os, 'readlink', return_value='/usr/bin/gnome-control-center'), \
                mock.patch('builtins.open', mock.mock_open(read_data=status)) as opened:
            opened.side_effect = [mock.mock_open(read_data=status).return_value,
                                  mock.mock_open(read_data='poll_schedule_timeout').return_value]
            statuses = GUEST.format_child_status([running], plan)
        self.assertEqual(statuses['settings']['state'], 'S')
        self.assertEqual(statuses['settings']['wchan'], 'poll_schedule_timeout')


class FixtureCensus(unittest.TestCase):
    def test_summary_includes_every_fixture_node_regardless_of_role_or_states(self):
        trees = [
            {'process': {'exe': '/usr/bin/nautilus', 'pid': 1}, 'role_name': 'frame',
             'name': 'first', 'states': [25, 30], 'children': []},
            {'process': {'exe': '/usr/bin/gnome-control-center', 'pid': 2}, 'role_name': 'window',
             'name': 'Settings', 'states': [], 'children': [
                {'process': {'exe': '/usr/bin/gnome-control-center', 'pid': 2}, 'role_name': 'label',
                 'name': 'x', 'states': [25], 'children': []}]},
            {'process': {'exe': '/usr/bin/gnome-shell', 'pid': 3}, 'role_name': 'window',
             'name': 'shell', 'states': [25, 30], 'children': []},
        ]
        summary = GUEST.fixture_node_summary(trees)
        self.assertEqual([(entry['pid'], entry['role'], entry['states']) for entry in summary],
                         [(1, 'frame', [25, 30]), (2, 'window', []), (2, 'label', [25])])

    def test_admit_roots_resolves_once_and_drops_foreign_exes(self):
        resolved = []

        def resolve(bus_name):
            resolved.append(bus_name)
            exe = {'a': '/usr/bin/nautilus', 'b': '/usr/bin/gnome-shell'}[bus_name]
            return 'u-' + bus_name, {'pid': 10 + len(resolved), 'exe': exe}

        owners = {'a': ('u-a', {'pid': 1, 'exe': '/usr/bin/nautilus'})}
        peers = {}
        admitted = GUEST.admit_roots_by_owner(
            [('a', '/r1'), ('b', '/r2')], owners, peers, {'/usr/bin/nautilus'}, resolve)
        self.assertEqual(admitted, [('a', '/r1')])
        self.assertEqual(resolved, ['b'])
        self.assertIn('b', owners)
        self.assertEqual(peers[11]['exe'], '/usr/bin/gnome-shell')

    def test_summary_truncates_names_and_ignores_foreign_exes(self):
        trees = [{'process': {'exe': '/usr/bin/other', 'pid': 9}, 'role_name': 'frame',
                  'name': 'y', 'states': [25, 30], 'children': []},
                 {'process': {'exe': '/usr/bin/nautilus', 'pid': 1}, 'role_name': 'frame',
                  'name': 'n' * 100, 'states': [25], 'children': []}]
        summary = GUEST.fixture_node_summary(trees)
        self.assertEqual(len(summary), 1)
        self.assertEqual(summary[0]['name'], 'n' * 60)


class QuietIndexers(unittest.TestCase):
    def completed(self, stdout, returncode=0, stderr=b''):
        return SimpleNamespace(returncode=returncode, stdout=stdout, stderr=stderr)

    def schemas_present(self):
        return (GUEST.TRACKER_SCHEMA + '\norg.foo.Bar\n').encode()

    def test_absent_schema_returns_gracefully(self):
        with mock.patch.object(GUEST.subprocess, 'run',
                               return_value=self.completed(b'org.foo.Bar\n')) as ran:
            self.assertEqual(GUEST.quiet_indexers({}, 1000, GUEST.Deadline(25)),
                             {'miners': 'absent'})
        self.assertEqual(ran.call_count, 1)

    def test_happy_path_sets_reads_back_and_resets_miners(self):
        keys = ('index-recursive-directories\nindex-single-directories\nthrottle\n').encode()
        runs = [self.completed(self.schemas_present()), self.completed(keys),
                self.completed(b''), self.completed(b''),
                self.completed(b'[]\n'), self.completed(b'@as []\n')]
        with mock.patch.object(GUEST.subprocess, 'run', side_effect=runs) as ran, \
                mock.patch.object(GUEST, '_cmdline_pids', side_effect=[[222, 111], []]) as scanned, \
                mock.patch.object(GUEST.os, 'kill') as killed:
            result = GUEST.quiet_indexers({}, 1000, GUEST.Deadline(25))
        self.assertEqual(result, {'miners': 'idled', 'index_dirs': [], 'killed': [111, 222]})
        set_argv = [call[0][0] for call in ran.call_args_list[2:4]]
        self.assertEqual(set_argv[0][1:], ['set', GUEST.TRACKER_SCHEMA, 'index-recursive-directories', '[]'])
        self.assertEqual(set_argv[1][1:], ['set', GUEST.TRACKER_SCHEMA, 'index-single-directories', '[]'])
        self.assertEqual(killed.call_args_list,
                         [mock.call(222, GUEST.signal.SIGTERM), mock.call(111, GUEST.signal.SIGTERM)])
        self.assertEqual(scanned.call_count, 2)

    def test_schema_drift_missing_keys_and_bad_readback_are_loud(self):
        with mock.patch.object(GUEST.subprocess, 'run',
                               side_effect=[self.completed(self.schemas_present()),
                                             self.completed(b'throttle\n')]):
            with self.assertRaisesRegex(RuntimeError, 'schema drift'):
                GUEST.quiet_indexers({}, 1000, GUEST.Deadline(25))
        with mock.patch.object(GUEST.subprocess, 'run', return_value=self.completed(b'', 1, b'no bus')):
            with self.assertRaisesRegex(RuntimeError, 'gsettings'):
                GUEST.quiet_indexers({}, 1000, GUEST.Deadline(25))

    def test_survivors_fail_loudly(self):
        keys = ('index-recursive-directories\nindex-single-directories\n').encode()
        runs = [self.completed(self.schemas_present()), self.completed(keys),
                self.completed(b''), self.completed(b''),
                self.completed(b'[]\n'), self.completed(b'[]\n')]
        with mock.patch.object(GUEST.subprocess, 'run', side_effect=runs), \
                mock.patch.object(GUEST, '_cmdline_pids', return_value=[111]), \
                mock.patch.object(GUEST.os, 'kill'):
            with self.assertRaisesRegex(RuntimeError, 'survived SIGTERM'):
                GUEST.quiet_indexers({}, 1000, GUEST.Deadline(0.15))

    def test_cmdline_scan_finds_own_test_process(self):
        found = GUEST._cmdline_pids(r'test_gnome_reference_guest', os.getuid())
        self.assertIn(os.getpid(), found)
        self.assertEqual(GUEST._cmdline_pids(r'no-such-process-xyz-123', os.getuid()), [])


class FixtureLaunch(unittest.TestCase):
    def test_settings_launches_last_with_stable_roles(self):
        plan = GUEST.fixture_launch_plan(['/d/first', '/d/second'])
        self.assertEqual([role for _, role in plan], ['files-first', 'files-second', 'settings'])
        self.assertEqual(plan[0][0], [GUEST.APPS[0], '--new-window', '/d/first'])
        self.assertEqual(plan[1][0], [GUEST.APPS[0], '--new-window', '/d/second'])
        self.assertEqual(plan[2][0], [GUEST.APPS[1], 'network'])
        with self.assertRaises(ValueError):
            GUEST.fixture_launch_plan(['/d/only'])
        with self.assertRaises(ValueError):
            GUEST.fixture_launch_plan(['/d/a', '/d/b', '/d/c'])

    def test_stderr_drain_never_blocks_and_keeps_bounded_tail(self):
        read_fd, write_fd = os.pipe()
        payload = bytes(byte % 251 for byte in range(200000))
        def write_all():
            with os.fdopen(write_fd, 'wb') as stream:
                stream.write(payload)
        writer = threading.Thread(target=write_all)
        writer.start()
        drain = GUEST.StderrDrain(os.fdopen(read_fd, 'rb'))
        drain.run()
        writer.join(timeout=10)
        self.assertFalse(writer.is_alive())
        self.assertEqual(len(drain.tail), GUEST.StderrDrain.KEEP)
        self.assertEqual(bytes(drain.tail), payload[-GUEST.StderrDrain.KEEP:])
        self.assertEqual(drain.text(limit=8), payload[-8:].decode('utf-8', errors='replace'))

    def test_snapshot_retry_reports_attempts_and_durations(self):
        with self.assertRaises(RuntimeError) as failure:
            GUEST.snapshot_until_ready(
                mock.Mock(side_effect=GUEST.FixtureNotReady('inventory nope')),
                [], GUEST.Deadline(0.05))
        self.assertRegex(str(failure.exception),
                         r'last: FixtureNotReady: inventory nope; attempts=1 attempt_ms=\[\d+\] '
                         r'outcomes=\[FixtureNotReady: inventory nope\]$')
        with self.assertRaises(RuntimeError) as timeout:
            GUEST.snapshot_until_ready(
                mock.Mock(side_effect=TimeoutError('deadline gone')), [], GUEST.Deadline(0.05))
        self.assertRegex(str(timeout.exception),
                         r'last: TimeoutError: deadline gone; attempts=1 attempt_ms=\[\d+\] '
                         r'outcomes=\[TimeoutError: deadline gone\]$')

        def distinct_not_ready():
            raise GUEST.FixtureNotReady('inventory nope')

        with self.assertRaises(RuntimeError) as repeated:
            GUEST.snapshot_until_ready(distinct_not_ready, [], GUEST.Deadline(1))
        message = str(repeated.exception)
        self.assertIn('first: FixtureNotReady: inventory nope', message)
        match = re.search(r'; attempts=(\d+) attempt_ms=\[([\d, ]*)\] outcomes=\[(.*)\]$', message)
        self.assertIsNotNone(match)
        durations = [entry for entry in match.group(2).split(',') if entry.strip()]
        self.assertGreaterEqual(int(match.group(1)), 2)
        self.assertEqual(len(durations), int(match.group(1)))
        outcomes = match.group(3).split('|')
        self.assertEqual(len(outcomes), int(match.group(1)))
        self.assertTrue(all(entry == 'FixtureNotReady: inventory nope' for entry in outcomes))

    def test_snapshot_retry_outcomes_reveal_mid_budget_fixture_movement(self):
        calls = []

        def moving_fixture():
            calls.append(1)
            if len(calls) < 3:
                raise GUEST.FixtureNotReady('actual fixture window inventory is incomplete')
            raise GUEST.FixtureNotReady('original Settings Network window is not actually active')

        with mock.patch.object(GUEST, 'READINESS_POLL_GAP_S', 0):
            with self.assertRaises(RuntimeError) as failure:
                GUEST.snapshot_until_ready(moving_fixture, [], GUEST.Deadline(0.3))
        message = str(failure.exception)
        self.assertIn('first: FixtureNotReady: actual fixture window inventory is incomplete', message)
        match = re.search(r'outcomes=\[(.*)\]$', message)
        self.assertIsNotNone(match)
        outcomes = match.group(1).split('|')
        self.assertGreaterEqual(len(outcomes), 3)
        self.assertEqual(outcomes[0], 'FixtureNotReady: actual fixture window inventory is incomplete')
        self.assertEqual(outcomes[1], 'FixtureNotReady: actual fixture window inventory is incomplete')
        self.assertTrue(all(entry == 'FixtureNotReady: original Settings Network window is not actually active'
                              for entry in outcomes[2:]))

    def _prepare_fixture(self):
        claim = {'nonce': NONCE, 'profile': 'gnome',
                 'fixture': {'processes': [], 'launchers': [], 'directories': [], 'directory_identities': []}}
        launched = []

        class Child:
            def __init__(self, argv, **kwargs):
                self.args = argv
                self.pid = 5000 + len(launched)
                self.stderr = io.BytesIO(b'stderr-for-pid-%d' % self.pid)
                launched.append((argv, kwargs))

            def poll(self):
                return None

            def wait(self, timeout=None):
                return 0

        real_path = Path

        class FakePath:
            def __init__(self, real):
                self._real = real_path(real)

            def __truediv__(self, other):
                return FakePath(str(self._real / other))

            def __str__(self):
                return str(self._real)

            def __fspath__(self):
                return str(self._real)

            def mkdir(self, mode=0o777):
                os.makedirs(self._real, mode=mode, exist_ok=True)

        return claim, launched, Child, FakePath

    def _prepare_mocks(self, tmp, claim, launched, Child, FakePath):
        shell = {'pid': 111, 'start_ticks': 10, 'boot_id': 'b', 'uid': 1000, 'exe': '/usr/bin/gnome-shell'}
        before = {'settings': {}, 'trees': [{'process': dict(shell), 'role_name': 'application',
                                             'name': 'shell', 'states': [], 'children': []}]}
        forwarded = {'settings': {}, 'trees': [{'process': {'pid': 5001}, 'role_name': 'window',
                                                'name': 'second-window', 'states': [25],
                                                'children': []}]}
        exe_by_pid = {}
        drains = []

        class Drain:
            def __init__(self, stream):
                self.stream = stream
                drains.append(self)
                self.started = False

            def start(self):
                self.started = True

            def text(self, limit=2048):
                return 'tail-%d' % len(drains)

        def spawn(argv, **kwargs):
            child = Child(argv, **kwargs)
            exe_by_pid[child.pid] = argv[0]
            return child

        patches = [
            mock.patch.object(GUEST, 'admission', return_value=({'ready': True, 'session': {'shell': shell},
                                                                 'missing': []}, {'WAYLAND_DISPLAY': 'x'})),
            mock.patch.object(GUEST, 'process_candidates', return_value=[]),
            mock.patch.object(GUEST, 'public_observation', side_effect=[before, forwarded]),
            mock.patch.object(GUEST, 'wait_bus_name'),
            mock.patch.object(GUEST, 'precheck_bus_names'),
            mock.patch.object(GUEST, 'bus_name_owner_probe', return_value=None),
            mock.patch.object(GUEST, 'quiet_indexers',
                              return_value={'miners': 'idled', 'index_dirs': [], 'killed': []}),
            mock.patch.object(GUEST, 'same_process'),
            mock.patch.object(GUEST, 'load_claim', return_value=claim),
            mock.patch.object(GUEST, 'save'),
            mock.patch.object(GUEST, 'private_directory',
                              side_effect=lambda path, uid, create=False: {'path': str(path)}),
            mock.patch.object(GUEST.pwd, 'getpwnam', return_value=SimpleNamespace(pw_gid=1000)),
            mock.patch.object(GUEST.subprocess, 'Popen', side_effect=spawn),
            mock.patch.object(GUEST, 'proc_identity',
                              side_effect=lambda pid, uid: {'exe': exe_by_pid[pid], 'pid': pid}),
            mock.patch.object(GUEST, 'packaged', side_effect=lambda identity, deadline, cache: identity),
            mock.patch.object(GUEST, 'retained_files', return_value=['prepare.json']),
            mock.patch.object(GUEST, 'StderrDrain', Drain),
            mock.patch.object(GUEST, 'Path', side_effect=lambda *parts: FakePath(tmp)),
            mock.patch('os.chown'),
        ]
        for entered in patches:
            entered.start()
            self.addCleanup(entered.stop)
        return shell, before, exe_by_pid, drains, launched

    def test_prepare_launches_settings_last_without_raise(self):
        with tempfile.TemporaryDirectory() as tmp:
            claim, launched, Child, FakePath = self._prepare_fixture()
            shell, before, exe_by_pid, drains, _ = self._prepare_mocks(
                tmp, claim, launched, Child, FakePath)
            with mock.patch.object(GUEST, 'snapshot_until_ready',
                                   return_value={'selection': {}, 'snapshot': True}) as loop:
                response = GUEST.prepare({'profile': 'gnome', 'nonce': NONCE}, Path(tmp),
                                         GUEST.Deadline(3), {})
        self.assertTrue(response['ready'])
        argv = [call[0] for call in launched]
        self.assertEqual(len(argv), 3)
        self.assertEqual(argv[0][:2], [GUEST.APPS[0], '--new-window'])
        self.assertEqual(argv[1][:2], [GUEST.APPS[0], '--new-window'])
        self.assertEqual(argv[2], [GUEST.APPS[1], 'network'])
        self.assertIn('first', argv[0][2])
        self.assertIn('second', argv[1][2])
        # Both legs supply the desktop explicitly; the session env has none.
        self.assertEqual(launched[2][1]['env']['XDG_CURRENT_DESKTOP'], 'GNOME')
        self.assertEqual(launched[2][1]['env']['G_MESSAGES_DEBUG'], 'GApplication')
        self.assertNotIn('XDG_CURRENT_DESKTOP', launched[0][1]['env'])
        self.assertNotIn('XDG_CURRENT_DESKTOP', launched[1][1]['env'])
        for _, kwargs in launched:
            self.assertIs(kwargs['stderr'], GUEST.subprocess.PIPE)
        self.assertEqual(len(drains), 3)
        self.assertTrue(all(drain.started for drain in drains))
        # First Nautilus primes its bus name (no tree walk); only the
        # pre-launch inventory and the forwarded-window wait walk trees.
        GUEST.wait_bus_name.assert_called_once_with(
            GUEST.NAUTILUS_BUS_NAME, mock.ANY, 1000, mock.ANY)
        self.assertEqual(GUEST.public_observation.call_count, 2)
        loop.assert_called_once()
        roles = [entry['role'] for entry in claim['fixture']['launches']]
        self.assertEqual(roles, ['files-first', 'files-second', 'settings'])
        self.assertEqual([entry['pid'] for entry in claim['fixture']['launches']], [5000, 5001, 5002])
        # Second Nautilus forwards; Settings and first Nautilus are principals.
        self.assertEqual(len(claim['fixture']['processes']), 2)
        self.assertEqual(len(claim['fixture']['launchers']), 1)

    def test_prepare_tuna_profile_overrides_settings_desktop(self):
        with tempfile.TemporaryDirectory() as tmp:
            claim, launched, Child, FakePath = self._prepare_fixture()
            self._prepare_mocks(tmp, claim, launched, Child, FakePath)
            with mock.patch.object(GUEST, 'snapshot_until_ready',
                                   return_value={'selection': {}, 'snapshot': True}):
                GUEST.prepare({'profile': 'tuna', 'nonce': NONCE}, Path(tmp),
                              GUEST.Deadline(3), {})
        self.assertEqual(launched[2][1]['env']['XDG_CURRENT_DESKTOP'], 'Tuna:GNOME')
        self.assertNotIn('G_MESSAGES_DEBUG', launched[2][1]['env'])

    def test_prepare_quiets_indexers_and_retains_record(self):
        with tempfile.TemporaryDirectory() as tmp:
            claim, launched, Child, FakePath = self._prepare_fixture()
            self._prepare_mocks(tmp, claim, launched, Child, FakePath)
            with mock.patch.object(GUEST, 'snapshot_until_ready',
                                   return_value={'selection': {}, 'snapshot': True}):
                GUEST.prepare({'profile': 'gnome', 'nonce': NONCE}, Path(tmp),
                              GUEST.Deadline(3), {})
        GUEST.quiet_indexers.assert_called_once()
        self.assertEqual(claim['fixture']['indexers_quiet'],
                         {'miners': 'idled', 'index_dirs': [], 'killed': []})

    def test_prepare_bus_prime_failure_is_loud(self):
        with tempfile.TemporaryDirectory() as tmp:
            claim, launched, Child, FakePath = self._prepare_fixture()
            self._prepare_mocks(tmp, claim, launched, Child, FakePath)
            GUEST.wait_bus_name.side_effect = RuntimeError('bus prime nope')
            with self.assertRaises(RuntimeError) as failure:
                GUEST.prepare({'profile': 'gnome', 'nonce': NONCE}, Path(tmp),
                              GUEST.Deadline(3), {})
            self.assertIn('bus prime nope', str(failure.exception))

    def test_prepare_failure_carries_launches_and_stderr_tails(self):
        with tempfile.TemporaryDirectory() as tmp:
            claim, launched, Child, FakePath = self._prepare_fixture()
            self._prepare_mocks(tmp, claim, launched, Child, FakePath)
            with mock.patch.object(GUEST, 'snapshot_until_ready',
                                   side_effect=RuntimeError('actual fixture observation never became ready: nope')):
                with self.assertRaises(RuntimeError) as failure:
                    GUEST.prepare({'profile': 'gnome', 'nonce': NONCE}, Path(tmp),
                                  GUEST.Deadline(3), {})
        message = str(failure.exception)
        self.assertIn('never became ready: nope; launches=', message)
        self.assertIn('"role": "settings"', message)
        self.assertIn('"role": "files-second"', message)
        self.assertIn('stderr_tails=', message)
        self.assertIn('tail-', message)


class AdmissionGreeterTeardown(unittest.TestCase):
    def _greeter(self, state):
        return {'Id': '1', 'User': '60578', 'Name': 'gdm-greeter', 'Class': 'greeter',
                'Service': 'gdm-launch-environment', 'Type': 'wayland', 'Active': 'no',
                'Remote': 'no', 'Seat': 'seat0', 'State': state, 'VTNr': '1'}

    def _user(self):
        return {'Id': '3', 'User': '1000', 'Name': 'tuna-test', 'Class': 'user',
                'Service': 'gdm-password', 'Type': 'wayland', 'Active': 'yes',
                'Remote': 'no', 'Seat': 'seat0', 'State': 'active', 'VTNr': '7'}

    def _mocks(self, greeter_state):
        queries = []

        def candidates(paths, uid, deadline):
            queries.append((tuple(paths), uid))
            if tuple(paths) == ('/usr/bin/gnome-shell',) and uid == 1000:
                return [{'exe': '/usr/bin/gnome-shell', 'pid': 200, 'uid': 1000,
                         'start_ticks': 5, 'boot_id': 'b', 'exe_sha256': '1' * 64}]
            return []

        def packaged(identity, deadline, cache):
            package = {'/usr/bin/gdm': ('gdm', '51.1-1'),
                       '/usr/bin/dbus-broker': ('dbus-broker', '36-1'),
                       }.get(identity['exe'], ('gnome-shell', '51.1-1'))
            return dict(identity, package={'name': package[0], 'version': package[1]})

        patches = [
            mock.patch.object(GUEST, 'sessions',
                              return_value=[self._greeter(greeter_state), self._user()]),
            mock.patch.object(GUEST, 'payload_integrity', return_value={'ready': True}),
            mock.patch.object(GUEST, 'run',
                              return_value='MainPID=1\nActiveState=active\nSubState=running\nFragmentPath=/gdm'),
            mock.patch.object(GUEST, 'proc_identity', return_value={'exe': '/usr/bin/gdm', 'pid': 1}),
            mock.patch.object(GUEST, 'packaged', side_effect=packaged),
            mock.patch.object(GUEST, 'process_candidates', side_effect=candidates),
            mock.patch.object(GUEST, 'session_environment', return_value={'WAYLAND_DISPLAY': 'wayland-0'}),
            mock.patch.object(GUEST, 'check_socket_peer', return_value={'exe': '/usr/bin/dbus-broker'}),
            mock.patch.object(GUEST, 'native_gpu', return_value={}),
            mock.patch.object(GUEST, 'Path',
                              side_effect=lambda *parts: SimpleNamespace(read_text=lambda: 'tty7')),
        ]
        for entered in patches:
            entered.start()
            self.addCleanup(entered.stop)
        return queries

    def test_closing_greeter_is_skipped_without_shell_probe(self):
        queries = self._mocks('closing')
        admitted, environment = GUEST.admission('gnome', GUEST.Deadline(3), {})
        self.assertTrue(admitted['ready'], admitted.get('missing'))
        self.assertEqual(admitted['gdm']['greeters'], [])
        self.assertEqual(environment, {'WAYLAND_DISPLAY': 'wayland-0'})
        self.assertNotIn(60578, [uid for _, uid in queries])

    def test_post_login_shell_less_greeter_is_skipped_residue(self):
        # Contract change (round-19 run 41871251657): post-login, logind
        # can list the greeter session as live after its shell exited;
        # failing admission then is a teardown race, not a missing
        # principal. Pre-login shell-less greeters still fail (see
        # ControlledAdmission), as do ambiguous (>1 shell) ones.
        self._mocks('online')
        admitted, environment = GUEST.admission('gnome', GUEST.Deadline(3), {})
        self.assertTrue(admitted['ready'], admitted.get('missing'))
        self.assertEqual(admitted['gdm']['greeters'], [])
        self.assertEqual(environment, {'WAYLAND_DISPLAY': 'wayland-0'})


from test_overview_motion_reference import OverviewMotionReference  # noqa: F401  (P-AN-07 validator, #1748; run by the check job through this file)


if __name__ == '__main__':
    unittest.main()
