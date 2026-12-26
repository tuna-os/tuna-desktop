#!/usr/bin/python3
"""Supervised shell-role consumer for tuna-color-capture-proof.

Uses production caller admission: this exact PID is launched with --shell-bin.
It never acquires a portal identity or changes compositor capture policy.
Mutter 51 meta-stream-source.c:add_format_param/update_color_state define the
SDR BT.709/gamma-2.2 target checked at the real PipeWire appsink boundary.
The SDR consumer requests raw BGRx without supplying colourimetry; negotiated
producer metadata and actual pixels remain mandatory. Failed GStreamer state
changes retain bounded bus error/debug and actual source caps before teardown.
"""
import hashlib
import json
import os
from pathlib import Path
import queue
import socket
import struct
import subprocess
import time
import threading

from gi.repository import Gio, GLib
from PIL import Image

ART = Path(os.environ['TUNA_COLOR_CAPTURE_ARTIFACTS'])
BUS = Gio.bus_get_sync(Gio.BusType.SESSION, None)
CONTROL = None
CONTROL_EVENTS = queue.Queue()
CONTROL_COMMAND_ID = 0


def publish(name, value):
    path = ART / name
    temporary = path.with_suffix('.tmp')
    temporary.write_text(json.dumps(value, indent=2) + '\n')
    temporary.replace(path)


def call(destination, path, interface, method, signature=None, args=()):
    parameters = GLib.Variant(signature, args) if signature else None
    return BUS.call_sync(destination, path, interface, method, parameters, None,
                         Gio.DBusCallFlags.NO_AUTO_START, 10000, None).unpack()


def wait(predicate, label, seconds=15):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        while GLib.MainContext.default().pending():
            GLib.MainContext.default().iteration(False)
        value = predicate()
        if value:
            return value
        time.sleep(.01)
    raise RuntimeError('timed out: ' + label)


def match_pixel(got, expected):
    assert all(abs(a - b) <= 2 for a, b in zip(got, expected)), (got, expected)


