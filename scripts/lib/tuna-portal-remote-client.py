#!/usr/bin/python3
"""Real GNOME portal consent, linked screen cast, legacy input and libei delivery."""
import json
import importlib.util
import os
from pathlib import Path
import select
import subprocess
import sys
import time
from gi.repository import Gio, GLib
dump_spec = importlib.util.spec_from_file_location("tuna_pipewire_dump", Path(__file__).with_name("tuna-pipewire-dump.py"))
dump_module = importlib.util.module_from_spec(dump_spec)
dump_spec.loader.exec_module(dump_module)
out = Path(sys.argv[1])
mode = sys.argv[2]
interface = 'org.freedesktop.portal.RemoteDesktop'
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
responses = {}
def response(_conn, _sender, path, _iface, _signal, params, _data):
    responses[path] = params.unpack()
bus.signal_subscribe(None, 'org.freedesktop.portal.Request', 'Response', None, None,
                     Gio.DBusSignalFlags.NONE, response, None)
def call(iface, method, args, path='/org/freedesktop/portal/desktop', connection=bus):
    return connection.call_sync('org.freedesktop.portal.Desktop', path, iface, method,
                                args, None, Gio.DBusCallFlags.NONE, 30000, None).unpack()
def request(iface, method, signature, args):
    handle, = call(iface, method, GLib.Variant(signature, args))
    if method == 'Start': out.with_suffix('.ready').write_text(mode)
    deadline = time.monotonic() + 60
    while handle not in responses and time.monotonic() < deadline:
        GLib.MainContext.default().iteration(False)
        time.sleep(.01)
    if handle not in responses: raise RuntimeError(method + ' timed out')
    return responses.pop(handle)
def options(token): return {'handle_token': GLib.Variant('s', token)}
opts = options('create')
opts['session_handle_token'] = GLib.Variant('s', 'remoteproof' + str(os.getpid()))
code, result = request(interface, 'CreateSession', '(a{sv})', (opts,))
if code and mode == 'locked':
    out.with_suffix('.response.json').write_text(json.dumps({'mode': mode, 'response': code, 'stage': 'CreateSession'}, indent=2))
    print('locked denied at CreateSession with response ' + str(code))
    sys.exit(0)
if code: raise RuntimeError('CreateSession failed ' + str(code))
session = result['session_handle']
opts = options('devices')
# R-EIS-TOUCH asks for the touchscreen too; every other grant goes without.
types = 7 if mode == 'touch' else 3
opts['types'] = GLib.Variant('u', types)
code, _ = request(interface, 'SelectDevices', '(oa{sv})', (session, opts))
if code: raise RuntimeError('SelectDevices failed')
opts = options('sources')
opts.update({'types': GLib.Variant('u', 1), 'multiple': GLib.Variant('b', False),
             'cursor_mode': GLib.Variant('u', 1)})
code, _ = request('org.freedesktop.portal.ScreenCast', 'SelectSources', '(oa{sv})', (session, opts))
if code: raise RuntimeError('SelectSources failed')
code, result = request(interface, 'Start', '(osa{sv})', (session, '', options('start')))
out.with_suffix('.response.json').write_text(json.dumps({'mode': mode, 'response': code, 'results': result}, indent=2))
if mode in ('cancel', 'locked'):
    if code == 0: raise RuntimeError(mode + ' unexpectedly granted remote control')
    print(mode + ' denied with response ' + str(code))
    sys.exit(0)
if code != 0 or result.get('devices') != types: raise RuntimeError('device grant missing: ' + str(result.get('devices')))
node = result['streams'][0][0]
reply, fds = bus.call_with_unix_fd_list_sync('org.freedesktop.portal.Desktop', '/org/freedesktop/portal/desktop',
    'org.freedesktop.portal.ScreenCast', 'OpenPipeWireRemote', GLib.Variant('(oa{sv})', (session, {})),
    None, Gio.DBusCallFlags.NONE, 30000, None, None)
fd = fds.get(reply.unpack()[0])
try:
    subprocess.run(['gst-launch-1.0', '-q', 'pipewiresrc', 'fd=' + str(fd), 'path=' + str(node),
                    'num-buffers=1', '!', 'videoconvert', '!', 'pngenc', '!', 'filesink',
                    'location=' + str(out)], pass_fds=(fd,), check=True, timeout=30)
finally: os.close(fd)
other = Gio.DBusConnection.new_for_address_sync(os.environ['DBUS_SESSION_BUS_ADDRESS'],
    Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None)
def input_call(method, signature, args, connection=bus):
    return call(interface, method, GLib.Variant(signature, (session, {}, *args)), connection=connection)
