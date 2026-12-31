"""Original-user display, portal, input-method and native-dialog observations."""
import base64
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time

from guest import MODULE, RUN_STATE
from native_session import digest, process

PORTAL_LOG = Path('/run/tuna-core-apps-portal.jsonl')
IME_LOG = Path('/run/tuna-core-apps-ime.jsonl')


def _spawn(context, kind, arguments):
    path = PORTAL_LOG if kind == 'portal' else IME_LOG
    if path.exists():
        raise RuntimeError('owned monitor already exists; no observer reuse')
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    try:
        child = subprocess.Popen(['/usr/bin/python', str(MODULE), '--monitor', kind,
                                  json.dumps(arguments, separators=(',', ':'))],
                                 stdin=subprocess.DEVNULL, stdout=descriptor, stderr=subprocess.DEVNULL,
                                 env=context.environment(), user=context.uid,
                                 group=context.owner.pw_gid,
                                 extra_groups=os.getgrouplist(context.owner.pw_name, context.owner.pw_gid),
                                 start_new_session=True)
    finally:
        os.close(descriptor)
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        if child.poll() is not None:
            raise RuntimeError('actual original-user bus observer exited before admission')
        rows = _rows(path)
        if rows and rows[0].get('ready') is True:
            identity = process(child.pid, context.uid)
            state = json.loads(RUN_STATE.read_text())
            state[kind + '_monitor'] = identity
            RUN_STATE.write_text(json.dumps(state))
            return identity
        time.sleep(0.05)
    child.terminate()
    child.wait(timeout=2)
    raise RuntimeError('actual original-user monitor admission deadline expired')


def _rows(path):
    if path.stat().st_size > 524288:
        raise RuntimeError('bounded original-user bus observation exceeded evidence limit')
    raw = path.read_text()
    # A write in progress is readiness, never a fabricated complete message.
    complete = raw[:raw.rfind('\n') + 1]
    return [json.loads(line) for line in complete.splitlines()]


def _ime_summary(log_rows, messages):
    observer_errors = [row for row in log_rows if 'observer_error_type' in row]
    details = sorted({str(row.get('observer_error_detail', ''))[:200] for row in observer_errors
                      if row.get('observer_error_detail')})
    return {'rows': len(log_rows), 'preedit_rows': len(messages),
            'observer_errors': len(observer_errors),
            'observer_error_details': details[:3]}


IBUS_DAEMON_EXE = '/usr/bin/ibus-daemon'
IBUS_BUS_NAME = 'org.freedesktop.IBus'
IBUS_DAEMON_PACKAGE = 'ibus'


class ForeignPreeditSender(RuntimeError):
    """An IBus preedit signal arrived from someone other than the daemon."""


def _proc_pids(uid, match):
    """PIDs whose owner matches and whose resolved executable matches.

    Vanished processes are normal mid-scan.
    """
    found = []
    for entry in Path('/proc').iterdir():
        if not entry.name.isdigit():
            continue
        try:
            if entry.stat().st_uid != uid:
                continue
            if not match((entry / 'exe').resolve(strict=True)):
                continue
        except (FileNotFoundError, PermissionError, RuntimeError):
            continue
        found.append(int(entry.name))
    return sorted(found)


def _proc_exe_pids(exe, uid):
    """PIDs with exactly the given resolved executable and owner."""
    return _proc_pids(uid, lambda path: str(path) == exe)


def _proc_basename_pids(name, uid):
    """PIDs with the given resolved executable basename and owner.

    Discovery only: trust comes from the package ownership verified at
    admission, never from the name that found the process.
    """
    return _proc_pids(uid, lambda path: path.name == name)


def admit_ibus_daemons(context):
    """Admit the original user's one IBus daemon principal.

    The IBus bus implements no GetConnectionUnixProcessID, so the daemon
    cannot be identified through bus credentials; it is admitted
    out-of-band instead. The session has exactly one owner of its daemon
    (#1014: the session's IBus unit, or the bridge only when no unit
    exists), so exactly one uid-owned ibus-daemon executable must run: a
    second is the login race come back, and is refused. The daemon is
    strictly identified and must be owned by the ibus package, which a
    spoof binary cannot satisfy. Swapping the serving daemon requires
    replacing the admitted one, which the per-observation liveness check
    detects. Returned as a one-member list, the shape the run state keeps.
    """
    pids = _proc_exe_pids(IBUS_DAEMON_EXE, context.uid)
    if not pids:
        pids = _proc_basename_pids('ibus-daemon', context.uid)
    if not pids:
        raise RuntimeError('no original-user IBus daemon process')
    if len(pids) != 1:
        raise RuntimeError('original-user IBus daemon not unique: ' + repr(sorted(pids)))
    identity = process(pids[0], context.uid)
    package = context.command(['pacman', '-Qqo', identity['exe']]).stdout.strip()
    if package != IBUS_DAEMON_PACKAGE:
        raise RuntimeError('IBus daemon not owned by ibus package: ' + package)
    return [identity | {'package': package}]


def check_preedit_sender(value, ibus_owner):
    """Require a preedit signal to come from the admitted daemon owner."""
    if value.get('sender') != ibus_owner:
        raise ForeignPreeditSender('foreign IBus preedit sender: ' + repr(value.get('sender')))


def check_preedit_destinations(messages):
    """Require one composing client per fixture observation.

    Destination unique names cannot be mapped to PIDs on the IBus bus;
    unanimity plus compositor focus attestation plus typed-input and
    candidate-content agreement is the actor binding. A second
    simultaneous composer fails loudly instead of misattributing.
    """
    destinations = {message.get('destination') for message in messages}
    if len(destinations) > 1:
        raise RuntimeError('multiple simultaneous IBus composers: '
                           + repr(sorted(destinations, key=repr)))


