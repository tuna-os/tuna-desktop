#!/usr/bin/python3
"""Supervised shell-role caller for tuna-screenshot-flash-proof.

The compositor launches this exact PID with --shell-bin. It opens the
supervised control session and declares its session-bus name there, as
tuna-shell-gtk does (protocol 0.52, ADR 0010), so its screenshot calls pass
production admission. Control frames come from the Rust codec modes of
tuna-color-cast-client; SetMotion requests travel over the same session.
"""
import json, os, queue, socket, struct, subprocess, threading, time
from pathlib import Path
from gi.repository import Gio, GLib
art = Path(os.environ['TUNA_FLASH_PROOF_ARTIFACTS'])
codec = os.environ['TUNA_FLASH_PROOF_CODEC']
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
events = queue.Queue()
command_id = 0


def publish(name, value):
    temporary = art/(name+'.tmp')
    temporary.write_text(json.dumps(value))
    temporary.replace(art/name)


def encode(*arguments, frame=None):
    return subprocess.check_output([codec, *arguments], input=frame, timeout=5)


def exact(length):
    data = b''
    while len(data) < length:
        block = control.recv(length-len(data))
        if not block:
            raise EOFError('control socket closed')
        data += block
    return data


def drain():
    # Read every frame, so the compositor never sees a stalled shell.
    try:
        while True:
            prefix = exact(4)
            length, = struct.unpack('<I', prefix)
            events.put(json.loads(encode('--inspect-shell-frame', frame=prefix+exact(length))))
    except Exception as error:
        events.put({'kind': 'closed', 'error': repr(error)})


def expect(predicate, label):
    deadline = time.monotonic()+10
    while True:
        event = events.get(timeout=max(.001, deadline-time.monotonic()))
        if event['kind'] == 'closed':
            raise RuntimeError(label+': '+event['error'])
        if predicate(event):
            return event


def command(mode, *arguments):
    global command_id
    command_id += 1
    number = command_id
    control.sendall(encode(mode, str(number), *arguments))
    result = expect(lambda e: e['kind'] == 'command-result' and e['id'] == number, mode)
    if not result['applied']:
        raise RuntimeError(mode+' refused')
    return [True]


control = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
control.connect(os.environ['TUNA_CONTROL_SOCKET'])
control.sendall(encode('--shell-hello'))
threading.Thread(target=drain, daemon=True).start()
expect(lambda e: e['kind'] == 'snapshot', 'control snapshot')
command('--declare-bus-name', bus.get_unique_name())
publish('client-ready.json', {'pid': os.getpid()})
seen = None
# Bounded: an orphaned client (proof driver gone) must not poll forever.
idle_end = time.monotonic() + 300
while True:
    if time.monotonic() > idle_end:
        raise SystemExit('no new screenshot request within 300 s')
    try:
        request = json.loads((art/'request.json').read_text())
    except (OSError, ValueError):
        time.sleep(.01)
        continue
    if request['id'] == seen:
        time.sleep(.01)
        continue
    seen = request['id']
    idle_end = time.monotonic() + 300
    started = time.monotonic()
    publish('started.json', {'id': seen, 'monotonic': started})
    try:
        if request['method'] == 'SetMotion':
            answer = command('--set-motion', *map(str, request['args']))
        else:
            answer = bus.call_sync(
                'org.gnome.Shell.Screenshot', '/org/gnome/Shell/Screenshot', 'org.gnome.Shell.Screenshot',
                request['method'], GLib.Variant(request['signature'], tuple(request['args'])),
                None, Gio.DBusCallFlags.NO_AUTO_START, 8000, None).unpack()
        response = {'id': seen, 'answer': answer}
    except Exception as error:
        response = {'id': seen, 'error': str(error)}
    response['elapsed'] = time.monotonic() - started
    publish('response.json', response)
