#!/usr/bin/env python3
"""The identity journey's host side and its guest helper, on a fake
homeserver and three fake VMs: no network, no cluster."""
import contextlib
import copy
import importlib.machinery
import importlib.util
import io
import json
from pathlib import Path
import sys
import tempfile
import time
from types import ModuleType, SimpleNamespace
import unittest
from unittest.mock import Mock, patch

SCRIPTS = Path(__file__).resolve().parents[1]


def load(name, path):
    loader = importlib.machinery.SourceFileLoader(name, str(path))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(name, loader))
    loader.exec_module(module)
    return module


identity = load('identity_journey', SCRIPTS / 'tuna-corral-identity-journey')

ALICE, BOB = '@alice:127.0.0.1:18109', '@bob:127.0.0.1:18109'
KEY_A, KEY_B, KEY_OTHER = 'aa' * 32, 'bb' * 32, 'cc' * 32
SECRETS = {'alice-password', 'bob-password', 'EsTa AAAA aaaa', 'EsTb BBBB bbbb', 'EsTaAAAAaaaa',
           'token-alice', 'token-bob'}
ERROR = 'org.tunaos.Identity1.Error.'
STEPS = ['preflight', 'keys', 'unpublished', 'unverified', 'verified', 'tampered', 'restored']


class World:
    """What the homeserver, the three daemons and the person share."""

    def __init__(self):
        self.now = 0.0
        self.field = None             # Alice's profile field
        self.room = set()
        self.verified = False         # Bob's user-signing key signed Alice's master key
        self.person_verifies = True   # the person does SAS once the driver waits
        self.ignores_tampering = False
        self.puts = []
        self.restored_key = KEY_A
        self.missing = set()          # VMs without the daemon
        self.recovery_error = None

    def sleep(self, seconds):
        self.now += seconds
        self.verified = self.verified or self.person_verifies

    def resolve(self):
        """Alice's keys and verified, as Bob's daemon sees them."""
        if self.field is None:
            return [], False
        if self.field != FIELD and not self.ignores_tampering:
            return [], False
        return [KEY_A], self.verified


FIELD = {'device_id': 'DEVA', 'keys': [{'created': 1, 'p2panda': KEY_A}], 'p2panda_signature': 'sig',
         'signatures': {ALICE: {'ed25519:DEVA': 'sig'}}, 'user_id': ALICE}


class FakeGuest:
    def __init__(self, world, name):
        self.world, self.name = world, name
        self.user = BOB if name == 'B' else ALICE
        self.key = {'A': KEY_A, 'B': KEY_B, 'A2': None}[name]
        self.unlocked = False
        self.calls = []

    def booted_digest(self):
        return 'sha256:' + '1' * 64

    def sh(self, script, user=False, timeout=120, input=None):
        return 0, '200', ''

    def out(self, script, user=False, timeout=120):
        return '/usr/bin/tuna-identityd' if self.name in self.world.missing else ''

    def goa(self, *argv):
        return {'accounts': [{'identity': self.user, 'matrix': {'UserId': self.user, 'DeviceId': 'DEV' + self.name}}]}

    def helper(self, path, *argv, input=None):
        self.calls.append((argv, input))
        op, w = argv[0], self.world
        if op == 'who-am-i':
            if self.key is None:
                return {'error': ERROR + 'RestoreNeeded'}
            return {'user-id': self.user, 'device-id': 'DEV' + self.name, 'p2panda-key': self.key,
                    'device-signed': self.unlocked, 'cross-signed': self.unlocked, 'backed-up': self.unlocked,
                    'published': self.name == 'A' and w.field == FIELD}
        if op == 'use-recovery-key':
            if w.recovery_error:
                raise RuntimeError(w.recovery_error)
            self.unlocked = True
            if self.key is None:
                self.key = w.restored_key
                return {'outcome': 'restored'}
            return {'outcome': 'backed-up'}
        if op == 'set-published':
            assert (self.name, argv[1]) == ('A', 'true')
            w.field = copy.deepcopy(FIELD)
            return {'ok': True}
        assert self.name == 'B'
        keys, verified = w.resolve()
        if op == 'resolve-user':
            assert argv[1] == ALICE
            return {'keys': keys, 'verified': verified}
        assert op == 'resolve-key'
        found = argv[1] in keys and w.room == {ALICE, BOB}
        return {'user_id': ALICE if found else '', 'verified': found and verified}