def ibus_owner_binding(log_rows):
    """The daemon unique name bound at observer admission."""
    ready = [row for row in log_rows if row.get('ready') is True and row.get('kind') == 'ime']
    if len(ready) != 1:
        raise RuntimeError('original IBus observer admission is not unique')
    owner = ready[0].get('ibus_owner')
    if not isinstance(owner, str) or not re.fullmatch(r':\d+\.\d+', owner):
        raise RuntimeError('original IBus observer admission lacks daemon name binding')
    return owner


def _stop(context, kind):
    state = json.loads(RUN_STATE.read_text())
    original = state[kind + '_monitor']
    current = process(original['pid'], context.uid)
    if current != original:
        raise RuntimeError('original observer PID/start/code changed before retirement')
    os.kill(original['pid'], signal.SIGTERM)
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        try:
            fields = Path(f"/proc/{original['pid']}/stat").read_text().rsplit(')', 1)[1].split()
        except FileNotFoundError:
            return {'original': original, 'original_process_departed': True}
        if fields[0] == 'Z' or int(fields[19]) != original['start_ticks']:
            return {'original': original, 'original_process_departed': True}
        time.sleep(0.05)
    raise RuntimeError('original owned bus observer did not retire')


def monitor(kind, arguments):
    import gi
    gi.require_version('Gio', '2.0')
    from gi.repository import Gio, GLib
    if os.geteuid() == 0 or kind not in ('portal', 'ime'):
        raise RuntimeError('actual ordinary-user bounded bus observer required')
    if kind == 'portal':
        address = os.environ['DBUS_SESSION_BUS_ADDRESS']
        rules = ["type='method_call',interface='org.freedesktop.portal.Camera',member='AccessCamera'",
                 "type='method_call',interface='org.freedesktop.impl.portal.Access',member='AccessDialog'",
                 "type='signal',interface='org.freedesktop.portal.Request',member='Response'"]
    else:
        address = subprocess.check_output(['ibus', 'address'], text=True, timeout=3).strip()
        rules = ["type='signal',interface='org.freedesktop.IBus.InputContext',member='UpdatePreeditText'",
                 "type='signal',interface='org.freedesktop.IBus.InputContext',member='UpdatePreeditTextWithMode'"]
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    bus = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)
    # Only the session bus (portal) can map names to peer credentials; the
    # IBus bus answers no credential queries, so it gets no second channel.
    credentials = None
    if kind == 'portal':
        credentials = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)

    def unpack(value):
        if isinstance(value, GLib.Variant):
            return unpack(value.unpack())
        if isinstance(value, (tuple, list)):
            return [unpack(item) for item in value]
        if isinstance(value, dict):
            return {key: unpack(item) for key, item in value.items()}
        return value

    def owner(name):
        pid = credentials.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus',
                                    'org.freedesktop.DBus', 'GetConnectionUnixProcessID',
                                    GLib.Variant('(s)', (name,)), GLib.VariantType.new('(u)'),
                                    Gio.DBusCallFlags.NONE, 2000, None).unpack()[0]
        return process(pid, os.geteuid())
    count = 0
    ibus_owner = None

    def collect(value):
        # GIO filters share the message worker: synchronous credential queries
        # here run only after the filter returned, on the main-loop thread.
        try:
            if kind == 'ime':
                # The IBus bus cannot map names to PIDs, so per-message
                # credential lookups are impossible here; the sender is
                # bound to the admitted daemon owner instead, and a foreign
                # sender retires the observer fail-closed.
                check_preedit_sender(value, ibus_owner)
                if value['destination'] is None:
                    raise RuntimeError('real IBus preedit has no original client destination')
            else:
                value['sender_identity'] = owner(value['sender'])
            print(json.dumps(value), flush=True)
        except ForeignPreeditSender as error:
            print(json.dumps({'observer_error_type': type(error).__name__,
                              'observer_error_detail': str(error)[:500]}), flush=True)
            os._exit(5)
        except Exception as error:
            print(json.dumps({'observer_error_type': type(error).__name__,
                              'observer_error_detail': str(error)[:500]}), flush=True)
        return False

    def receive(connection, message, incoming, unused):
        nonlocal count
        if not incoming or message.get_interface() == 'org.freedesktop.DBus':
            return message
        member = message.get_member()
        if member not in ('AccessCamera', 'AccessDialog', 'Response',
                          'UpdatePreeditText', 'UpdatePreeditTextWithMode'):
            return message
        count += 1
        if count > 256:
            os._exit(3)
        body = unpack(message.get_body())
        if len(json.dumps(body)) > 8192:
            os._exit(4)
        value = {'interface': message.get_interface(), 'member': member,
                 'path': message.get_path(), 'serial': message.get_serial(),
                 'sender': message.get_sender(), 'destination': message.get_destination(), 'body': body}
        GLib.idle_add(collect, value)
        if message.get_message_type() == Gio.DBusMessageType.METHOD_CALL:
            return None
        return message
    bus.add_filter(receive, None)
    if kind == 'ime':
        # ibus-daemon is its own bus implementation without
        # org.freedesktop.DBus.Monitoring (BecomeMonitor is UnknownMethod),
        # but it honors eavesdrop match rules, which deliver the daemon's
        # client-destined preedit signals to this observer.
        for rule in rules:
            bus.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus',
                          'AddMatch', GLib.Variant('(s)', (rule + ",eavesdrop='true'",)), None,
                          Gio.DBusCallFlags.NONE, 2000, None)
        # ... and without GetConnectionUnixProcessID, so sender PIDs are
        # unresolvable; bind the daemon by its owned well-known name once,
        # at admission, instead of per-message credential lookups.
        ibus_owner = bus.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus',
                                   'org.freedesktop.DBus', 'GetNameOwner',
                                   GLib.Variant('(s)', (IBUS_BUS_NAME,)),
                                   GLib.VariantType.new('(s)'),
                                   Gio.DBusCallFlags.NONE, 2000, None).unpack()[0]
        if not isinstance(ibus_owner, str) or not re.fullmatch(r':\d+\.\d+', ibus_owner):
            raise RuntimeError('original IBus daemon owns no unique bus name')
    else:
        bus.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus.Monitoring',
                      'BecomeMonitor', GLib.Variant('(asu)', (rules, 0)), None,
                      Gio.DBusCallFlags.NONE, 2000, None)
    ready = {'ready': True, 'kind': kind, 'uid': os.geteuid()}
    if kind == 'ime':
        ready['ibus_owner'] = ibus_owner
        ready['address'] = address
    print(json.dumps(ready), flush=True)
    GLib.MainLoop().run()