try:
    input_call('NotifyKeyboardKeycode', '(oa{sv}iu)', (30, 1), other)
except GLib.Error: pass
else: raise RuntimeError('foreign owner injected keyboard input')
before_legacy = json.loads(Path('/out/input.json').read_text())
input_call('NotifyPointerMotionAbsolute', '(oa{sv}udd)', (node, 640., 400.))
input_call('NotifyPointerButton', '(oa{sv}iu)', (0x110, 1))
input_call('NotifyPointerButton', '(oa{sv}iu)', (0x110, 0))
input_call('NotifyKeyboardKeycode', '(oa{sv}iu)', (48, 1))
input_call('NotifyKeyboardKeycode', '(oa{sv}iu)', (48, 0))
def delivered(keycode, before):
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        state = json.loads(Path('/out/input.json').read_text())
        if (any(key['keycode'] == keycode for key in state['keys'][len(before['keys']):])
                and len(state['buttons']) > len(before['buttons'])):
            return state
        time.sleep(.05)
    raise RuntimeError('input was accepted but not delivered to the Wayland GTK client: ' + str(state))
out.with_suffix('.legacy-input.json').write_text(json.dumps(delivered(56, before_legacy)))
def wait_for(seconds, condition, failure):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if condition(): return
        time.sleep(.05)
    raise RuntimeError(failure)
def touches():
    return json.loads(Path('/out/input.json').read_text())['touches']
