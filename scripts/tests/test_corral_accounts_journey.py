#!/usr/bin/env python3
"""The accounts journey's host side: input replay, the tunnel's command,
tolerated input confirmations, and what a step records."""
import importlib.machinery
import importlib.util
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

SCRIPTS = Path(__file__).resolve().parents[1]
loader = importlib.machinery.SourceFileLoader('accounts_journey', str(SCRIPTS / 'tuna-corral-accounts-journey'))
spec = importlib.util.spec_from_loader(loader.name, loader)
journey = importlib.util.module_from_spec(spec)
loader.exec_module(journey)

ARGS = SimpleNamespace(vm_name='tuna-q-accounts-x', namespace='corral-vms', kube_context='ctx', identity=None)


def completed(code=0, stderr=''):
    return SimpleNamespace(returncode=code, stdout='', stderr=stderr)


class InputTests(unittest.TestCase):
    def setUp(self):
        self.guest = journey.Guest('vm', ['ssh'])
        sleep = patch.object(journey.time, 'sleep')
        sleep.start()
        self.addCleanup(sleep.stop)

    def test_play_replays_keys_text_clicks_in_order(self):
        with patch.object(journey, 'run', return_value=completed()) as run:
            self.guest.play(['click:640,375', 'type:{user}', 'tab', 'type:{password}', 'ctrl+w', 'sleep:1'],
                            {'user': 'alice', 'password': 'pw'})
        self.assertEqual([c.args[0] for c in run.call_args_list], [
            ['corral', 'pointer', 'vm', '640', '375', '--click', 'left'],
            ['corral', 'type', 'vm', 'alice'],
            ['corral', 'key', 'vm', 'tab'],
            ['corral', 'type', 'vm', 'pw'],
            ['corral', 'key', 'vm', 'ctrl', 'w'],
        ])

    def test_unconfirmed_input_is_counted_not_fatal(self):
        stderr = 'rfb: waiting for the server to confirm input: rfb: reading server message: i/o timeout'
        with patch.object(journey, 'run', return_value=completed(1, stderr)):
            self.guest.key('ret')
        self.assertEqual(self.guest.unconfirmed, 1)

    def test_cluster_lookup_failures_are_retried(self):
        flaky = completed(1, 'reading the input devices: cluster unreachable (a recent kubectl call timed out)')
        with patch.object(journey, 'run', side_effect=[flaky, completed()]) as run:
            self.guest.key('ret')
        self.assertEqual(run.call_count, 2)
        self.assertEqual(self.guest.unconfirmed, 0)

    def test_other_input_failures_raise(self):
        with patch.object(journey, 'run', return_value=completed(1, 'no such VM')):
            with self.assertRaises(RuntimeError):
                self.guest.key('ret')


class TunnelTests(unittest.TestCase):
    def test_reverse_forwards_each_port_on_its_own_connection(self):
        argv = journey.Tunnel(ARGS, [18109, 18180]).argv()
        opts = [argv[i + 1] for i, a in enumerate(argv) if a == '-t']
        self.assertEqual(argv[:3], ['virtctl', 'ssh', 'root@vm/tuna-q-accounts-x'])
        self.assertIn('-R 127.0.0.1:18109:127.0.0.1:18109', opts)
        self.assertIn('-R 127.0.0.1:18180:127.0.0.1:18180', opts)
        # A shared ControlMaster would keep the forwards after the run.
        self.assertIn('-o ControlMaster=no', opts)
        self.assertIn('-o ControlPath=none', opts)
        self.assertIn('-o ExitOnForwardFailure=yes', opts)

    def test_user_commands_run_in_the_user_manager(self):
        guest = journey.Guest('vm', ['ssh', '-c'])
        with patch.object(journey, 'run', return_value=SimpleNamespace(returncode=0, stdout='x\n', stderr='')) as run:
            guest.sh('gsettings get a b', user=True)
        script = run.call_args.args[0][-1]
        self.assertTrue(script.startswith('systemd-run -M tuna-test@ --user --pipe --wait'))


class StepTests(unittest.TestCase):
    def make(self, out):
        args = SimpleNamespace(label='spindle', vm='vm', image='img', homeserver='http://127.0.0.1:1',
                               matrix_id='http://127.0.0.1:1', username='alice', password_file='/pw')
        guest = Mock()
        guest.cursor.return_value = 'c'
        guest.journal.return_value = ['goa line']
        guest.frame.side_effect = lambda path: Path(path).write_bytes(b'png')
        with patch.object(journey.sys, 'argv', ['x', '--password-file', '/pw']):
            return journey.Journey(args, guest, Mock(), out)

    def test_step_records_checks_frame_and_result(self):
        with tempfile.TemporaryDirectory() as tmp:
            j = self.make(Path(tmp))
            self.assertTrue(j.step('token', 'GetAccessToken', lambda check: check('works', True, 'ok')))
            self.assertFalse(j.step('refresh', 'refresh', lambda check: check('rotated', False, 'same')))
            j.step('remove', 'remove', lambda check: (_ for _ in ()).throw(journey.NotExercised('no account')))
            manifest = json.loads((Path(tmp) / 'manifest-spindle.json').read_text())
        self.assertEqual([s['result'] for s in manifest['steps']], ['pass', 'fail', 'not-exercised'])
        self.assertEqual(manifest['steps'][0]['frame'], 'spindle-01-token.png')
        self.assertEqual(manifest['steps'][2]['reason'], 'no account')
        self.assertNotIn('/pw', json.dumps(manifest['argv']))

    def run_steps(self, keep):
        """The step IDs run() goes through, and its receipt."""
        with tempfile.TemporaryDirectory() as tmp:
            j = self.make(Path(tmp))
            j.args.keep_account = keep
            ids = []

            def step(sid, title, action):
                ids.append(sid)
                j.account = {'id': 'account_1'}
                j.receipt['steps'].append({'id': sid, 'result': 'pass'})
            with patch.object(j, 'step', side_effect=step):
                j.g.unconfirmed = 0
                self.assertTrue(j.run())
            j.server.logout_observer.assert_called_once_with()
            return ids, json.loads((Path(tmp) / 'manifest-spindle.json').read_text())

    def test_keep_account_leaves_out_remove_and_says_so(self):
        default, receipt = self.run_steps(keep=False)
        self.assertEqual(default[-1], 'remove')
        self.assertNotIn('account_kept', receipt)
        kept, receipt = self.run_steps(keep=True)
        self.assertEqual(kept, default[:-1])
        self.assertIs(receipt['account_kept'], True)

    def test_tokens_are_recorded_as_short_hashes(self):
        self.assertEqual(len(journey.digest('secret-token')), 16)
        self.assertNotEqual(journey.digest('a'), journey.digest('b'))
        self.assertIsNone(journey.digest(None))


if __name__ == '__main__':
    unittest.main()