def _ppid(pid):
    try:
        return int((Path('/proc') / str(pid) / 'stat').read_text().rsplit(')', 1)[1].split()[1])
    except (FileNotFoundError, PermissionError, ProcessLookupError, ValueError, IndexError):
        return None


def _cmdline(pid, proc_root=Path('/proc')):
    """Bounded process command line, or None when unreadable."""
    try:
        raw = (proc_root / str(pid) / 'cmdline').read_bytes()
    except (FileNotFoundError, PermissionError, ProcessLookupError):
        return None
    text = raw.replace(b'\0', b' ').decode('utf-8', errors='replace').strip()
    return text[:500] if text else None


def _journal_message(entry):
    message = entry.get('MESSAGE') or ''
    if isinstance(message, list):
        message = bytes(message).decode('utf-8', errors='replace')
    return message


def crash_journal(context, pid):
    """systemd-coredump's record of one departed process, from this boot's journal.

    Diagnostic evidence only: the process's own last messages (stderr reaches
    the journal, so a g_assert's message is among them) and coredump's
    message, whose text carries each thread's backtrace. None until coredump
    has finished with the process.
    """
    if type(pid) is not int or pid <= 1:
        raise ValueError('departed process id required')
    def entries(match):
        listed = context.command(['journalctl', '--boot', '--no-pager', '-o', 'json', match], check=False)
        if listed.returncode:
            raise RuntimeError('journal of this boot unreadable: ' + listed.stderr.strip()[:500])
        return [json.loads(line) for line in listed.stdout.splitlines() if line.strip()]
    dumped = [entry for entry in entries(f'COREDUMP_PID={pid}')
              if entry.get('COREDUMP_UID') == str(context.uid)]
    if not dumped:
        return None
    # One crash leaves several COREDUMP_PID records and only the
    # systemd-coredump one carries the backtrace in its message; the
    # others' messages are empty. Taking the last record read an empty
    # message in run 47981407963, so the caller's exact-signature check
    # rejected a crash whose every structured field matched, for want
    # of a text another record of the same crash held. Prefer the
    # backtrace-bearing record; the last record stands when none has
    # one, and the caller's signature is unchanged either way.
    record = next((entry for entry in reversed(dumped)
                   if 'Stack trace of thread' in _journal_message(entry)), dumped[-1])
    message = _journal_message(record)
    if 'Stack trace of thread' not in message:
        # On this image's systemd the coredump worker logs the "dumped
        # core" message, backtraces included, as its own journal entry
        # under its own identity: no COREDUMP_PID field, so the match
        # above never returns it, and the structured records' messages
        # stay empty (run 48211350771: the collector read the journal
        # 30 s after the worker's entry was written and still selected
        # an empty message, and the exact-signature check rejected the
        # crash again). The worker's entry names the crash in its text
        # ("Process <pid> (<comm>) of user <uid> dumped core."); adopt
        # that entry's message for this pid. Nothing else about the
        # record changes, and the caller's signature is unchanged.
        worker = [entry for entry in entries('_COMM=coredump-worker')
                  if f'Process {pid} (' in _journal_message(entry)
                  and 'Stack trace of thread' in _journal_message(entry)]
        if worker:
            message = _journal_message(worker[-1])
    # The kernel names each thread that crashed in an audit record under the
    # same PID. Keep those apart from the last messages: a process that
    # repeats a warning pushed them out (run 52735604201: 40 GStreamer
    # assertions, so the crash lost the thread names its check needs).
    own = entries(f'_PID={pid}')
    crashed = [entry for entry in own if _journal_message(entry).startswith('ANOM_ABEND ')]
    own = [entry for entry in own if entry not in crashed][-40:] + crashed[-40:]
    return {'pid': pid, 'exe': record.get('COREDUMP_EXE'), 'signal': int(record.get('COREDUMP_SIGNAL', 0)),
            'coredump_message': message[:65536],
            'app_messages': [_journal_message(entry)[:2000] for entry in own
                             if entry.get('_UID') == str(context.uid)]}


def _ibus_app_wiring(pid, uid, proc_root=Path('/proc')):
    """App-side IBus join: which bus and IM module the composing client sees.

    Zero preedit rows with a healthy engine means the keys never reached it:
    either the app talks to a different daemon than the engine (#1014), or
    the app bypasses IBus entirely (GTK_IM_MODULE). Unreadable values stay
    None: an unverifiable join never counts.
    """
    entry = proc_root / str(pid)
    try:
        if entry.stat().st_uid != uid:
            return None
        raw = (entry / 'environ').read_bytes()
    except (FileNotFoundError, PermissionError, ProcessLookupError):
        return None
    values = {}
    for key in ('IBUS_ADDRESS', 'GTK_IM_MODULE'):
        found = [item.split(b'=', 1)[1].decode('utf-8', errors='replace') for item in raw.split(b'\0')
                 if item.startswith(key.encode() + b'=')]
        values[key.lower()] = found[0] if len(found) == 1 else None
    return {'pid': pid, **values}