if mode == 'eis':
    before_eis = json.loads(Path('/out/input.json').read_text())
    reply, fds = bus.call_with_unix_fd_list_sync('org.freedesktop.portal.Desktop', '/org/freedesktop/portal/desktop',
        interface, 'ConnectToEIS', GLib.Variant('(oa{sv})', (session, {})), None,
        Gio.DBusCallFlags.NONE, 30000, None, None)
    fd = fds.get(reply.unpack()[0])
    process = subprocess.Popen(['/out/remote-ei', str(fd)], pass_fds=(fd,),
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    deadline = time.monotonic() + 15
    try:
        if not select.select([process.stdout], [], [], 15)[0]:
            raise RuntimeError('libei sender did not send its frames within 15 seconds')
        receipt = process.stdout.readline()
        if receipt != b'libei keyboard and absolute pointer/button frames sent\n':
            raise RuntimeError('libei sender exited before sending frames: ' + repr(receipt))
        print(receipt.decode(), end='', flush=True)
        # EIS disconnect revokes queued input. Observe the actual GTK receipt
        # before allowing the sender to close, not after a fixed 200 ms sleep.
        state = delivered(38, before_eis)
        process.stdin.write(b'\n')
        process.stdin.flush()
        if process.wait(timeout=max(0, deadline - time.monotonic())) != 0:
            raise RuntimeError('libei sender failed after delivery acknowledgement')
        out.with_suffix('.eis-input.json').write_text(json.dumps(state))
    finally:
        if process.poll() is None:
            process.kill()
        process.wait()
        process.stdin.close()
        process.stdout.close()
        os.close(fd)
elif mode == 'touch':
    # R-EIS-TOUCH: libei touch reaches the real GTK client; the lock takes
    # the held contact back, and nothing sent afterwards arrives.
    reply, fds = bus.call_with_unix_fd_list_sync('org.freedesktop.portal.Desktop', '/org/freedesktop/portal/desktop',
        interface, 'ConnectToEIS', GLib.Variant('(oa{sv})', (session, {})), None,
        Gio.DBusCallFlags.NONE, 30000, None, None)
    fd = fds.get(reply.unpack()[0])
    try:
        process = subprocess.Popen(['/out/remote-ei', str(fd), 'touch'], pass_fds=(fd,),
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
    finally: os.close(fd)
    def receipt(expected):
        if not select.select([process.stdout], [], [], 15)[0]:
            raise RuntimeError('libei touch sender never reported ' + repr(expected))
        line = process.stdout.readline()
        if line != expected:
            raise RuntimeError('expected ' + repr(expected) + ', got ' + repr(line) + ', exit ' + str(process.poll()))
        print(line.decode(), end='', flush=True)
    try:
        receipt(b'libei touch device resumed\n')
        wait_for(5, lambda: json.loads(Path('/out/compositor-state.json').read_text())['touch']['capability'],
                 'the seat never advertised touch for the remote touchscreen')
        # The GTK client binds wl_touch on the new capability.
        time.sleep(1)
        before = len(touches())
        process.stdin.write(b'\n')
        receipt(b'libei touch frames sent\n')
        wait_for(5, lambda: [t['type'] for t in touches()[before:]] == ['begin', 'update', 'end', 'begin'],
                 'GTK did not receive down, motion, up and the held down')
        down, motion = touches()[before:before + 2]
        if abs(motion['x'] - down['x'] - 40) > 1 or abs(motion['y'] - down['y'] - 40) > 1:
            raise RuntimeError('touch motion arrived at the wrong place: ' + str((down, motion)))
        out.with_suffix('.active').write_text(str(node))
        wait_for(60, out.with_suffix('.revoke').exists, 'runner did not revoke grant')
        wait_for(5, lambda: touches()[-1]['type'] in ('end', 'cancel'),
                 'the held contact was not taken back')
        revoked = touches()
        process.stdin.write(b'\n')
        receipt(b'libei touch disconnected\n')
        if process.wait(timeout=5) != 0: raise RuntimeError('libei touch sender exited ' + str(process.returncode))
        time.sleep(1)
        if touches() != revoked: raise RuntimeError('revoked touch reached the GTK client')
        out.with_suffix('.touch-input.json').write_text(json.dumps(revoked))
    finally:
        if process.poll() is None: process.kill()
        process.wait()
        process.stdin.close()
        process.stdout.close()
elif mode == 'refresh':
    # R-EIS-REFRESH: the layout changes under a live libei connection.
    reply, fds = bus.call_with_unix_fd_list_sync('org.freedesktop.portal.Desktop', '/org/freedesktop/portal/desktop',
        interface, 'ConnectToEIS', GLib.Variant('(oa{sv})', (session, {})), None,
        Gio.DBusCallFlags.NONE, 30000, None, None)
    fd = fds.get(reply.unpack()[0])
    try:
        process = subprocess.Popen(['/out/remote-ei', str(fd), 'refresh'], pass_fds=(fd,),
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
    finally: os.close(fd)
    def receipt(expected):
        if not select.select([process.stdout], [], [], 20)[0]:
            raise RuntimeError('libei refresh sender never reported ' + repr(expected))
        line = process.stdout.readline()
        if line != expected:
            raise RuntimeError('expected ' + repr(expected) + ', got ' + repr(line) + ', exit ' + str(process.poll()))
        print(line.decode(), end='', flush=True)
    def pressed_keys():
        return json.loads(Path('/out/compositor-state.json').read_text())['seat_pressed_key_count']
    def layout(name):
        # Where GNOME Settings writes it, which the shell reads.
        subprocess.run(['gsettings', 'set', 'org.gnome.desktop.input-sources', 'sources',
                        "[('xkb', '" + name + "')]"],
                       env={**os.environ, 'GSETTINGS_BACKEND': 'dconf'}, check=True, timeout=10)
    try:
        receipt(b'libei keyboard resumed, Shift held\n')
        wait_for(5, lambda: pressed_keys() == 1, 'held libei Shift never reached seat state')
        layout('de')
        process.stdin.write(b'\n')
        receipt(b'libei keyboard replaced with a new keymap\n')
        wait_for(5, lambda: pressed_keys() == 0, 'Shift stayed held across the device replacement')
        # The GTK client takes the new wl_keyboard keymap.
        time.sleep(1)
        before = len(json.loads(Path('/out/input.json').read_text())['keys'])
        process.stdin.write(b'\n')
        receipt(b'libei key sent on the new keyboard\n')
        def typed():
            keys = json.loads(Path('/out/input.json').read_text())['keys'][before:]
            # Evdev 44 is XKB 52; keyval 0x79 is a lowercase y.
            return any(key == {'keyval': 0x79, 'keycode': 52} for key in keys)
        wait_for(5, typed, 'the new keyboard did not type y in the GTK client')
        out.with_suffix('.refresh-input.json').write_text(Path('/out/input.json').read_text())
        process.stdin.write(b'\n')
        if process.wait(timeout=5) != 0: raise RuntimeError('libei refresh sender exited ' + str(process.returncode))
    finally:
        if process.poll() is None: process.kill()
        process.wait()
        process.stdin.close()
        process.stdout.close()
        layout('us')
elif mode == 'modifiers':
    # R-EIS-MODIFIERS: the sender learns Caps Lock only from
    # ei_keyboard.modifiers: off at first, then on, then off.
    # R-REMOTE-LOCKSTATE: the portal backend owns the Mutter session, so this
    # process may not read its lock state.
    def mutter(path, iface, method, args):
        return bus.call_sync('org.gnome.Mutter.RemoteDesktop', path, iface, method, args, None,
                             Gio.DBusCallFlags.NONE, 10000, None).unpack()
    parent = '/org/gnome/Mutter/RemoteDesktop/Session'
    xml, = mutter(parent, 'org.freedesktop.DBus.Introspectable', 'Introspect', None)
    paths = [parent + '/' + node.path for node in Gio.DBusNodeInfo.new_for_xml(xml).nodes]
    if not paths: raise RuntimeError('no live Mutter remote session to read')
    for path in paths:
        for name in ('CapsLockState', 'NumLockState'):
            try:
                mutter(path, 'org.freedesktop.DBus.Properties', 'Get',
                       GLib.Variant('(ss)', ('org.gnome.Mutter.RemoteDesktop.Session', name)))
            except GLib.Error as error:
                remote = Gio.DBusError.get_remote_error(error)
                if remote != 'org.freedesktop.DBus.Error.AccessDenied':
                    raise RuntimeError(name + ' refused with ' + str(remote) + ', not AccessDenied')
            else: raise RuntimeError('a foreign caller read ' + name)
        properties, = mutter(path, 'org.freedesktop.DBus.Properties', 'GetAll',
                             GLib.Variant('(s)', ('org.gnome.Mutter.RemoteDesktop.Session',)))
        if {'CapsLockState', 'NumLockState'} & set(properties):
            raise RuntimeError('GetAll gave a foreign caller the lock state')
    print('remote lock state: foreign reads denied', flush=True)
    # R-REMOTE-KEYMAP: nor set the session's keymap or read it.
    for path in paths:
        for interface_name, method, args in (
                ('org.gnome.Mutter.RemoteDesktop.Session', 'SetKeymap', GLib.Variant('(a{sv})', ({},))),
                ('org.freedesktop.DBus.Properties', 'Get',
                 GLib.Variant('(ss)', ('org.gnome.Mutter.RemoteDesktop.Session', 'CurrentKeymap')))):
            try:
                mutter(path, interface_name, method, args)
            except GLib.Error as error:
                remote = Gio.DBusError.get_remote_error(error)
                if remote != 'org.freedesktop.DBus.Error.AccessDenied':
                    raise RuntimeError(method + ' refused with ' + str(remote) + ', not AccessDenied')
            else: raise RuntimeError('a foreign caller reached the keymap with ' + method)
    print('remote keymap: foreign SetKeymap and CurrentKeymap denied', flush=True)
    reply, fds = bus.call_with_unix_fd_list_sync('org.freedesktop.portal.Desktop', '/org/freedesktop/portal/desktop',
        interface, 'ConnectToEIS', GLib.Variant('(oa{sv})', (session, {})), None,
        Gio.DBusCallFlags.NONE, 30000, None, None)
    fd = fds.get(reply.unpack()[0])
    try:
        process = subprocess.Popen(['/out/remote-ei', str(fd), 'modifiers'], pass_fds=(fd,),
                                   stdout=subprocess.PIPE, bufsize=0)
    finally: os.close(fd)
    try:
        for state in (b'off', b'on', b'off again'):
            if not select.select([process.stdout], [], [], 20)[0]:
                raise RuntimeError('libei never saw Caps Lock ' + repr(state))
            line = process.stdout.readline()
            if line != b'libei modifiers: Caps Lock ' + state + b'\n':
                raise RuntimeError('expected Caps Lock ' + repr(state) + ', got ' + repr(line) + ', exit ' + str(process.poll()))
            print(line.decode(), end='', flush=True)
        if process.wait(timeout=5) != 0: raise RuntimeError('libei modifiers sender exited ' + str(process.returncode))
    finally:
        if process.poll() is None: process.kill()
        process.wait()
        process.stdout.close()
elif mode in ('revoke', 'backend-disconnect'):
    # Require a clean seat baseline; expose only the aggregate count.
    # Legacy notify calls queue input; GTK's key-down delivery can be
    # observed before its matching key-up reaches the seat snapshot.
    # Require the same empty baseline, but wait for actual release.
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        telemetry = json.loads(Path('/out/compositor-state.json').read_text())
        if telemetry['seat_pressed_key_count'] == 0:
            break
        time.sleep(.05)
    else:
        raise RuntimeError('seat baseline did not become empty after legacy key release')
    # Leave Shift held so lock/backend-loss must release real seat state.
    input_call('NotifyKeyboardKeycode', '(oa{sv}iu)', (42, 1))
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        telemetry = json.loads(Path('/out/compositor-state.json').read_text())
        if telemetry['seat_pressed_key_count'] == 1: break
        time.sleep(.05)
    else: raise RuntimeError('held remote Shift never reached seat state')
    out.with_suffix('.active').write_text(str(node))
    # The lock step also sets up the touch grant before it revokes.
    wait_for(60, out.with_suffix('.revoke').exists, 'runner did not revoke grant')
elif mode == 'eis-revoke':
    # R-EIS-REVOKE (ADR 0011 L7): a delivered libei client keeps its live
    # connection until the compositor revokes the grant, then is told.
    reply, fds = bus.call_with_unix_fd_list_sync('org.freedesktop.portal.Desktop', '/org/freedesktop/portal/desktop',
        interface, 'ConnectToEIS', GLib.Variant('(oa{sv})', (session, {})), None,
        Gio.DBusCallFlags.NONE, 30000, None, None)
    fd = fds.get(reply.unpack()[0])
    try:
        process = subprocess.Popen(['/out/eis-revoke', str(fd)], pass_fds=(fd,), stdout=subprocess.PIPE)
    finally: os.close(fd)
    def receipt(seconds, expected, failure):
        if not select.select([process.stdout], [], [], seconds)[0]: raise RuntimeError(failure)
        line = process.stdout.readline()
        if line != expected: raise RuntimeError(failure + ': ' + repr(line) + ', exit ' + str(process.poll()))
    try:
        receipt(15, b'libei devices resumed\n', 'libei keyboard and pointer never resumed')
        if select.select([process.stdout], [], [], 1)[0]:
            raise RuntimeError('the live grant dropped its libei client: ' + repr(process.stdout.readline()))
        out.with_suffix('.active').write_text(str(node))
        deadline = time.monotonic() + 30
        while not out.with_suffix('.revoke').exists() and time.monotonic() < deadline: time.sleep(.01)
        if not out.with_suffix('.revoke').exists(): raise RuntimeError('runner did not revoke grant')
        revoked_at = time.monotonic()
        receipt(2, b'libei disconnected\n', 'the libei client was not disconnected within 2 s of revocation')
        if process.wait(timeout=5) != 0: raise RuntimeError('libei client exited ' + str(process.returncode))
        print('libei client disconnected ' + str(round(time.monotonic() - revoked_at, 3)) + 's after revocation', flush=True)
    finally:
        if process.poll() is None: process.kill()
        process.wait()
        process.stdout.close()
elif mode == 'disconnect': bus.close_sync(None)
else: call('org.freedesktop.portal.Session', 'Close', None, session)
deadline = time.monotonic() + 2
while time.monotonic() < deadline:
    raw_dump = subprocess.check_output(["pw-dump", "--no-colors"], timeout=1)
    out.with_suffix(".pw-dump.txt").write_bytes(raw_dump)
    nodes = dump_module.dump_objects(raw_dump)
    if time.monotonic() >= deadline:
        raise RuntimeError("PipeWire withdrawal exceeded two seconds")
    if not any(item.get('id') == node and item.get('type') == 'PipeWire:Interface:Node' for item in nodes):
        if mode in ('revoke', 'backend-disconnect'):
            deadline = time.monotonic() + 2
            while time.monotonic() < deadline:
                telemetry = json.loads(Path('/out/compositor-state.json').read_text())
                if telemetry['seat_pressed_key_count'] == 0: break
                time.sleep(.05)
            else: raise RuntimeError('revocation left remote Shift held in seat state')
            # Backend loss is observed by the bounded registry poll. Check
            # post-revocation admission only once stream and seat teardown are
            # observable, rather than racing the triggering kill/lock call.
            before_revoked_input = json.loads(Path('/out/input.json').read_text())
            # The GNOME frontend may acknowledge its fire-and-forget notify
            # even after the backend is gone. Actual seat/client delivery is
            # the admission oracle, not that outer void-method reply.
            try: input_call('NotifyKeyboardKeycode', '(oa{sv}iu)', (30, 1))
            except GLib.Error: pass
            denial_deadline = time.monotonic() + 2
            while time.monotonic() < denial_deadline:
                state = json.loads(Path('/out/input.json').read_text())
                telemetry = json.loads(Path('/out/compositor-state.json').read_text())
                if state['keys'] != before_revoked_input['keys'] or telemetry['seat_pressed_key_count'] != 0:
                    raise RuntimeError('revoked input reached real seat/client state')
                time.sleep(.05)
            out.with_suffix('.revoked-input.json').write_text(json.dumps(state))
        print('real portal remote keyboard/pointer delivered; revoked node absent; held seat state cleared')
        break
    time.sleep(.05)
else: raise RuntimeError('revocation retained linked screen-cast node')
