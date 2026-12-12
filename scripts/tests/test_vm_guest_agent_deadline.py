"""Real socket deadline controls; no VM or installed-session qualification."""
import base64
import contextlib
import io
import json
from pathlib import Path
import socket
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'lib'))
from vm_guest_agent import GuestAgent, valid_autotz_error


class Tests(unittest.TestCase):
    def actor(self):
        left, right = socket.socketpair()
        actor = GuestAgent.__new__(GuestAgent)
        actor.socket = left
        actor.buffer = bytearray()
        actor.poisoned = False
        actor.pending_guest_pid = None
        actor._caller_deadline = None
        # The peer never answers a post-deadline status poll, so retirement
        # stays unconfirmed; a short grace keeps the real-socket wait brief.
        actor.RETIREMENT_GRACE = .05
        self.addCleanup(right.close)
        self.addCleanup(actor.close)
        return actor, right

    def server(self, peer, function):
        stop = threading.Event()
        errors = []
        def run():
            try:
                peer.settimeout(.5)
                function(peer, stop)
            except (BrokenPipeError, ConnectionResetError, OSError):
                pass
            except BaseException as error:
                errors.append(error)
        thread = threading.Thread(target=run)
        thread.start()
        def finish():
            stop.set()
            peer.close()
            thread.join(2)
            self.assertFalse(thread.is_alive(), 'owned peer thread not retired')
            self.assertEqual(errors, [])
        self.addCleanup(finish)
        return stop

    def test_actual_partial_line_dribble_obeys_absolute_deadline(self):
        actor, peer = self.actor()
        def dribble(peer, stop):
            peer.recv(65536)
            peer.sendall(b'{"return":"')
            while not stop.wait(.005):
                peer.sendall(b'x')
        self.server(peer, dribble)
        began = time.monotonic()
        with self.assertRaises(TimeoutError):
            actor.command('guest-ping', deadline=began + .08)
        self.assertLess(time.monotonic() - began, .7)
        self.assertTrue(actor.poisoned)
        self.assertEqual(actor.socket.fileno(), -1)
        with self.assertRaisesRegex(RuntimeError, 'poisoned'):
            actor.command('guest-ping')

    def test_event_flood_is_not_a_command_reply(self):
        actor, peer = self.actor()
        def flood(peer, stop):
            peer.recv(65536)
            while not stop.wait(.002):
                peer.sendall(b'{"event":"noise"}\n')
        self.server(peer, flood)
        with self.assertRaisesRegex(RuntimeError, 'envelope'):
            actor.command('guest-ping', deadline=time.monotonic() + .1)
        self.assertTrue(actor.poisoned)

    def test_actual_silent_socket_times_out_and_closes(self):
        actor, _ = self.actor()
        with self.assertRaises(TimeoutError):
            actor.command('guest-ping', deadline=time.monotonic() + .05)
        self.assertTrue(actor.poisoned)

    def test_reboot_transmits_once_without_reply_and_retires_transport(self):
        actor, peer = self.actor()
        received = bytearray()
        retired = threading.Event()
        def silent(peer, stop):
            while True:
                data = peer.recv(65536)
                if not data:
                    retired.set()
                    return
                received.extend(data)
        self.server(peer, silent)
        with mock.patch.object(actor, '_send', wraps=actor._send) as send, \
                mock.patch.object(actor, '_read', wraps=actor._read) as read, \
                mock.patch.object(actor, 'command', wraps=actor.command) as command:
            self.assertIsNone(actor.request_reboot(timeout=.1))
            send.assert_called_once()
            read.assert_not_called()
            command.assert_not_called()
        self.assertTrue(retired.wait(1), 'reboot transport did not close')
        self.assertEqual(bytes(received),
                         b'{"execute": "guest-shutdown", "arguments": {"mode": "reboot"}}\n')
        self.assertTrue(actor.poisoned)
        self.assertEqual(actor.socket.fileno(), -1)
        self.assertIsNone(actor.pending_guest_pid)
        self.assertEqual(getattr(actor, 'guest_exec_state', 'none'), 'none')
        for operation in (actor.request_reboot, lambda: actor.command('guest-ping')):
            with self.subTest(operation=operation):
                with self.assertRaisesRegex(RuntimeError, 'poisoned'):
                    operation()
        self.assertEqual(bytes(received).count(b'\n'), 1)

    def test_reboot_send_failure_propagates_and_retires_transport(self):
        actor, peer = self.actor()
        peer.close()
        with mock.patch.object(actor, '_send', wraps=actor._send) as send:
            with self.assertRaises(BrokenPipeError):
                actor.request_reboot()
            send.assert_called_once()
        self.assertTrue(actor.poisoned)
        self.assertEqual(actor.socket.fileno(), -1)
        self.assertIsNone(actor.pending_guest_pid)
        with self.assertRaisesRegex(RuntimeError, 'poisoned'):
            actor.request_reboot()

    def test_reboot_expired_absolute_deadline_sends_nothing_and_retires(self):
        actor, peer = self.actor()
        # The deadline expires between its creation and the real _send check.
        with mock.patch('vm_guest_agent.time.monotonic', side_effect=[10., 11.]), \
                mock.patch.object(actor, '_send', wraps=actor._send) as send:
            with self.assertRaisesRegex(TimeoutError, 'absolute guest-agent deadline'):
                actor.request_reboot(timeout=.5)
            send.assert_called_once_with(
                b'{"execute": "guest-shutdown", "arguments": {"mode": "reboot"}}\n', 10.5)
        self.assertTrue(actor.poisoned)
        self.assertEqual(actor.socket.fileno(), -1)
        peer.settimeout(.5)
        self.assertEqual(peer.recv(65536), b'')
        with self.assertRaisesRegex(RuntimeError, 'poisoned'):
            actor.request_reboot()

    def test_reboot_refuses_owned_exec_without_sending_or_clearing_ownership(self):
        for state, pid in (('known', 51), ('unknown', None), ('none', 51)):
            with self.subTest(state=state, pid=pid):
                actor, peer = self.actor()
                actor.guest_exec_state = state
                actor.pending_guest_pid = pid
                actor.buffer.extend(b'owned transport data')
                with mock.patch.object(actor, '_send', wraps=actor._send) as send:
                    with self.assertRaisesRegex(RuntimeError, 'retirement unconfirmed'):
                        actor.request_reboot()
                    send.assert_not_called()
                self.assertEqual(actor.guest_exec_state, state)
                self.assertEqual(actor.pending_guest_pid, pid)
                self.assertEqual(actor.buffer, b'owned transport data')
                self.assertFalse(actor.poisoned)
                self.assertNotEqual(actor.socket.fileno(), -1)
                peer.setblocking(False)
                with self.assertRaises(BlockingIOError):
                    peer.recv(65536)

    def test_reboot_refuses_poisoned_actor_without_sending_or_clearing_ownership(self):
        actor, peer = self.actor()
        actor.guest_exec_state = 'known'
        actor.pending_guest_pid = 51
        actor.close()
        with mock.patch.object(actor, '_send', wraps=actor._send) as send:
            with self.assertRaisesRegex(RuntimeError, 'poisoned'):
                actor.request_reboot()
            send.assert_not_called()
        self.assertEqual(actor.guest_exec_state, 'known')
        self.assertEqual(actor.pending_guest_pid, 51)
        self.assertEqual(actor.socket.fileno(), -1)
        peer.settimeout(.5)
        self.assertEqual(peer.recv(65536), b'')

    def test_ordinary_shutdown_command_still_requires_a_reply(self):
        actor, peer = self.actor()
        received = bytearray()
        retired = threading.Event()
        def silent(peer, stop):
            while True:
                data = peer.recv(65536)
                if not data:
                    retired.set()
                    return
                received.extend(data)
        self.server(peer, silent)
        with self.assertRaises(TimeoutError):
            actor.command('guest-shutdown', mode='reboot', deadline=time.monotonic() + .05)
        self.assertTrue(retired.wait(1), 'timed-out ordinary transport did not close')
        request = json.loads(received)
        self.assertEqual(set(request), {'execute', 'arguments', 'id'})
        self.assertEqual(request['execute'], 'guest-shutdown')
        self.assertEqual(request['arguments'], {'mode': 'reboot'})
        self.assertIsInstance(request['id'], str)
        self.assertEqual(bytes(received).count(b'\n'), 1)
        self.assertTrue(actor.poisoned)
        self.assertEqual(actor.socket.fileno(), -1)

    def test_actual_bounded_reply_success_and_oversize_refusal(self):
        actor, peer = self.actor()
        def reply(peer, stop):
            request = json.loads(peer.recv(65536))
            peer.sendall(json.dumps({'return': {'actual': True}, 'id': request['id']}).encode() + b'\n')
        self.server(peer, reply)
        self.assertEqual(actor.command('guest-ping'), {'actual': True})
        actor.MAX_REPLY = 64
        peer.sendall(b'x' * 64)
        with self.assertRaisesRegex(RuntimeError, 'oversized'):
            actor.command('guest-ping')
        self.assertTrue(actor.poisoned)

    def test_caller_deadline_bounds_actual_nested_exec_socket(self):
        actor, peer = self.actor()
        def exec_then_stall(peer, stop):
            request = json.loads(peer.recv(65536))
            peer.sendall(json.dumps({'return': {'pid': 51}, 'id': request['id']}).encode() + b'\n')
            peer.recv(65536)
            stop.wait(.4)
        self.server(peer, exec_then_stall)
        began = time.monotonic()
        actor._caller_deadline = began + .05
        with self.assertRaises(TimeoutError):
            actor.run('colour', 'state', '{}', timeout=30)
        self.assertLess(time.monotonic() - began, .7)
        self.assertEqual(actor.pending_guest_pid, 51)
        self.assertEqual(actor.guest_exec_state, 'known')
        self.assertTrue(actor.poisoned)

    def test_caller_deadline_caps_longer_nested_command(self):
        actor, _ = self.actor()
        began = time.monotonic()
        actor._caller_deadline = began + .05
        with self.assertRaises(TimeoutError):
            actor.command('guest-ping', deadline=began + 30)
        self.assertLess(time.monotonic() - began, .7)
        self.assertTrue(actor.poisoned)

    def test_autotz_diagnostics_reject_private_or_unbounded_fields(self):
        value = {'domain': 'autotz', 'operation': 'snapshot',
                 'exception_type': 'RuntimeError',
                 'sites': [{'module': 'autotz.py', 'line': 42, 'function': 'dispatch'}]}
        self.assertTrue(valid_autotz_error(value))
        self.assertTrue(valid_autotz_error({**value, 'message': 'bounded guest detail'}))
        self.assertTrue(valid_autotz_error({**value, 'message': 'x' * 2000}))
        for key, invalid in (('traceback', 'private'), ('operation', '../private'),
                             ('sites', value['sites'] * 5), ('errno', True),
                             ('message', 'x' * 2001), ('message', 42)):
            with self.subTest(key=key):
                self.assertFalse(valid_autotz_error({**value, key: invalid}))

    def test_reference_invalid_operation_never_starts_guest_child(self):
        actor, _ = self.actor()
        for arguments, timeout in (
                (("exec", "{}"), 30), (("observe", "[]"), 30),
                (("observe", "{}"), 31), (("observe", "{}"), 0),
                (("observe", "{}"), float("nan")), (("observe",), 30),
                (("prepare", "{}"), 251), (("prepare", "{}"), 0)):
            with self.subTest(arguments=arguments, timeout=timeout):
                with mock.patch.object(actor, "command") as command:
                    with self.assertRaises(ValueError):
                        actor.run("gnome-reference", *arguments, timeout=timeout)
                    command.assert_not_called()
                self.assertIsNone(actor.pending_guest_pid)
                self.assertFalse(actor.poisoned)

    def test_reference_prepare_headroom_starts_child_within_cap(self):
        actor, _ = self.actor()

        def command(name, **kwargs):
            if name == 'guest-exec':
                return {'pid': 51}
            return {'exited': True, 'exitcode': 0, 'out-data': 'e30='}

        with mock.patch.object(actor, 'command', side_effect=command) as started:
            self.assertEqual(actor.run("gnome-reference", "prepare", "{}", timeout=250), {})
        started.assert_called()
        self.assertIsNone(actor.pending_guest_pid)

    def test_reference_overview_starts_child_within_default_cap(self):
        actor, _ = self.actor()

        def command(name, **kwargs):
            if name == 'guest-exec':
                return {'pid': 52}
            return {'exited': True, 'exitcode': 0, 'out-data': 'e30='}

        with mock.patch.object(actor, 'command', side_effect=command) as started:
            self.assertEqual(actor.run("gnome-reference", "overview", "{}", timeout=30), {})
        started.assert_called()
        self.assertIsNone(actor.pending_guest_pid)
        with mock.patch.object(actor, 'command') as refused:
            with self.assertRaises(ValueError):
                actor.run("gnome-reference", "overview", "{}", timeout=31)
            refused.assert_not_called()

    def test_reference_timeout_preserves_original_child_for_retirement(self):
        actor, _ = self.actor()
        def command(name, **kwargs):
            if name == "guest-exec":
                self.assertEqual(kwargs["path"], "/usr/libexec/tuna-vm-gnome-reference")
                self.assertEqual(kwargs["arg"], ["observe", '{"nonce":"owned"}'])
                return {"pid": 52}
            return {"exited": False}
        with mock.patch.object(actor, "command", side_effect=command):
            with self.assertRaisesRegex(TimeoutError, "retirement unconfirmed"):
                actor.run("gnome-reference", "observe", '{"nonce":"owned"}', timeout=.03)
        self.assertEqual(actor.pending_guest_pid, 52)
        self.assertEqual(actor.guest_exec_state, "known")
        self.assertTrue(actor.poisoned)

    def test_timed_out_exec_is_not_claimed_retired(self):
        actor, _ = self.actor()
        def command(name, **kwargs):
            return {'pid': 51} if name == 'guest-exec' else {'exited': False}
        with mock.patch.object(actor, 'command', side_effect=command):
            with self.assertRaisesRegex(TimeoutError, 'retirement unconfirmed'):
                actor.run('inventory', timeout=.03)
        self.assertEqual(actor.pending_guest_pid, 51)
        self.assertEqual(actor.guest_exec_state, 'known')
        self.assertTrue(actor.poisoned)

    def test_known_exec_pid_survives_transport_timeout(self):
        actor, _ = self.actor()
        with mock.patch.object(actor, 'command', side_effect=[{'pid': 51}, TimeoutError('transport')]):
            with self.assertRaisesRegex(TimeoutError, 'inventory timed out awaiting guest-exec-status for pid 51'):
                actor.run('inventory', timeout=.1)
        self.assertEqual(actor.pending_guest_pid, 51)

    def test_lost_initial_exec_ack_records_unknown_child_before_send(self):
        actor, _ = self.actor()
        def command(*args, **kwargs):
            self.assertEqual(actor.guest_exec_state, 'unknown')
            raise TimeoutError('lost acknowledgement')
        with mock.patch.object(actor, 'command', side_effect=command):
            with self.assertRaisesRegex(TimeoutError, 'inventory timed out awaiting the guest-exec acknowledgement'):
                actor.run('inventory', timeout=.1)
        self.assertEqual(actor.guest_exec_state, 'unknown')
        self.assertIsNone(actor.pending_guest_pid)
        self.assertTrue(actor.poisoned)
        with self.assertRaisesRegex(RuntimeError, 'retirement unconfirmed'):
            actor.run('inventory')

    def test_missing_or_stale_command_id_is_never_accepted(self):
        for result in ({'return': True}, {'return': True, 'id': 'stale:1'}):
            with self.subTest(result=result):
                actor, peer = self.actor()
                peer.sendall(json.dumps(result).encode() + b'\n')
                with self.assertRaisesRegex(RuntimeError, 'correlation'):
                    actor.command('guest-ping')
                self.assertTrue(actor.poisoned)

    def test_buffered_duplicate_cannot_satisfy_next_command(self):
        actor, peer = self.actor()
        def reply(peer, stop):
            request = json.loads(peer.recv(65536))
            response = json.dumps({'return': True, 'id': request['id']}).encode() + b'\n'
            peer.sendall(response + response)
        self.server(peer, reply)
        self.assertTrue(actor.command('guest-ping'))
        with self.assertRaisesRegex(RuntimeError, 'correlation'):
            actor.command('guest-ping')
        self.assertTrue(actor.poisoned)

    def test_actual_silent_exec_obeys_original_caller_deadline(self):
        actor, peer = self.actor()
        actor._caller_deadline = time.monotonic() + .05
        requests = []
        def consume(peer, stop):
            raw = bytearray()
            while not raw.endswith(b'\n'):
                raw.extend(peer.recv(4096))
            requests.append(json.loads(raw))
            stop.wait(.2)
        self.server(peer, consume)
        began = time.monotonic()
        with self.assertRaises(TimeoutError):
            actor.run('inventory', timeout=30)
        self.assertLess(time.monotonic() - began, .7)
        self.assertEqual([value['execute'] for value in requests], ['guest-exec'])
        self.assertEqual(actor.guest_exec_state, 'unknown')
        self.assertTrue(actor.poisoned)

    def test_actual_constructor_handshake_obeys_caller_deadline(self):
        with tempfile.TemporaryDirectory() as directory:
            path = str(Path(directory) / 'qga.sock')
            listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            listener.bind(path)
            listener.listen(1)
            listener.settimeout(1)
            stop = threading.Event()
            errors = []
            def stall():
                try:
                    with listener.accept()[0] as peer:
                        peer.recv(4096)
                        stop.wait(.2)
                except BaseException as error:
                    errors.append(error)
            thread = threading.Thread(target=stall)
            thread.start()
            began = time.monotonic()
            try:
                with self.assertRaises(TimeoutError):
                    GuestAgent(path, deadline=began + .05)
                self.assertLess(time.monotonic() - began, .7)
            finally:
                stop.set()
                listener.close()
                thread.join(2)
            self.assertFalse(thread.is_alive())
            self.assertEqual(errors, [])

    def test_constructor_resets_partial_prefix_at_fragmented_delimiter(self):
        for fragmented in (False, True):
            with self.subTest(fragmented=fragmented), tempfile.TemporaryDirectory() as directory:
                path = str(Path(directory) / 'qga.sock')
                listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                listener.bind(path)
                listener.listen(1)
                listener.settimeout(1)
                errors = []
                def server():
                    try:
                        with listener.accept()[0] as peer:
                            peer.settimeout(1)
                            request = bytearray()
                            while not request.endswith(b'\n'):
                                request.extend(peer.recv(4096))
                            nonce = json.loads(request.lstrip(b'\xff'))['arguments']['id']
                            # Valid non-object stale lines are ignored before
                            # nonce; stale partial JSON must be discarded.
                            peer.sendall(b'[]\nnull\n17\n{"stale":')
                            if fragmented:
                                peer.sendall(b'\xff')
                                time.sleep(.01)
                                peer.sendall(json.dumps({'return': nonce}).encode() + b'\n')
                            else:
                                peer.sendall(b'\xff' + json.dumps({'return': nonce}).encode() + b'\n')
                    except BaseException as error:
                        errors.append(error)
                thread = threading.Thread(target=server)
                thread.start()
                actor = None
                try:
                    actor = GuestAgent(path)
                    self.assertFalse(actor.poisoned)
                    self.assertEqual(actor.guest_exec_state, 'none')
                finally:
                    if actor is not None:
                        actor.close()
                    listener.close()
                    thread.join(2)
                self.assertFalse(thread.is_alive())
                self.assertEqual(errors, [])

    def test_direct_command_cannot_outlive_original_factory_deadline(self):
        actor, _ = self.actor()
        actor._caller_deadline = time.monotonic() + .05
        began = time.monotonic()
        with self.assertRaises(TimeoutError):
            actor.command('guest-ping', deadline=began + 30)
        self.assertLess(time.monotonic() - began, .7)
        self.assertTrue(actor.poisoned)

    def test_nonfinite_operation_timeout_is_rejected_before_exec(self):
        for timeout in (float('inf'), float('nan'), True, 0, -1):
            actor, _ = self.actor()
            with self.subTest(timeout=timeout), self.assertRaises(ValueError):
                actor.run('core-apps', 'desktop', 'prepare', '{}', timeout=timeout)
            self.assertIsNone(actor.pending_guest_pid)
            self.assertFalse(actor.poisoned)


    def test_core_failure_transport_emits_only_bounded_sanitized_receipt(self):
        diagnostic = {'domain': 'desktop', 'operation': 'prepare', 'exception_type': 'RuntimeError',
                      'sites': [{'module': 'guest.py', 'function': 'desktop', 'line': 44}]}
        valid = {'core_apps_error': diagnostic}
        # A failed child's bounded stderr tail is part of the sanitized
        # receipt (it is the only self-evidencing part of an EDS failure);
        # anything beyond the bound, or not text, is not.
        valid_stderr = {'core_apps_error': {**diagnostic, 'exception_type': 'CalledProcessError',
                                            'returncode': 1, 'stderr': 'child said no'}}
        invalid = [
            {**valid, 'private': 'private field'},
            {'core_apps_error': {**diagnostic, 'domain': []}},
            {'core_apps_error': {**diagnostic, 'operation': 'private field'}},
            {'core_apps_error': {**diagnostic, 'message': 'private field'}},
            {'core_apps_error': {**diagnostic, 'sites': diagnostic['sites'] * 5}},
            {'core_apps_error': {**diagnostic, 'stderr': 'private field' * 200}},
            {'core_apps_error': {**diagnostic, 'stderr': ['private field']}},
            {'core_apps_error': {**diagnostic, 'stderr': ''}}]
        for record in [valid, valid_stderr, *invalid]:
            actor, peer = self.actor()
            def reply(peer, stop):
                for value in ({'pid': 51}, {'exited': True, 'exitcode': 1,
                        'out-data': base64.b64encode(json.dumps(record).encode()).decode(),
                        'err-data': base64.b64encode(b'private stderr').decode()}):
                    request = bytearray()
                    while not request.endswith(b'\n'):
                        request.extend(peer.recv(4096))
                    request = json.loads(request)
                    peer.sendall(json.dumps({'return': value, 'id': request['id']}).encode() + b'\n')
            self.server(peer, reply)
            stream = io.StringIO()
            with self.subTest(record=record), contextlib.redirect_stdout(stream), \
                    self.assertRaises(RuntimeError) as error:
                actor.run('core-apps', 'desktop', 'prepare', '{}')
            public = str(error.exception) + stream.getvalue()
            self.assertNotIn('private', public)
            if record is valid or record is valid_stderr:
                self.assertIn('RuntimeError' if record is valid else 'CalledProcessError', public)
                self.assertIn('guest.py', public)
                if record is valid_stderr:
                    self.assertIn('child said no', public)
            else:
                self.assertEqual(stream.getvalue(), '')
                self.assertNotIn('sites', str(error.exception))
            self.assertEqual(actor.guest_exec_state, 'none')
            self.assertIsNone(actor.pending_guest_pid)

    def qemu_chardev(self, serve):
        """A real listening chardev socket; serve(listener) owns every accept."""
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        path = str(Path(directory.name) / 'qga.sock')
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        listener.bind(path)
        listener.listen(4)
        listener.settimeout(2)
        errors = []
        def run():
            try:
                serve(listener)
            except BaseException as error:
                errors.append(error)
        thread = threading.Thread(target=run)
        thread.start()
        def finish():
            listener.close()
            thread.join(3)
            self.assertFalse(thread.is_alive(), 'chardev thread not retired')
            self.assertEqual(errors, [])
        self.addCleanup(finish)
        return path

    @staticmethod
    def request(peer):
        data = bytearray()
        while not data.endswith(b'\n'):
            chunk = peer.recv(4096)
            if not chunk:
                return None
            data.extend(chunk)
        return json.loads(data.lstrip(b'\xff'))

    def test_wake_reopen_reconnects_until_restored_port_replies(self):
        # The Linux 7.3 restore leaves the guest port host-disconnected: the
        # sync on the stale connection is read but its reply never arrives.
        # Only after the host reopens does the stalled reply flush, ahead of
        # the fresh one, into the new connection.
        stale = []
        closed = threading.Event()
        def serve(listener):
            listener.accept()[0].close()  # The pre-suspend connection.
            peer = listener.accept()[0]
            with peer:
                peer.settimeout(2)
                stale.append(self.request(peer)['arguments']['id'])
                if self.request(peer) is None:
                    closed.set()
            with listener.accept()[0] as peer:
                peer.settimeout(2)
                nonce = self.request(peer)['arguments']['id']
                peer.sendall(b'\xff' + json.dumps({'return': stale[0]}).encode() + b'\n'
                             + b'\xff' + json.dumps({'return': nonce}).encode() + b'\n')
                ping = self.request(peer)
                peer.sendall(json.dumps({'return': {'woke': True}, 'id': ping['id']}).encode() + b'\n')
                self.request(peer)
        path = self.qemu_chardev(serve)
        actor = GuestAgent.__new__(GuestAgent)
        actor._caller_deadline = None
        actor._path = path
        actor.pending_guest_pid = None
        actor.guest_exec_state = 'none'
        actor.command_nonce = 'tuna-qga-test'
        actor.command_sequence = 0
        actor.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        actor.socket.connect(path)
        actor.buffer = bytearray()
        actor.poisoned = False
        self.addCleanup(actor.close)
        began = time.monotonic()
        # Generous attempt bound: a loaded runner must not time the first
        # reconnect out before the chardev thread has accepted it.
        self.assertEqual(actor.reopen_after_wake(timeout=4, attempt=.75), 2)
        self.assertLess(time.monotonic() - began, 3)
        self.assertTrue(closed.is_set(), 'stalled connection was not closed before reopening')
        self.assertFalse(actor.poisoned)
        self.assertEqual(actor.command('guest-ping'), {'woke': True})

    def test_wake_reopen_exhaustion_names_connections_and_poisons(self):
        accepted = []
        def serve(listener):
            listener.settimeout(.1)
            stop = time.monotonic() + 1.5
            while time.monotonic() < stop:
                try:
                    accepted.append(listener.accept()[0])
                except (TimeoutError, OSError):
                    pass
            for peer in accepted:
                peer.close()
        path = self.qemu_chardev(serve)
        actor, _ = self.actor()
        actor._caller_deadline = None
        actor._path = path
        actor.guest_exec_state = 'none'
        began = time.monotonic()
        with self.assertRaisesRegex(TimeoutError, r'no guest-sync reply on [2-9] reopened connection\(s\) within 0.3s'):
            actor.reopen_after_wake(timeout=.3, attempt=.1)
        self.assertLess(time.monotonic() - began, .9)
        self.assertTrue(actor.poisoned)
        self.assertEqual(actor.socket.fileno(), -1)
        with self.assertRaisesRegex(RuntimeError, 'poisoned'):
            actor.command('guest-ping')

    def test_wake_reopen_refuses_owned_child_or_invalid_bounds_without_closing(self):
        for state, pid, bounds, error in (
                ('known', 51, (2, .2), RuntimeError), ('unknown', None, (2, .2), RuntimeError),
                ('none', None, (0, .2), ValueError), ('none', None, (2, float('nan')), ValueError),
                ('none', None, (.1, .2), ValueError)):
            with self.subTest(state=state, bounds=bounds):
                actor, _ = self.actor()
                actor._path = '/nonexistent/qga.sock'
                actor.guest_exec_state = state
                actor.pending_guest_pid = pid
                with self.assertRaises(error):
                    actor.reopen_after_wake(timeout=bounds[0], attempt=bounds[1])
                self.assertFalse(actor.poisoned)
                self.assertNotEqual(actor.socket.fileno(), -1)
                self.assertEqual((actor.guest_exec_state, actor.pending_guest_pid), (state, pid))


if __name__ == '__main__':
    unittest.main()