def _ibus_engine_wiring(uid, proc_root=Path('/proc')):
    """Owned libpinyin engine process with its parent and bus address.

    With two ibus-daemons behind one bus file (#1014), the engine may sit
    on a different bus than the bridge or the monitor; recording which
    daemon spawned it (ppid) and which bus it joined (IBUS_ADDRESS) makes
    that split visible. Unreadable processes are skipped like the tour
    shell scan: an unverifiable process never counts.
    """
    for path in proc_root.glob('[0-9]*'):
        try:
            if path.stat().st_uid != uid:
                continue
            if os.readlink(path / 'exe') != '/usr/lib/ibus-libpinyin/ibus-engine-libpinyin':
                continue
            stat = (path / 'stat').read_text().rsplit(')', 1)[1].split()
            raw = (path / 'environ').read_bytes()
            addresses = [entry.split(b'=', 1)[1].decode() for entry in raw.split(b'\0')
                         if entry.startswith(b'IBUS_ADDRESS=')]
            return {'pid': int(path.name), 'ppid': int(stat[1]),
                    'bus_address': addresses[0] if len(addresses) == 1 else None}
        except (FileNotFoundError, PermissionError, ProcessLookupError):
            continue
    return None


def user_operation(operation, arguments):
    import gi
    from gi.repository import Gio, GLib
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)

    def call(destination, path, interface, method, parameters=None):
        return bus.call_sync(destination, path, interface, method, parameters, None,
                             Gio.DBusCallFlags.NONE, 3000, None).unpack()

    def service_identity(name):
        pid = call('org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus',
                   'GetConnectionUnixProcessID', GLib.Variant('(s)', (name,)))[0]
        return process(pid, os.geteuid())

    if operation == 'display-scale':
        service, path = 'org.gnome.Mutter.DisplayConfig', '/org/gnome/Mutter/DisplayConfig'
        before = call(service, path, service, 'GetCurrentState')
        serial, monitors, logical, properties = before
        if len(monitors) != 1 or len(logical) != 1 or len(logical[0][5]) != 1:
            raise RuntimeError('Core-app profile requires one actual native QEMU output')
        spec, modes, unused = monitors[0]
        current = [mode for mode in modes if mode[6].get('is-current')]
        if len(current) != 1 or arguments['scale'] not in current[0][5]:
            raise RuntimeError('requested scale not supported by actual native output mode')
        x, y, unused_scale, transform, primary, unused_specs, unused_props = logical[0]
        output = [(x, y, float(arguments['scale']), transform, primary, [(spec[0], current[0][0], {})])]
        options = {}
        if 'layout-mode' in properties:
            options['layout-mode'] = GLib.Variant('u', properties['layout-mode'])
        call(service, path, service, 'ApplyMonitorsConfig',
             GLib.Variant('(uua(iiduba(ssa{sv}))a{sv})', (serial, 1, output, options)))
        after = call(service, path, service, 'GetCurrentState')
        if len(after[2]) != 1 or after[2][0][2] != arguments['scale']:
            raise RuntimeError('actual output scale did not equal requested temporary scale')
        return {'before': before, 'after': after, 'scale': after[2][0][2],
                'service_identity': service_identity(service), 'temporary_not_persistent': True}
    if operation == 'default-handler':
        file = Gio.File.new_for_path(arguments['path'])
        info = file.query_info('standard::content-type', Gio.FileQueryInfoFlags.NONE, None)
        content_type = info.get_content_type()
        app = Gio.AppInfo.get_default_for_type(content_type, False)
        if app is None or app.get_id() is None:
            raise RuntimeError('no actual installed default handler for controlled content')
        return {'content_type': content_type, 'mime': Gio.content_type_get_mime_type(content_type),
                'default_handler': app.get_id(), 'supports_files': app.supports_files(),
                'supports_uris': app.supports_uris()}
    if operation == 'camera-permission':
        service = 'org.freedesktop.impl.portal.PermissionStore'
        try:
            value = call(service, '/org/freedesktop/impl/portal/PermissionStore', service,
                         'Lookup', GLib.Variant('(ss)', ('devices', 'camera')))
        except GLib.Error as error:
            if Gio.DBusError.get_remote_error(error) != 'org.freedesktop.portal.Error.NotFound':
                raise
            value = None
        identity = service_identity(service)
        if identity['exe'] != '/usr/lib/xdg-permission-store':
            raise RuntimeError('permission store owner is not installed real backend')
        return {'lookup': value, 'app_id': arguments['actor']['id'], 'service_identity': identity}
    if operation == 'ime-engine':
        gi.require_version('IBus', '1.0')
        from gi.repository import IBus
        IBus.init()
        ibus = IBus.Bus.new()
        if not ibus.is_connected():
            raise RuntimeError('real original-user IBus bus unavailable')
        previous = ibus.get_global_engine()
        if previous is None:
            # Fresh CI sessions configure no preloaded engines, so the daemon
            # offers no global engine until one is activated. Establish the
            # documented xkb baseline exactly like the nested proof's
            # `ibus engine xkb:us::eng`; the restore below then has a real
            # original to return to.
            if not ibus.set_global_engine('xkb:us::eng'):
                raise RuntimeError('real original-user IBus rejected xkb baseline engine')
            previous = ibus.get_global_engine()
            if previous is None:
                raise RuntimeError('real original-user IBus has no global engine')
        original = previous.get_name()
        requested = 'libpinyin' if arguments['select'] else arguments['original']
        if not ibus.set_global_engine(requested):
            raise RuntimeError('real IBus rejected requested engine selection')
        actual = ibus.get_global_engine()
        if actual is None or actual.get_name() != requested:
            raise RuntimeError('actual IBus global engine differs after real selection')
        return {'original': original, 'actual': actual.get_name(),
                'language': actual.get_language(), 'engine': actual.get_longname()}
    raise ValueError('unknown actual ordinary-user native operation')