def png_evidence(path, expected):
    # Decode actual production PNG data, and inspect actual chunks rather
    # than trusting a filename, source-code substring or reported colours.
    data = path.read_bytes()
    assert data[:8] == b'\x89PNG\r\n\x1a\n'
    chunks = {}
    offset = 8
    while offset < len(data):
        length = struct.unpack_from('>I', data, offset)[0]
        kind = data[offset + 4:offset + 8]
        chunks[kind] = data[offset + 8:offset + 8 + length]
        offset += length + 12
    assert struct.unpack('>I', chunks[b'gAMA']) == (45455,)
    assert struct.unpack('>8I', chunks[b'cHRM']) == (
        31270, 32900, 64000, 33000, 30000, 60000, 15000, 6000)
    assert not any(kind in chunks for kind in (b'sRGB', b'iCCP', b'cICP', b'mDCV', b'cLLI'))
    with Image.open(path) as image:
        assert image.mode == 'RGBA', image.mode
        got = list(image.getpixel((image.width // 2, image.height // 2))[:3])
        match_pixel(got, expected)
        size = list(image.size)
    return {'path': str(path), 'sha256': hashlib.sha256(data).hexdigest(),
            'size': size, 'centre_rgb': got, 'gamma_scaled': 45455,
            'chromaticities_scaled': list(struct.unpack('>8I', chunks[b'cHRM']))}


def capture_stream(prefix, target, connector, window, expected, hdr=False):
    destination = 'org.gnome.Mutter.ScreenCast'
    session_interface = destination + '.Session'
    session, = call(destination, '/org/gnome/Mutter/ScreenCast', destination,
                    'CreateSession', '(a{sv})', ({},))
    subscription = None
    try:
        if target == 'window':
            stream, = call(destination, session, session_interface, 'RecordWindow',
                           '(a{sv})', ({'window-id': GLib.Variant('t', window)},))
        elif target == 'area':
            stream, = call(destination, session, session_interface, 'RecordArea',
                           '(iiiia{sv})', (320, 200, 640, 400, {}))
        else:
            stream, = call(destination, session, session_interface, 'RecordMonitor',
                           '(sa{sv})', (connector, {}))
        nodes = []

        def added(_bus, _sender, _path, _interface, _signal, parameters):
            nodes.append(parameters.unpack()[0])

        subscription = BUS.signal_subscribe(
            None, destination + '.Stream', 'PipeWireStreamAdded', stream, None,
            Gio.DBusSignalFlags.NONE, added)
        call(destination, session, session_interface, 'Start')
        node = wait(lambda: nodes[0] if nodes else None, 'PipeWire node')
        assert not hdr or target == 'monitor', 'Mutter 51 HDR offer policy is monitor-only'
        raw_path = ART / f'{prefix}-cast-{target}.{"xb30" if hdr else "bgrx"}'
        arguments = [os.environ['TUNA_COLOR_CAST_CONSUMER']]
        if not hdr:
            arguments.append('--sdr')
        arguments.extend((str(node), str(raw_path)))
        # Inspect the real SPA Format event. PipeWire 1.0's GStreamer
        # plugin drops RGB colour fields, so GstVideoInfo defaults are not
        # evidence of the producer's negotiated colour state.
        result = subprocess.run(arguments, capture_output=True, text=True, timeout=20)
        (ART / f'{prefix}-cast-{target}-consumer.log').write_text(result.stdout + result.stderr)
        assert result.returncode == 0, result.stderr
        evidence = json.loads(result.stdout)
        assert evidence['color_range'] == 1 and evidence['color_matrix'] == 1, evidence
        assert evidence['color_primaries'] == (7 if hdr else 1), evidence
        assert evidence['transfer_function'] == (14 if hdr else 4), evidence
        assert evidence['format'] == ('xBGR_210LE' if hdr else 'BGRx'), evidence
        raw = raw_path.read_bytes()
        assert len(raw) == evidence['raw_bytes'], evidence
        centre = ((evidence['height'] // 2) * evidence['stride']
                  + (evidence['width'] // 2) * 4)
        if hdr:
            word = struct.unpack_from('<I', raw, centre)[0]
            actual = [word & 1023, (word >> 10) & 1023, (word >> 20) & 1023]
            assert actual == evidence['centre_rgb10'], evidence
            assert all(abs(a - b) <= 4 for a, b in zip(actual, expected)), (actual, expected)
        else:
            b, g, r = raw[centre:centre + 3]
            actual = [r, g, b]
            assert actual == evidence['centre_rgb'], evidence
            match_pixel(actual, expected)
            preview = ART / f'{prefix}-cast-{target}-preview.png'
            Image.frombytes('RGB', (evidence['width'], evidence['height']), raw,
                            'raw', 'BGRX', evidence['stride']).save(preview)
            evidence['preview_only'] = str(preview)
        return {**evidence, 'node': node, 'target': target,
                'expected_rgb10' if hdr else 'expected_rgb': expected,
                'raw_sha256': hashlib.sha256(raw).hexdigest(),
                'consumer_stderr': result.stderr}
    finally:
        if subscription is not None:
            BUS.signal_unsubscribe(subscription)
        call(destination, session, session_interface, 'Stop')


def selected_window():
    windows, = call('org.gnome.Shell.Introspect', '/org/gnome/Shell/Introspect',
                    'org.gnome.Shell.Introspect', 'GetWindows')
    selected = [key for key, value in windows.items()
                if value.get('app-id', '').startswith('tuna-color-')
                and value.get('has-focus')]
    return selected[0] if len(selected) == 1 else None


def watch_cursor(request):
    """A cursor-mode stream held open, its native consumer logging what the
    cursor metadata says until the proof has moved the pointer enough."""
    destination = 'org.gnome.Mutter.ScreenCast'
    session_interface = destination + '.Session'
    session, = call(destination, '/org/gnome/Mutter/ScreenCast', destination,
                    'CreateSession', '(a{sv})', ({},))
    subscription = consumer = None
    try:
        options = {'cursor-mode': GLib.Variant('u', request['cursor_mode'])}
        if request['target'] == 'area':
            stream, = call(destination, session, session_interface, 'RecordArea',
                           '(iiiia{sv})', (*request['area'], options))
        elif request['target'] == 'window':
            window = wait(selected_window, 'focused colour proof window')
            stream, = call(destination, session, session_interface, 'RecordWindow',
                           '(a{sv})', ({**options, 'window-id': GLib.Variant('t', window)},))
        else:
            _, monitors, _, _ = call(
                'org.gnome.Mutter.DisplayConfig', '/org/gnome/Mutter/DisplayConfig',
                'org.gnome.Mutter.DisplayConfig', 'GetCurrentState')
            stream, = call(destination, session, session_interface, 'RecordMonitor',
                           '(sa{sv})', (monitors[0][0][0], options))
        nodes = []
        subscription = BUS.signal_subscribe(
            None, destination + '.Stream', 'PipeWireStreamAdded', stream, None,
            Gio.DBusSignalFlags.NONE,
            lambda *args: nodes.append(args[5].unpack()[0]))
        call(destination, session, session_interface, 'Start')
        node = wait(lambda: nodes[0] if nodes else None, 'PipeWire node')
        log = ART / f'{request["id"]}.jsonl'
        consumer = subprocess.Popen(
            [os.environ['TUNA_COLOR_CAST_CONSUMER'], '--cursor', str(node), str(log),
             *map(str, request['at'])])

        def done():
            assert consumer.poll() is None, 'cursor consumer exited'
            return (ART / f'{request["id"]}.done').exists()

        wait(done, 'pointer moves', 90)
        return {'node': node, 'log': str(log)}
    finally:
        if consumer is not None:
            consumer.terminate()
            consumer.wait(timeout=5)
        if subscription is not None:
            BUS.signal_unsubscribe(subscription)
        call(destination, session, session_interface, 'Stop')


def control_codec(*arguments, frame=None):
    return subprocess.check_output(
        [os.environ['TUNA_COLOR_CAST_CONSUMER'], *arguments],
        input=frame, timeout=5)


def control_event(predicate, label):
    def received():
        while True:
            try:
                event = CONTROL_EVENTS.get_nowait()
            except queue.Empty:
                return None
            assert event['kind'] != 'error', event
            if predicate(event):
                return event
    return wait(received, label)


def connect_control():
    global CONTROL, CONTROL_COMMAND_ID
    CONTROL = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    CONTROL.connect(os.environ['TUNA_CONTROL_SOCKET'])
    CONTROL.sendall(control_codec('--shell-hello'))

    def exact(length):
        result = bytearray()
        while len(result) < length:
            block = CONTROL.recv(length - len(result))
            if not block:
                raise RuntimeError('supervised control socket closed')
            result.extend(block)
        return bytes(result)

    def reader():
        try:
            while True:
                prefix = exact(4)
                length = struct.unpack('<I', prefix)[0]
                # Transport bound from canonical MAX_FRAME_BYTES. All
                # message variants/tags are decoded by the Rust codec.
                assert length <= 1024 * 1024
                event = json.loads(control_codec('--inspect-shell-frame', frame=prefix + exact(length)))
                CONTROL_EVENTS.put(event)
        except Exception as error:
            CONTROL_EVENTS.put({'kind': 'error', 'error': repr(error)})

    threading.Thread(target=reader, daemon=True).start()
    hello = control_event(lambda event: event['kind'] == 'hello', 'canonical control Hello')
    snapshot = control_event(lambda event: event['kind'] == 'snapshot', 'canonical control Snapshot')
    assert not snapshot['locked'], snapshot
    # The compositor admits this process's Screenshot/ScreenCast calls as the
    # shell only once its pinned control session declares the session-bus
    # unique name those calls come from (protocol 0.52), as tuna-shell-gtk does.
    CONTROL_COMMAND_ID += 1
    CONTROL.sendall(control_codec('--declare-bus-name', str(CONTROL_COMMAND_ID), BUS.get_unique_name()))
    declared = control_event(
        lambda event: event['kind'] == 'command-result' and event['id'] == CONTROL_COMMAND_ID,
        'actual bus name declaration result')
    assert declared['applied'], declared
    return hello


def configure_hdr(request):
    global CONTROL_COMMAND_ID
    destination = 'org.gnome.Mutter.DisplayConfig'
    path = '/org/gnome/Mutter/DisplayConfig'
    serial, monitors, logical, properties = call(destination, path, destination, 'GetCurrentState')
    assert len(monitors) == 1 and len(logical) == 1, (monitors, logical)
    spec, modes, monitor_properties = monitors[0]
    if request['action'] == 'observe-mode':
        assert monitor_properties['color-mode'] == request['expected_mode'], monitor_properties
        return {'connector': spec[0], 'observed_monitor': monitor_properties,
                'observed_without_apply': True}
    supported = monitor_properties['supported-color-modes']
    expect_rejection = request['action'] == 'reject-hdr'
    desired_mode = 0 if request['action'] == 'disable-hdr' else 1
    assert (1 not in supported) if expect_rejection else (desired_mode in supported), supported
    current = next(mode for mode in modes if mode[6].get('is-current'))
    x, y, scale, transform, primary, _, _ = logical[0]
    configuration = [(x, y, scale, transform, primary,
                      [(spec[0], current[0], {'color-mode': GLib.Variant('u', desired_mode)})])]
    options = {}
    if 'layout-mode' in properties:
        options['layout-mode'] = GLib.Variant('u', properties['layout-mode'])
    try:
        call(destination, path, destination, 'ApplyMonitorsConfig',
             '(uua(iiduba(ssa{sv}))a{sv})',
             (serial, 2 if request.get('persistent') else 1, configuration, options))
    except GLib.Error as error:
        if not expect_rejection or 'not supported' not in error.message:
            raise
        return {'connector': spec[0], 'unsupported_hdr_rejected': True,
                'supported_color_modes': supported, 'error': error.message}
    assert not expect_rejection, 'unsupported HDR mode was accepted'
    confirmation = None
    if request.get('persistent'):
        assert CONTROL is not None, 'persistent changes require the real supervised shell connection'
        shown = control_event(lambda event: event['kind'] == 'confirm-display', 'actual display confirmation')
        CONTROL_COMMAND_ID += 1
        CONTROL.sendall(control_codec('--keep-display-change', str(CONTROL_COMMAND_ID)))
        result = control_event(
            lambda event: event['kind'] == 'command-result' and event['id'] == CONTROL_COMMAND_ID,
            'actual keep-display-change result')
        assert result['applied'], result
        confirmation = {'shown': shown, 'result': result, 'supervised_pid': os.getpid()}

    def active():
        _, current_monitors, _, _ = call(destination, path, destination, 'GetCurrentState')
        monitor = current_monitors[0]
        return monitor[2] if monitor[2]['color-mode'] == desired_mode else None

    return {'connector': spec[0], 'active_monitor': wait(active, 'active admitted colour mode'),
            'supported_color_modes': supported, 'confirmation': confirmation}


def capture(request):
    if request.get('action') == 'cursor':
        return watch_cursor(request)
    if request.get('action') == 'observe-outputs':
        serial, monitors, logical, properties = call(
            'org.gnome.Mutter.DisplayConfig', '/org/gnome/Mutter/DisplayConfig',
            'org.gnome.Mutter.DisplayConfig', 'GetCurrentState')
        return {'serial': serial, 'monitors': monitors, 'logical': logical,
                'properties': properties, 'observed_without_apply': True}
    if request.get('action') in ('enable-hdr', 'disable-hdr', 'reject-hdr', 'observe-mode'):
        return configure_hdr(request)
    prefix, expected = request['id'], request['expected']
    _, monitors, _, _ = call(
        'org.gnome.Mutter.DisplayConfig', '/org/gnome/Mutter/DisplayConfig',
        'org.gnome.Mutter.DisplayConfig', 'GetCurrentState')
    assert len(monitors) == 1, monitors
    connector = monitors[0][0][0]

    window = wait(selected_window, 'focused colour proof window')
    evidence = {'id': prefix, 'expected_rgb': expected, 'window': window,
                'screenshots': {}, 'casts': {}}
    for kind, method, signature, flags in (
            ('monitor', 'Screenshot', '(bbs)', (False, False)),
            ('window', 'ScreenshotWindow', '(bbbs)', (False, False, False))):
        path = ART / f'{prefix}-screenshot-{kind}.png'
        ok, used = call('org.gnome.Shell.Screenshot', '/org/gnome/Shell/Screenshot',
                        'org.gnome.Shell.Screenshot', method, signature,
                        (*flags, str(path)))
        assert ok and used == str(path), (ok, used)
        evidence['screenshots'][kind] = png_evidence(path, expected)
    for target in ('monitor', 'window', 'area'):
        evidence['casts'][target] = capture_stream(
            prefix, target, connector, window, expected)
    if 'expected_hdr10' in request:
        evidence['casts']['hdr-monitor'] = capture_stream(
            prefix + '-hdr', 'monitor', connector, window, request['expected_hdr10'], hdr=True)
    return evidence


control_hello = connect_control()
publish('consumer-ready.json', {'pid': os.getpid(), 'control_hello': control_hello})
seen = None
deadline = time.monotonic() + 300
while time.monotonic() < deadline:
    if (ART / 'stop-consumer').exists():
        break
    try:
        request = json.loads((ART / 'capture-request.json').read_text())
    except (OSError, ValueError):
        time.sleep(.01)
        continue
    if request['id'] == seen:
        time.sleep(.01)
        continue
    seen = request['id']
    try:
        publish('capture-response.json', {'id': seen, 'evidence': capture(request)})
    except Exception as error:
        publish('capture-response.json', {'id': seen, 'error': repr(error)})
        raise
    deadline = time.monotonic() + 300
if CONTROL is not None:
    CONTROL.close()