class FakeServer:
    base = 'http://127.0.0.1:18109'

    def __init__(self, world, user_id):
        self.world, self.user_id = world, user_id
        self.name = user_id[1:].split(':')[0]
        self.password = self.name + '-password'
        self.observer = None
        self.logged_out = 0

    def login_observer(self):
        self.observer = 'token-' + self.name
        return self.user_id

    def logout_observer(self):
        self.logged_out += 1

    def http(self, method, url, body=None, token=None, form=False):
        assert token == self.observer
        path, w = url.removeprefix(self.base + '/_matrix/client/v3/'), self.world
        if path == 'createRoom':
            assert body['invite'] == [BOB]
            w.room = {self.user_id}
            return 200, {'room_id': '!r:127.0.0.1:18109'}
        if path == 'join/%21r%3A127.0.0.1%3A18109':
            w.room.add(self.user_id)
            return 200, {}
        if path == 'rooms/%21r%3A127.0.0.1%3A18109/joined_members':
            return 200, {'joined': {u: {} for u in w.room}}
        assert path == 'profile/%40alice%3A127.0.0.1%3A18109/org.tunaos.p2panda.keys', path
        if method == 'GET':
            return 200, {identity.PROFILE_FIELD: copy.deepcopy(w.field)}
        assert method == 'PUT' and self.user_id == ALICE
        w.field = copy.deepcopy(body[identity.PROFILE_FIELD])
        w.puts.append(w.field)
        return 200, {}


class JourneyTests(unittest.TestCase):
    def setUp(self):
        self.world = World()
        for name, fake in (('sleep', self.world.sleep), ('monotonic', lambda: self.world.now)):
            patcher = patch.object(time, name, fake)
            patcher.start()
            self.addCleanup(patcher.stop)

    def run_journey(self):
        """(passed, {step ID: record}, manifest)"""
        self.guests = {name: FakeGuest(self.world, name) for name in ('A', 'B', 'A2')}
        self.alice, self.bob = FakeServer(self.world, ALICE), FakeServer(self.world, BOB)
        args = SimpleNamespace(image='ohio@sha256:1', homeserver='http://127.0.0.1:18109', sas_timeout=900,
                               password_file_a='/secret/a')
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()) as out:
            j = identity.IdentityJourney(args, self.guests, self.alice, self.bob,
                                         {'A': 'EsTa AAAA aaaa', 'B': 'EsTb BBBB bbbb'}, Path(tmp))
            ok = j.run()
            text = (Path(tmp) / 'manifest.json').read_text()
        self.assertEqual((self.alice.logged_out, self.bob.logged_out), (1, 1))
        for secret in SECRETS:
            self.assertNotIn(secret, text + out.getvalue())
        manifest = json.loads(text)
        self.assertEqual(manifest['result'], 'pass' if ok else 'fail')
        steps = {s['id']: s for s in manifest['steps']}
        self.assertEqual(list(steps), STEPS)
        return ok, steps, manifest

    def results(self, steps):
        return [steps[s]['result'] for s in STEPS]

    def failed(self, step):
        return [c['name'] for c in step['checks'] if not c['ok']]

    def test_full_pass(self):
        ok, steps, manifest = self.run_journey()
        self.assertTrue(ok, steps)
        self.assertEqual(self.results(steps), ['pass'] * 7)
        self.assertIn('by hand', manifest['sas']['method'])
        self.assertIn('seen_verified', manifest['sas'])
        # One tampering, signatures left alone, then the original.
        tampered, original = self.world.puts
        self.assertEqual(original, FIELD)
        self.assertEqual(tampered['keys'][0]['p2panda'], identity.RFC8032_PUBLIC_KEY)
        self.assertEqual({**tampered, 'keys': FIELD['keys']}, FIELD)

    def test_recovery_keys_go_through_stdin(self):
        self.run_journey()
        for name, key in (('A', 'EsTa AAAA aaaa'), ('B', 'EsTb BBBB bbbb'), ('A2', 'EsTa AAAA aaaa')):
            calls = self.guests[name].calls
            self.assertIn((('use-recovery-key',), key), calls)
            self.assertFalse([argv for argv, _ in calls if key in argv])

    def test_the_second_machine_is_first_asked_in_its_own_step(self):
        # A WhoAmI there before A's key is backed up would make a second key.
        self.world.missing = {'B'}
        self.run_journey()
        self.assertEqual(self.guests['A2'].calls, [])

    def test_verified_before_sas_fails(self):
        self.world.verified = True
        ok, steps, manifest = self.run_journey()
        self.assertFalse(ok)
        self.assertEqual(self.results(steps), ['pass'] * 3 + ['fail', 'not-exercised', 'not-exercised', 'pass'])
        self.assertIn('fresh accounts', json.dumps(steps['unverified']))
        self.assertNotIn('sas', manifest)

    def test_sas_timeout_fails(self):
        self.world.person_verifies = False
        ok, steps, manifest = self.run_journey()
        self.assertFalse(ok)
        self.assertEqual(self.results(steps)[4:], ['fail', 'not-exercised', 'pass'])
        self.assertGreaterEqual(self.world.now, 900)
        self.assertNotIn('seen_verified', manifest['sas'])
        self.assertEqual(self.world.puts, [])

    def test_tampering_that_still_resolves_fails_and_is_undone(self):
        self.world.ignores_tampering = True
        ok, steps, _ = self.run_journey()
        self.assertFalse(ok)
        self.assertEqual(steps['tampered']['result'], 'fail')
        self.assertEqual(len(self.failed(steps['tampered'])), 2)
        self.assertEqual(len(self.world.puts), 2)
        self.assertEqual(self.world.field, FIELD)

    def test_the_field_is_put_back_when_the_run_is_interrupted(self):
        def stop(guest, path, *argv, input=None):
            if self.world.puts and argv[0] == 'resolve-user':
                raise KeyboardInterrupt
            return FakeGuest.fake_helper(guest, path, *argv, input=input)
        FakeGuest.fake_helper = FakeGuest.helper
        self.addCleanup(lambda: delattr(FakeGuest, 'fake_helper'))
        with patch.object(FakeGuest, 'helper', stop), self.assertRaises(KeyboardInterrupt):
            self.run_journey()
        self.assertEqual(self.world.field, FIELD)
        self.assertEqual((self.alice.logged_out, self.bob.logged_out), (1, 1))

    def test_second_machine_with_a_different_key_fails(self):
        self.world.restored_key = KEY_OTHER
        ok, steps, _ = self.run_journey()
        self.assertFalse(ok)
        self.assertEqual(self.results(steps), ['pass'] * 6 + ['fail'])

    def test_missing_daemon_fails_preflight(self):
        self.world.missing = {'A2'}
        ok, steps, _ = self.run_journey()
        self.assertFalse(ok)
        self.assertEqual(self.results(steps), ['fail'] + ['not-exercised'] * 6)
        self.assertEqual(self.failed(steps['preflight']), ['A2: the image ships tuna-identityd'])
        self.assertIn('/usr/bin/tuna-identityd', json.dumps(steps['preflight']))

    def test_secrets_in_error_text_are_masked(self):
        self.world.recovery_error = 'EsTa AAAA aaaa EsTaAAAAaaaa alice-password token-bob refused'
        ok, steps, _ = self.run_journey()   # which looks for every secret
        self.assertFalse(ok)
        self.assertIn('refused', json.dumps(steps['keys']))