def dispatch(operation, arguments, context):
    if operation == 'prepare':
        import web
        prepared_web = web.dispatch('prepare', {}, context)
        deadline = time.monotonic() + 3
        endpoint = web.dispatch('endpoint', {}, context)
        while not endpoint.get('ready') and time.monotonic() < deadline:
            time.sleep(0.05)
            endpoint = web.dispatch('endpoint', {}, context)
        if not endpoint.get('ready') or time.monotonic() >= deadline:
            raise RuntimeError('ordinary real HTTP content endpoint initial readiness expired')
        from PIL import Image, ImageDraw
        image = Image.new('RGB', (480, 320))
        draw = ImageDraw.Draw(image)
        colors = ((32, 74, 135), (204, 0, 0), (78, 154, 6), (252, 233, 79))
        for (x, y), color in zip(((0, 0), (240, 0), (0, 160), (240, 160)), colors):
            draw.rectangle((x, y, x + 239, y + 159), fill=color)
        draw.text((16, 16), 'Tuna Core Apps ' + context.nonce, fill='white')
        image.save(context.path('principal.png'))
        paragraph = 'Tuna Core Apps actual PDF content\n' + context.nonce + '\nOpen actual controlled link'
        # The page and its URI annotation (PDF user space, origin bottom
        # left), declared so a consumer can click the link where it renders.
        media_box, link_rect = [0, 0, 640, 320], [40, 160, 240, 180]
        stream = (f'BT /F1 12 Tf 40 220 Td (Tuna Core Apps actual PDF content) Tj '
                  f'0 -22 Td ({context.nonce}) Tj 0 -32 Td (Open actual controlled link) Tj ET').encode()
        objects = [b'<< /Type /Catalog /Pages 2 0 R >>',
                   b'<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
                   (f'<< /Type /Page /Parent 2 0 R /MediaBox [{" ".join(map(str, media_box))}] '
                    f'/Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R /Annots [6 0 R] >>').encode(),
                   b'<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>',
                   b'<< /Length ' + str(len(stream)).encode() + b' >>\nstream\n' + stream + b'\nendstream',
                   (f'<< /Type /Annot /Subtype /Link /Rect [{" ".join(map(str, link_rect))}] /Border [0 0 1] '
                    f'/A << /S /URI /URI ({endpoint["url"]}) >> >>').encode()]
        pdf, offsets = bytearray(b'%PDF-1.4\n'), [0]
        for index, obj in enumerate(objects, 1):
            offsets.append(len(pdf))
            pdf.extend(f'{index} 0 obj\n'.encode() + obj + b'\nendobj\n')
        xref = len(pdf)
        pdf.extend(b'xref\n0 7\n0000000000 65535 f \n')
        for offset in offsets[1:]:
            pdf.extend(f'{offset:010d} 00000 n \n'.encode())
        pdf.extend(f'trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n'.encode())
        context.path('principal.pdf').write_bytes(pdf)
        font = Path('/usr/share/tuna-core-apps/NotoSansCJKjp-Regular.otf')
        if digest(font) != '68a3fc98800b2a27b371f2fb79991daf3633bd89309d4ffaa6946fd587f375b5':
            raise RuntimeError('official immutable font control differs')
        import shutil
        shutil.copyfile(font, context.path(font.name))
        for name in ('principal.png', 'principal.pdf', font.name):
            os.chown(context.path(name), context.uid, context.owner.pw_gid)
        monitor_identity = _spawn(context, 'portal', {})
        return {'png': {'sha256': digest(context.path('principal.png')), 'size': [480, 320],
                        'quadrants': colors},
                'pdf': {'sha256': digest(context.path('principal.pdf')), 'text': paragraph,
                        'link': endpoint['url'], 'media_box': media_box, 'link_rect': link_rect},
                'font': {'filename': font.name, 'sha256': digest(font)},
                'portal_monitor': monitor_identity,
                'web': {'prepared': prepared_web, 'endpoint': endpoint}}
    if operation in ('display-scale', 'default-handler', 'camera-permission', 'ime-engine'):
        if operation == 'default-handler':
            relative = str(Path(arguments['path']).relative_to(context.fixture))
            context.path(relative)
        result = context.user(['/usr/bin/python', str(MODULE), '--user-native', operation,
                               json.dumps(arguments, separators=(',', ':'))])
        observed = json.loads(result.stdout)
        if operation == 'display-scale' and observed['service_identity'] != context.identity()['compositor']:
            raise RuntimeError('DisplayConfig owner is not original native compositor')
        if operation == 'ime-engine':
            observed['package'] = context.command(['pacman', '-Q', 'ibus-libpinyin']).stdout.strip()
        if operation == 'ime-engine' and arguments['select']:
            engines = []
            for item in Path('/proc').iterdir():
                if not item.name.isdigit():
                    continue
                try:
                    if item.stat().st_uid == context.uid and (item / 'exe').resolve().name == 'ibus-engine-libpinyin':
                        engines.append(process(int(item.name), context.uid))
                except FileNotFoundError:
                    continue
            if len(engines) != 1:
                raise RuntimeError('genuine selected libpinyin engine process not unique')
            package = context.command(['pacman', '-Qoq', engines[0]['exe']]).stdout.strip()
            if package != 'ibus-libpinyin':
                raise RuntimeError('selected linguistic engine executable not owned by installed libpinyin package')
            observed['engine_process'] = engines[0]
        return observed
    if operation == 'camera-response':
        actor = arguments['actor']
        # The frontend's call: the GTK shell passes it on, so a second one goes to GTK (ADR 0034).
        requests = [row for row in _rows(PORTAL_LOG) if row.get('member') == 'AccessDialog'
                    and row['sender_identity']['exe'] == '/usr/lib/xdg-desktop-portal'
                    and row['body'][0] == arguments['request_path'] and row['body'][1] == actor['id']]
        if len(requests) != 1:
            raise RuntimeError('original Camera Request/backend handle not unique')
        responses = [row for row in _rows(PORTAL_LOG) if row.get('member') == 'Response'
                     and row['path'] == arguments['request_path']]
        if not responses:
            return {'ready': False, 'reason': 'original-camera-response-not-observed'}
        if len(responses) != 1 or responses[0]['sender_identity']['exe'] != '/usr/lib/xdg-desktop-portal':
            raise RuntimeError('actual original Camera Request response/owner not unique')
        return {'ready': True, 'request': requests[0], 'response': responses[0],
                'response_code': responses[0]['body'][0]}
    if operation == 'app-input':
        from guest import desktop
        actor = arguments['actor']
        actual = process(actor['pid'], context.uid)
        if actual != {key: actor[key] for key in actual}:
            raise RuntimeError('original application changed during delivery observation')
        state = desktop('state', {}, context)
        observer = state['keyboard_delivery_observer']
        if observer != {'enabled': True, 'evaluable': True, 'error': None}:
            raise RuntimeError('actual native keyboard emission observer unevaluable')
        windows = [row for row in state['native_keyboard_windows'] if row['window_id'] == actor['window_id']]
        if len(windows) != 1:
            raise RuntimeError('original native surface delivery observation absent/retired')
        window = windows[0]
        if (window['evaluable'] is not True or window['error'] is not None
                or window['client_pid'] != actor['pid'] or window['client_uid'] != context.uid
                or type(window['connection_generation']) is not int or not window['resources']):
            raise RuntimeError('actual native client credentials/bindings unevaluable')
        phase = arguments['phase']
        if phase not in ('unlocked-focused', 'locked', 'postunlock'):
            raise ValueError('explicit keyboard observation phase required')
        if state['locked'] != (phase == 'locked'):
            raise RuntimeError('actual desktop lock state differs from observation phase')
        if phase == 'unlocked-focused' and window['actual_keyboard_focus'] is not True:
            raise RuntimeError('actual seat focus does not belong to the original native app')
        if phase == 'locked' and window['actual_keyboard_focus'] is not False:
            raise RuntimeError('ordinary app retained actual seat keyboard focus under lock')
        generations = [row['binding_generation'] for row in window['resources']]
        if (type(window['connection_generation']) is not int or window['connection_generation'] <= 0
                or any(type(value) is not int or value <= 0 for value in generations)
                or len(set(generations)) != len(generations)
                or not all(type(row['emitted_key_events']) is int
                           and 0 <= row['emitted_key_events'] < 2 ** 64 - 1
                           for row in window['resources'])):
            raise RuntimeError('original actual keyboard binding identity/counter unevaluable')
        return {'actor': actual, 'window_id': actor['window_id'],
                'surface_object_id': window['surface_object_id'],
                'client_pid': window['client_pid'], 'client_uid': window['client_uid'],
                'connection_id': window['connection_id'],
                'connection_generation': window['connection_generation'],
                'resources': window['resources'], 'scope': 'server-emission-not-app-consumption'}
    if operation == 'departed':
        actor = arguments['actor']
        try:
            fields = Path(f"/proc/{actor['pid']}/stat").read_text().rsplit(')', 1)[1].split()
        except FileNotFoundError:
            return {'original_process_departed': True, 'pid_reused': False}
        return {'original_process_departed': fields[0] == 'Z' or int(fields[19]) != actor['start_ticks'],
                'pid_reused': int(fields[19]) != actor['start_ticks']}
    if operation == 'abort-record':
        # A departed app's systemd-coredump record; the caller decides what
        # the abort means. A live original process has no record to read.
        actor = arguments['actor']
        if not dispatch('departed', {'actor': actor}, context)['original_process_departed']:
            raise RuntimeError('original application process is still running')
        record = crash_journal(context, actor['pid'])
        return {'ready': record is not None, 'record': record}
    if operation == 'quit-service':
        # D-Bus activation (DBusActivatable=true) runs Calendar and Software
        # as services (--gapplication-service), and neither Quit ends one.
        # Calendar lives 3 minutes past its last window (gcal-application.c
        # gcal_application_startup: inactivity timeout 3 * 60 * 1000) since
        # its Quit action only destroys the window (gcal_application_quit);
        # its own --quit option quits that running instance
        # (gcal_application_command_line → g_application_quit). Software's
        # quit action only hides the window of a service (gs-application.c
        # quit_activated: G_APPLICATION_IS_SERVICE); its --quit option
        # activates the running instance's shutdown action, which stops the
        # job manager and quits (gs_application_handle_local_options →
        # shutdown_activated).
        commands = {'org.gnome.Calendar': ['/usr/bin/gnome-calendar', '--quit'],
                    'org.gnome.Software': ['/usr/bin/gnome-software', '--quit']}
        actor = arguments['actor']
        if actor['id'] not in commands:
            raise ValueError('application has no supported service quit')
        current = process(actor['pid'], context.uid)
        if current != {key: actor[key] for key in current}:
            raise RuntimeError('original service instance changed before its quit')
        result = context.user(commands[actor['id']])
        return {'argv': commands[actor['id']], 'returncode': result.returncode,
                'stdout': result.stdout, 'stderr': result.stderr}
    if operation in ('picker', 'portal'):
        actor = arguments['actor']
        current = process(actor['pid'], context.uid)
        if current != {key: actor[key] for key in current}:
            raise RuntimeError('original dialog requester changed')
        from guest import desktop
        state = desktop('state', {}, context)
        if operation == 'picker':
            windows = [row for row in state['windows'] if row['parent_window_id'] == actor['window_id']
                       and row['id'] == state['focused'] and row['app_id'] == 'org.gnome.Nautilus']
            if not windows:
                return {'ready': False, 'reason': 'original-parented-file-picker-not-mapped'}
            if len(windows) != 1:
                raise RuntimeError('actual parented native picker not unique')
            value = context.actor({'app_id': 'org.gnome.Nautilus'}, 'discover')
            actual = process(value['pid'], context.uid)
            metadata = context.read_control('inventory')['apps']['org.gnome.Nautilus']
            picker = actual | metadata | {'id': 'org.gnome.Nautilus', 'kind': 'picker',
                                          'window_id': windows[0]['id'], 'caller_app_id': actor['id'],
                                          'original_requester': actor}
        else:
            calls = [row for row in _rows(PORTAL_LOG) if row.get('member') == 'AccessCamera'
                     and row['sender_identity']['pid'] == actor['pid']
                     and row['sender_identity']['start_ticks'] == actor['start_ticks']]
            if not calls:
                raise RuntimeError('no actual original-app Camera portal method call observed')
            request = calls[-1]
            accesses = [row for row in _rows(PORTAL_LOG) if row.get('member') == 'AccessDialog'
                        and row['sender_identity']['exe'] == '/usr/lib/xdg-desktop-portal'
                        and row['body'][0].startswith('/org/freedesktop/portal/desktop/request/')
                        and row['body'][1] == actor['id']]
            if not accesses:
                raise RuntimeError('no real Camera backend AccessDialog for original app')
            backend = accesses[-1]
            # Runa draws the question itself, as a shell surface. Under the GTK shell, which
            # passes it on, it is the GTK backend's window.
            shell = desktop('shell-actor', {}, context)
            if Path(f"/proc/{shell['pid']}/exe").resolve().name == 'runa-tuna':
                return shell | {'original_requester': actor, 'camera_request': request,
                                'backend_request': backend}
            candidates = []
            for item in Path('/proc').iterdir():
                if not item.name.isdigit():
                    continue
                try:
                    if item.stat().st_uid != context.uid or (item / 'exe').resolve().name != 'xdg-desktop-portal-gtk':
                        continue
                    candidates.append(process(int(item.name), context.uid))
                except FileNotFoundError:
                    continue
            if len(candidates) != 1:
                raise RuntimeError('real native camera consent provider not unique')
            windows = [row for row in state['windows'] if row['id'] == state['focused']]
            if len(windows) != 1:
                raise RuntimeError('actual camera consent surface not focused')
            picker = candidates[0] | {'id': 'xdg-desktop-portal-gtk', 'kind': 'portal',
                                      'window_id': windows[0]['id'], 'original_requester': actor,
                                      'camera_request': request, 'backend_request': backend}
        peers = [row for row in state['native_keyboard_windows'] if row['window_id'] == picker['window_id']]
        if (len(peers) != 1 or peers[0]['client_pid'] != picker['pid']
                or peers[0]['client_uid'] != context.uid or peers[0]['actual_keyboard_focus'] is not True):
            raise RuntimeError('actual native dialog seat peer does not match original provider')
        observed = context.actor({'actor': picker})
        # xdg-desktop-portal-gtk's access dialog is a GtkMessageDialog
        # (access.c handle_access_dialog), whose GTK 3 accessible role is
        # alert (gtkmessagedialog.c class_init: ATK_ROLE_ALERT).
        frames = [node for node in observed['nodes'] if node['role'] in ('frame', 'dialog', 'file chooser', 'alert')
                  and node['showing'] and node['active']]
        if len(frames) != 1:
            raise RuntimeError('actual focused native dialog accessibility frame not unique')
        picker['a11y_bus'], picker['a11y_scope'] = observed['a11y_bus'], frames[0]['object_path']
        return picker
    if operation == 'shell-origin':
        from guest import desktop
        observed = context.actor({'actor': arguments['actor']})
        nodes = [node for node in observed['nodes'] if node['path'] == arguments['path']]
        if len(nodes) != 1:
            raise RuntimeError('original shell control path changed')
        frames = [row['name'] for row in nodes[0]['ancestors'] if row['role'] in ('frame', 'dialog')]
        namespaces = {'Location access': 'tuna-location-consent', 'Top Bar': 'tuna-panel',
                      'Input Method Candidates': 'tuna-ibus-candidates', 'Notifications': 'tuna-shell-banners'}
        if not frames or frames[-1] not in namespaces:
            raise RuntimeError('actual shell layer coordinate contract unavailable for this frame')
        state = desktop('state', {}, context)
        layers = [row for row in state['layers'] if row['namespace'] == namespaces[frames[-1]]]
        if len(layers) != 1:
            raise RuntimeError('original shell control layer not unique')
        return {'x': layers[0]['rect'][0], 'y': layers[0]['rect'][1], 'layer': layers[0]}
    if operation == 'ime-monitor-start':
        if IME_LOG.exists():
            previous = json.loads(RUN_STATE.read_text()).get('ime_retired')
            if previous is not True:
                raise RuntimeError('previous real IBus monitor not retired')
            IME_LOG.unlink()
        daemons = admit_ibus_daemons(context)
        state = json.loads(RUN_STATE.read_text())
        state['ime_retired'] = False
        state['ime_daemons'] = [{key: daemon[key] for key in
                                 ('pid', 'uid', 'start_ticks', 'exe', 'exe_sha256', 'cgroup')}
                                for daemon in daemons]
        RUN_STATE.write_text(json.dumps(state))
        return {'monitor': _spawn(context, 'ime', arguments), 'daemons': daemons}
    if operation == 'ime-monitor-stop':
        result = _stop(context, 'ime')
        state = json.loads(RUN_STATE.read_text())
        state['ime_retired'] = True
        RUN_STATE.write_text(json.dumps(state))
        return result
    if operation == 'ime-state':
        actor = arguments['actor']
        process(actor['pid'], context.uid)
        log_rows = _rows(IME_LOG)
        admitted = json.loads(RUN_STATE.read_text())
        # Liveness first: a replaced daemon invalidates the name binding,
        # and a departed observer leaves only stale rows.
        try:
            daemons = admitted.get('ime_daemons')
            daemons_alive = (isinstance(daemons, list) and bool(daemons)
                             and all(process(daemon['pid'], context.uid) == daemon
                                     for daemon in daemons))
        except FileNotFoundError:
            daemons_alive = False
        if not daemons_alive:
            raise RuntimeError('original IBus daemons changed or departed')
        try:
            monitor_state = admitted.get('ime_monitor')
            monitor_alive = (monitor_state is not None
                             and process(monitor_state['pid'], context.uid) == monitor_state)
        except FileNotFoundError:
            monitor_alive = False
        if not monitor_alive:
            raise RuntimeError('original IBus bus observer departed or changed')
        ibus_owner = ibus_owner_binding(log_rows)
        messages = [row for row in log_rows if row.get('member') in
                    ('UpdatePreeditText', 'UpdatePreeditTextWithMode')]
        foreign = [row for row in messages if row.get('sender') != ibus_owner]
        if foreign:
            raise RuntimeError('foreign IBus preedit sender observed: ' + repr(foreign[0].get('sender')))
        check_preedit_destinations(messages)
        summary = _ime_summary(log_rows, messages)
        latest = messages[-1] if messages else None
        visible = (latest is not None and len(latest['body']) >= 3 and latest['body'][2] is True
                   and isinstance(latest['body'][0], list) and len(latest['body'][0]) >= 3
                   and latest['body'][0][0] == 'IBusText' and bool(latest['body'][0][2]))
        from guest import desktop
        shell = desktop('shell-actor', {}, context)
        tree = desktop('tree', {'actor': shell}, context)
        state = desktop('state', {}, context)
        focused = [row for row in state['native_keyboard_windows'] if row['window_id'] == actor['window_id']]
        if (len(focused) != 1 or focused[0]['client_pid'] != actor['pid']
                or focused[0]['client_uid'] != context.uid or focused[0]['actual_keyboard_focus'] is not True):
            raise RuntimeError('real preedit native seat focus belongs to another client')
        candidates = [node['name'] for node in tree['nodes'] if node['showing']
                      and any(parent['name'] == 'Input Method Candidates' for parent in node['ancestors'])]
        # Focused editable contents distinguish "typed keys never arrived"
        # (empty) from "keys bypassed the engine" (literal text committed).
        # Password fields never leave the guest; text is bounded.
        focused_editables = []
        for node in tree['nodes']:
            if len(focused_editables) >= 8:
                break
            if not (node.get('focused') and node.get('editable')):
                continue
            if 'password' in str(node.get('role', '')):
                continue
            text = node.get('text')
            focused_editables.append({'path': node.get('path'), 'name': node.get('name'),
                                      'text': text[:120] if isinstance(text, str) else text})
        try:
            file_address = subprocess.check_output(['ibus', 'address'], text=True, timeout=3,
                                                   user=context.uid,
                                                   env=context.environment()).strip() or None
        except (OSError, subprocess.SubprocessError):
            file_address = None
        wiring = {'monitor_address': log_rows[0].get('address') if log_rows else None,
                  'file_address': file_address,
                  'engine': _ibus_engine_wiring(context.uid),
                  'app': _ibus_app_wiring(actor['pid'], context.uid),
                  'daemon_parents': {daemon['pid']: _ppid(daemon['pid']) for daemon in daemons},
                  'daemon_cmdlines': {daemon['pid']: _cmdline(daemon['pid']) for daemon in daemons}}
        return {'preedit_visible': visible,
                'preedit': latest['body'][0][2] if visible else None,
                'real_preedit_message': latest,
                'ime_log_summary': summary,
                'ibus_owner': ibus_owner,
                'ibus_wiring': wiring,
                'focused_editables': focused_editables,
                'destination': messages[-1].get('destination') if messages else None,
                'daemons': daemons,
                'candidates': candidates, 'shell_actor': shell, 'actual_shell_tree': tree,
                'actor': actor}
    if operation == 'lock-ui':
        from guest import desktop
        state = desktop('state', {}, context)
        if state['locked'] is not True:
            raise RuntimeError('private lock UI readiness requested outside actual lock')
        actor = desktop('shell-actor', {}, context)
        tree = context.actor({'actor': actor})
        passwords = [node for node in tree['nodes'] if node['showing'] and node['sensitive']
                     and 'password' in node['role']]
        if len(passwords) > 1:
            raise RuntimeError('original actual lock password control not unique')
        # No text, title, field contents or private accessibility tree leaves
        # this root-only readiness action: only role/visibility/focus
        # flags, so a false readiness still shows whether the control
        # is absent, hidden, insensitive or merely unfocused.
        nodes = [{'role': node['role'], 'showing': node['showing'],
                  'sensitive': node['sensitive'], 'focused': node['focused']}
                 for node in tree['nodes'] if 'password' in node['role']]
        return {'locked': True, 'shell_identity': actor,
                'password_field_ready': len(passwords) == 1 and passwords[0]['focused'],
                'password_nodes': nodes}
    if operation == 'retire-frontends':
        from guest import APP_PACKAGES
        actors = arguments['actors']
        if not isinstance(actors, list) or len(actors) > len(APP_PACKAGES):
            raise ValueError('bounded originally admitted frontend cleanup required')
        pending, retired = [], []
        for actor in actors:
            if actor['kind'] != 'app' or APP_PACKAGES.get(actor['id']) != actor['package']:
                raise RuntimeError('cleanup may retire only originally admitted Core frontends')
            if dispatch('departed', {'actor': actor}, context)['original_process_departed']:
                retired.append({'actor': actor, 'already_departed': True})
                continue
            actual = process(actor['pid'], context.uid)
            if actual != {key: actor[key] for key in actual}:
                raise RuntimeError('frontend cleanup original PID/start/ELF identity changed')
            context.user(['kill', '--signal', 'TERM', '--', str(actual['pid'])])
            pending.append(actor)
        deadline = time.monotonic() + 3
        while pending:
            live = []
            for actor in pending:
                if dispatch('departed', {'actor': actor}, context)['original_process_departed']:
                    retired.append({'actor': actor, 'same_uid_sigterm_departed': True})
                else:
                    live.append(actor)
            pending = live
            if pending and time.monotonic() >= deadline:
                raise RuntimeError('original frontend failure cleanup did not retire within its deadline')
            if pending:
                time.sleep(0.05)
        return {'frontends': retired, 'scope': 'failure-cleanup-not-app-operation-proof'}
    if operation == 'finish':
        state = json.loads(RUN_STATE.read_text())
        result = {}
        if state.get('ime_monitor') and not state.get('ime_retired'):
            result['ime'] = _stop(context, 'ime')
        result['portal'] = _stop(context, 'portal')
        return result
    raise ValueError('unknown typed native observation')