class MainTests(unittest.TestCase):
    def run_main(self, homeserver='http://127.0.0.1:18109', login_api='http://127.0.0.1:18180', tunnel=None):
        with tempfile.TemporaryDirectory() as tmp:
            argv = ['x', '--vm-a', 'fleet/va', '--vm-b', 'vb', '--vm-a2', 'va2', '--kube-context', 'c',
                    '--image', 'i', '--homeserver', homeserver, '--login-api', login_api,
                    '--tunnel-port', '18109', '--tunnel-port', '18180', '--out', tmp + '/out']
            for person in 'ab':
                argv += [f'--username-{person}', person]
                for kind in ('password', 'recovery-key'):
                    file = Path(tmp) / f'{kind}-{person}'
                    file.write_text(f'{kind} {person}\n')
                    argv += [f'--{kind}-file-{person}', str(file)]
            tunnel = tunnel or Mock()
            with patch.object(sys, 'argv', argv), patch.object(identity.accounts, 'Tunnel', tunnel), \
                    patch.object(identity.signal, 'signal'), patch.object(time, 'sleep'), \
                    contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit) as end:
                identity.main()
        return end.exception.code, err.getvalue(), tunnel

    def test_only_plain_http_on_loopback_is_accepted(self):
        for url in ('https://matrix.org', 'http://matrix.org', 'https://127.0.0.1:1', 'http://127.0.0.1@matrix.org',
                    'http://u:pw@127.0.0.1:1', 'http://localhost:1', 'http://127.0.0.1.example.org', '127.0.0.1:1'):
            for where in ('homeserver', 'login_api'):
                with self.subTest(url=url, where=where):
                    code, err, tunnel = self.run_main(**{where: url})
                    self.assertEqual(code, 2)
                    self.assertIn('127.0.0.1', err)
                    tunnel.assert_not_called()

    def test_tunnels_stop_whatever_happens(self):
        for error, code in ((None, 0), (RuntimeError('boom'), None)):
            tunnel = Mock()
            tunnel.return_value.proc.poll.return_value = None
            with patch.object(identity.IdentityJourney, 'run', side_effect=error, return_value=True):
                if error:
                    with self.assertRaises(RuntimeError):
                        # assertRaises(SystemExit) inside lets this through
                        self.run_main(tunnel=tunnel)
                else:
                    self.assertEqual(self.run_main(tunnel=tunnel)[0], code)
            self.assertEqual([c.args[0].vm_name for c in tunnel.call_args_list], ['va', 'vb', 'va2'])
            self.assertEqual(tunnel.return_value.stop.call_count, 3)


class HelperTests(unittest.TestCase):
    def test_host_sends_the_recovery_key_on_stdin_only(self):
        guest = identity.accounts.Guest('vm', ['ssh', '-c'])
        done = SimpleNamespace(returncode=0, stdout='{"outcome": "backed-up"}\n', stderr='')
        with patch.object(identity.accounts, 'run', return_value=done) as run:
            answer = guest.helper(identity.GUEST_HELPER, 'use-recovery-key', input='EsTa AAAA aaaa')
        self.assertEqual(answer, {'outcome': 'backed-up'})
        self.assertNotIn('EsTa', ' '.join(run.call_args.args[0]))
        self.assertEqual(run.call_args.kwargs['input'], 'EsTa AAAA aaaa')

    def call(self, *argv, reply=None, error=None, stdin=''):
        """Runs the guest helper on a stand-in for Gio."""
        class GError(Exception):
            message = f'GDBus.Error:{error}: why'
        bus = Mock()
        bus.call_sync.side_effect = GError() if error else None
        bus.call_sync.return_value = None if reply is None else Mock(unpack=lambda: reply)
        repository = ModuleType('gi.repository')
        repository.GLib = SimpleNamespace(Error=GError, Variant=lambda signature, value: (signature, value))
        repository.Gio = Mock()
        repository.Gio.bus_get_sync.return_value = bus
        repository.Gio.DBusError.get_remote_error.return_value = error
        with patch.dict(sys.modules, {'gi': ModuleType('gi'), 'gi.repository': repository}):
            helper = load('identity_guest', SCRIPTS / 'lib' / 'identity_guest.py')
        with patch.object(sys, 'argv', ['identity_guest.py', *argv]), patch.object(sys, 'stdin', io.StringIO(stdin)), \
                contextlib.redirect_stdout(io.StringIO()) as out:
            helper.main()
        self.assertEqual(bus.call_sync.call_args.args[:3],
                         ('org.tunaos.Identity1', '/org/tunaos/Identity1', 'org.tunaos.Identity1'))
        return bus.call_sync.call_args.args[3:5], json.loads(out.getvalue())

    def test_guest_calls_identity1(self):
        self.assertEqual(self.call('who-am-i', reply=({'published': False},)),
                         (('WhoAmI', None), {'published': False}))
        self.assertEqual(self.call('use-recovery-key', reply=('restored',), stdin='EsTa AAAA\n'),
                         (('UseRecoveryKey', ('(s)', ('EsTa AAAA',))), {'outcome': 'restored'}))
        self.assertEqual(self.call('set-published', 'true', reply=()),
                         (('SetPublished', ('(b)', (True,))), {'ok': True}))
        self.assertEqual(self.call('resolve-user', ALICE, reply=([KEY_A], True)),
                         (('ResolveUser', ('(s)', (ALICE,))), {'keys': [KEY_A], 'verified': True}))
        self.assertEqual(self.call('resolve-key', KEY_A, reply=('', False)),
                         (('ResolveKey', ('(s)', (KEY_A,))), {'user_id': '', 'verified': False}))

    def test_guest_reports_dbus_errors_by_name(self):
        _, answer = self.call('who-am-i', error=ERROR + 'RestoreNeeded')
        self.assertEqual(answer, {'error': ERROR + 'RestoreNeeded'})


if __name__ == '__main__':
    unittest.main()
