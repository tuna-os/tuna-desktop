#!/usr/bin/python3
"""Finite root actions owning a second virtio-bound compositor and syncobj client.

Only the fixed root router may invoke this CI helper. The original display
compositor (on std VGA / bochs) and VM remain the caller's owners; the display
compositor is never modified or signalled here. Instead, after lifecycle gates
pass on the display instance, init launches a second shipped tuna-compositor
bound to the virtio render device via TUNA_DRM_DEVICE and a private seatd,
waits for it to modeset and advertise linux-drm-syncobj-v1, and runs every
syncobj client case against its isolated Wayland socket.
"""
import base64
from contextlib import contextmanager
import fcntl
import grp
import hashlib
import json
import os
from pathlib import Path
import pwd
import re
import select
import signal
import stat
import subprocess
import sys
import time
import traceback

ROOT = Path('/run/tuna-explicit-sync-proof')
CLIENT = Path('/usr/libexec/tuna-explicit-sync-client')
SEATD = Path('/usr/bin/seatd')
SEATD_SOCK = Path('/run/seatd.sock')
SHELL_BIN = Path('/usr/bin/tuna-shell-gtk')
PROOF_SOCKET_NAME = 'tuna-syncobj-proof'
# Below the nonce directory. Kept short: the compositor binds
# tuna-<socket name>.control here, and a socket path holds 107 bytes.
PROOF_RUNTIME = Path('proof/run')
CASES = ('ordering', 'destroy', 'unmap', 'disconnect', 'surface-exists', 'invalid-timeline',
         'no-surface', 'unsupported-buffer', 'no-buffer', 'no-acquire', 'no-release', 'conflicting-points',
         'failed-dmabuf', 'invalid-dmabuf', 'invalid-dmabuf-destroy-params', 'destroy-sync-shm',
         'legacy-v3', 'mixed-modifiers-v3', 'mixed-modifiers-v5')
CHECKPOINTS = ('red-presented', 'green-blocked', 'green-presented', 'blue-presented')
ARTIFACTS = ('events.jsonl', 'stderr.log', 'default-format-table.bin', 'surface-format-table.bin',
             'producer-red.ppm', 'producer-green.ppm', 'producer-blue.ppm', 'producer-legacy-v3-red.ppm')
INVENTORY_FILE = 'explicit-sync-drm-inventory.json'
PROOF_LOGS = ('proof-compositor.log', 'seatd.log', INVENTORY_FILE)
SCHEMAS = {'init': {'nonce', 'pid', 'start_ticks', 'uid', 'sha256'},
           'start': {'nonce', 'case'}, 'state': {'nonce'}, 'finish': {'nonce'}, 'cleanup': {'nonce'},
           'file': {'nonce', 'case', 'name', 'offset'}, 'hw-cursor': {'nonce'}}


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def identity(pid):
    path = Path('/proc', str(pid))
    start = int((path / 'stat').read_text().rsplit(')', 1)[1].split()[19])
    executable = (path / 'exe').stat()
    return {'pid': pid, 'start_ticks': start, 'uid': path.stat().st_uid,
            'executable': os.readlink(path / 'exe'),
            'executable_identity': [executable.st_dev, executable.st_ino, executable.st_size,
                                    executable.st_mtime_ns, executable.st_ctime_ns]}


def process(pid):
    original = identity(pid)
    sha256 = digest(Path('/proc', str(pid), 'exe'))
    if identity(pid) != original:
        raise RuntimeError('process source changed during hash observation')
    return dict(original, sha256=sha256)


def same_process(owner):
    # The byte hash is attested once against immutable executable identity.
    # Any inode/size/mtime/ctime change invalidates that attestation. Do not
    # re-read the entire compositor ELF on every checkpoint poll.
    return identity(owner['pid']) == {key: value for key, value in owner.items() if key != 'sha256'}


def save(path, value):
    temporary = path.with_suffix('.tmp')
    fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, 'w') as stream:
        json.dump(value, stream)
    temporary.replace(path)


def secure_directory(path, mode):
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != 0 or stat.S_IMODE(info.st_mode) != mode:
        raise RuntimeError('proof directory must be root owned with exact permissions')


def require_nonce(nonce):
    if type(nonce) is not str or re.fullmatch('[0-9a-f]{32}', nonce) is None:
        raise ValueError('exact host-owned nonce required')
    return ROOT / nonce


def request(action, raw):
    if action not in SCHEMAS or len(raw.encode()) > 4096:
        raise ValueError('bounded fixed proof action required')

    def unique(pairs):
        value = {}
        for key, item in pairs:
            if key in value:
                raise ValueError('duplicate action key')
            value[key] = item
        return value

    value = json.loads(raw, object_pairs_hook=unique)
    if type(value) is not dict or set(value) != SCHEMAS[action]:
        raise ValueError('exact finite action schema required')
    require_nonce(value['nonce'])
    if 'case' in value:
        if action == 'file':
            if type(value['case']) is not str or (value['case'] not in CASES and value['case'] != '_proof'):
                raise ValueError('fixed native artifact scope required')
        elif type(value['case']) is not str or value['case'] not in CASES:
            raise ValueError('fixed native consumer required')
    if action == 'init':
        if any(type(value[key]) is not int or value[key] <= 0 for key in ('pid', 'start_ticks', 'uid')):
            raise ValueError('original non-root compositor identity required')
    if 'sha256' in value and (type(value['sha256']) is not str or re.fullmatch('[0-9a-f]{64}', value['sha256']) is None):
        raise ValueError('exact compositor hash required')
    if action == 'file':
        if type(value['offset']) is not int or not 0 <= value['offset'] <= 1048576 or type(value['name']) is not str:
            raise ValueError('fixed bounded native artifact required')
        if value['case'] == '_proof':
            if value['name'] not in PROOF_LOGS:
                raise ValueError('fixed proof log required')
        elif value['name'] not in ARTIFACTS:
            raise ValueError('fixed bounded native artifact required')
    return value


def load(directory):
    return json.loads((directory / 'state.json').read_text())


@contextmanager
def locked(directory):
    secure_directory(ROOT, 0o711)
    secure_directory(directory, 0o711)
    fd = os.open(directory / 'lock', os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        deadline = time.monotonic() + 1
        while True:
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    raise TimeoutError('finite native state-lock deadline')
                time.sleep(0.001)
        yield
    finally:
        os.close(fd)


def backend(pid):
    """Whether the process runs the DRM backend, as the compositor resolves it
    (BackendChoice::resolve): an explicit drm/kms choice, or the default auto
    with no host Wayland/X11 display in its exec-time environment. The
    installed session (tuna-session) passes no --backend, so auto is the
    production launch."""
    command = Path('/proc', str(pid), 'cmdline').read_bytes().split(b'\0')
    choice = b'auto'
    for index, argument in enumerate(command):
        if argument == b'--backend' and index + 1 < len(command):
            choice = command[index + 1]
        elif argument.startswith(b'--backend='):
            choice = argument[len(b'--backend='):]
    if choice in (b'drm', b'kms'):
        return True
    if choice != b'auto':
        return False
    environment = Path('/proc', str(pid), 'environ').read_bytes().split(b'\0')
    return not any(entry.partition(b'=')[0] in (b'WAYLAND_DISPLAY', b'DISPLAY')
                   and entry.partition(b'=')[2] for entry in environment)


def read_optional(path):
    try:
        return path.read_text().strip()
    except OSError:
        return None


def virtio_kernel_log(limit=40):
    """At most `limit` kernel log lines naming virtio_gpu or virgl (shows
    whether virgl 3D was negotiated; without it no renderD node exists)."""
    for command in (['journalctl', '-k', '--no-pager', '-o', 'short-monotonic'], ['dmesg']):
        try:
            text = subprocess.run(command, capture_output=True, text=True, timeout=3).stdout
        except (OSError, subprocess.SubprocessError):
            continue
        lines = [line[:300] for line in text.splitlines()
                 if re.search('virtio_gpu|virgl', line, re.IGNORECASE)]
        if lines:
            return lines[-limit:]
    return []


def record_inventory_failure(directory, error):
    """Best effort: the lane copies this file even though init failed."""
    inventory = getattr(error, 'inventory', None)
    if inventory is None:
        return
    inventory = dict(inventory, message=str(error), virtio_kernel_log=virtio_kernel_log())
    path = directory / INVENTORY_FILE
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o644)
    with os.fdopen(fd, 'w') as stream:
        json.dump(inventory, stream, indent=2)


def drm_driver(device):
    """Resolve the DRM driver, including virtio_gpu behind virtio-pci."""
    driver_link = device / 'driver'
    driver = driver_link.resolve().name if driver_link.exists() else None
    if driver != 'virtio-pci':
        return driver
    try:
        children = [child for child in sorted(device.resolve().iterdir())
                    if re.fullmatch(r'virtio[0-9]+', child.name) and child.is_dir()]
        if len(children) == 1:
            child_driver = children[0] / 'driver'
            if child_driver.exists():
                return child_driver.resolve().name
    except OSError:
        pass
    return driver


def drm_inventory(sysfs_root=Path('/sys/class/drm')):
    """Enumerate DRM cards, connectors, and render nodes from sysfs."""
    cards = []
    renders = []
    for entry in sorted(sysfs_root.iterdir()):
        if re.fullmatch(r'card[0-9]+', entry.name):
            device = entry / 'device'
            driver = drm_driver(device)
            connectors = []
            for conn in sorted(sysfs_root.glob(entry.name + '-*')):
                connectors.append({
                    'connector': conn.name,
                    'status': read_optional(conn / 'status'),
                    'enabled': read_optional(conn / 'enabled'),
                    'dpms': read_optional(conn / 'dpms'),
                    'modes': (read_optional(conn / 'modes') or '').splitlines(),
                })
            cards.append({
                'name': entry.name,
                'dev_path': '/dev/dri/' + entry.name,
                'device_real': str(device.resolve()),
                'driver': driver,
                'boot_vga': read_optional(device / 'boot_vga'),
                'connectors': connectors,
            })
        elif re.fullmatch(r'renderD[0-9]+', entry.name):
            device = entry / 'device'
            driver = drm_driver(device)
            renders.append({
                'name': entry.name,
                'dev_path': '/dev/dri/' + entry.name,
                'device_real': str(device.resolve()),
                'driver': driver,
            })
    virtio_cards = [row for row in cards if row['driver'] == 'virtio_gpu']
    counts = f'cards={len(cards)} renders={len(renders)} virtio_cards={len(virtio_cards)}'

    def refuse(message):
        error = RuntimeError(f'{message} ({counts})')
        error.inventory = {'cards': cards, 'renders': renders, 'counts': counts}
        raise error

    if len(virtio_cards) != 1:
        refuse(f'expected one virtio_gpu DRM card, found {len(virtio_cards)}')
    virtio_card = virtio_cards[0]
    virtio_renders = [row for row in renders
                      if row['driver'] == 'virtio_gpu' and row['device_real'] == virtio_card['device_real']]
    if len(virtio_renders) != 1:
        refuse(f'expected one virtio_gpu render node, found {len(virtio_renders)}')
    return {'cards': cards, 'renders': renders,
            'virtio_card': virtio_card, 'virtio_render': virtio_renders[0]}


def held_drm_paths(pid):
    paths = set()
    for fd in Path('/proc', str(pid), 'fd').iterdir():
        try:
            target = os.readlink(fd)
        except FileNotFoundError:
            continue
        if target.startswith('/dev/dri/'):
            paths.add(target)
    return sorted(paths)


def listening_wayland_sockets(pid, runtime):
    """Wayland sockets in `runtime` that process `pid` itself listens on."""
    held = set()
    for fd in Path('/proc', str(pid), 'fd').iterdir():
        try:
            target = os.readlink(fd)
        except FileNotFoundError:
            continue
        if target.startswith('socket:['):
            held.add(target[len('socket:['):-1])
    sockets = []
    with open('/proc/net/unix') as table:
        next(table)
        for line in table:
            fields = line.split()
            if len(fields) != 8 or not int(fields[3], 16) & 0x10000 or fields[6] not in held:
                continue
            path = Path(fields[7])
            if (path.parent == runtime and stat.S_ISSOCK(path.lstat().st_mode)
                    and path.with_name(path.name + '.lock').is_file()):
                sockets.append(path)
    return sorted(sockets)


def original_alive(state, fd):
    owner = state['compositor']
    if select.select([fd], [], [], 0)[0] or not same_process(owner) or not backend(owner['pid']):
        raise RuntimeError('original installed native compositor changed/exited')


def check_owner(state):
    fd = os.pidfd_open(state['compositor']['pid'])
    try:
        original_alive(state, fd)
    finally:
        os.close(fd)


def check_proof_alive(state):
    proof = state['proof_instance']
    for role in ('compositor', 'seatd'):
        proc = proof[role]
        try:
            fd = os.pidfd_open(proc['pid'])
        except ProcessLookupError as error:
            raise RuntimeError(f'proof {role} exited, see its log') from error
        try:
            if select.select([fd], [], [], 0)[0] or not same_process(proc):
                raise RuntimeError(f'proof {role} exited or changed identity')
        finally:
            os.close(fd)
    if not backend(proof['compositor']['pid']):
        raise RuntimeError('proof compositor is not running drm backend')


def terminate_process(proc_info, *, grace=3.0):
    if not proc_info:
        return True
    pid = proc_info['pid']
    try:
        fd = os.pidfd_open(pid)
    except ProcessLookupError:
        return True
    try:
        if select.select([fd], [], [], 0)[0]:
            return True
        if not same_process(proc_info):
            return False
        signal.pidfd_send_signal(fd, signal.SIGTERM)
        if select.select([fd], [], [], grace)[0]:
            return True
        signal.pidfd_send_signal(fd, signal.SIGKILL)
        return bool(select.select([fd], [], [], 2.0)[0])
    finally:
        os.close(fd)


def cleanup_proof_processes(state):
    proof = state.get('proof_instance')
    if not proof:
        return {'compositor_reaped': True, 'seatd_reaped': True,
                'seatd_socket_present': SEATD_SOCK.exists()}
    comp_reaped = terminate_process(proof.get('compositor'))
    seatd_reaped = terminate_process(proof.get('seatd'))
    if seatd_reaped and SEATD_SOCK.exists():
        try:
            SEATD_SOCK.unlink()
        except FileNotFoundError:
            pass
    return {
        'compositor_reaped': comp_reaped,
        'seatd_reaped': seatd_reaped,
        'seatd_socket_present': SEATD_SOCK.exists(),
    }


def probe_proof_ready(directory, state):
    check_owner(state)
    check_proof_alive(state)
    proof = state['proof_instance']
    if proof.get('ready'):
        return state
    log_path = directory / 'proof-compositor.log'
    log_text = log_path.read_text(errors='replace') if log_path.is_file() else ''
    for line in log_text.splitlines():
        if 'explicit sync disabled: ' in line:
            raise RuntimeError('proof compositor disabled explicit sync: ' + line.strip())
    drm_lines = [line.strip() for line in log_text.splitlines() if 'tuna-compositor: drm: output ' in line]
    sync_lines = [line.strip() for line in log_text.splitlines()
                  if 'tuna-compositor: explicit sync (linux-drm-syncobj v1) on ' in line]
    if not drm_lines or not sync_lines:
        return state
    proof_pid = proof['compositor']['pid']
    proof_runtime = Path(proof['runtime_dir'])
    proof_sockets = listening_wayland_sockets(proof_pid, proof_runtime)
    if len(proof_sockets) != 1 or proof_sockets[0].name != PROOF_SOCKET_NAME:
        return state
    display = state['display_instance']
    if str(proof_sockets[0]) == display['socket']['path']:
        raise RuntimeError('proof compositor socket collides with display compositor socket')
    proof_held = held_drm_paths(proof_pid)
    if proof['gpu']['card'] not in proof_held or display['gpu']['card'] in proof_held:
        raise RuntimeError('proof compositor DRM fds do not match virtio-only binding')
    try:
        drm = drm_inventory()
    except RuntimeError as error:
        record_inventory_failure(directory, error)
        raise
    virtio_card = drm['virtio_card']
    if not any(conn['status'] == 'connected' and conn['enabled'] == 'enabled'
               for conn in virtio_card['connectors']):
        return state
    proof['ready'] = True
    proof['gpu']['held_drm_fds'] = proof_held
    proof['kms_state'] = virtio_card['connectors']
    proof['drm_output_log'] = drm_lines[0]
    proof['explicit_sync_log'] = sync_lines[0]
    proof['socket'] = {'path': str(proof_sockets[0]),
                       'inode': proof_sockets[0].stat().st_ino,
                       'uid': proof['compositor']['uid']}
    save(directory / 'state.json', state)
    return state


def initialize(value):
    try:
        ROOT.mkdir(mode=0o711)
    except FileExistsError:
        pass
    else:
        ROOT.chmod(0o711)
    secure_directory(ROOT, 0o711)
    directory = require_nonce(value['nonce'])
    directory.mkdir(mode=0o711)  # Never reuse an old attempt, even after failure.
    directory.chmod(0o711)
    owner = process(value['pid'])
    if (owner['start_ticks'] != value['start_ticks'] or owner['uid'] != value['uid']
            or owner['sha256'] != value['sha256'] or owner['executable'] != '/usr/bin/tuna-compositor'):
        raise RuntimeError('original installed session compositor does not match admission')
    if not backend(owner['pid']):
        raise RuntimeError('display compositor is not running drm backend')
    packages = dict(line.split(' ', 1) for line in subprocess.check_output(
        ['pacman', '-Q', 'mesa', 'libdrm', 'wayland', 'tuna-desktop', 'seatd'],
        text=True, timeout=1).splitlines())
    if set(packages) != {'mesa', 'libdrm', 'wayland', 'tuna-desktop', 'seatd'}:
        raise RuntimeError('actual installed native graphics/package facts unavailable')
    if not SEATD.is_file() or not SHELL_BIN.is_file():
        raise RuntimeError('seatd or tuna-shell-gtk missing')

    try:
        drm = drm_inventory()
    except RuntimeError as error:
        record_inventory_failure(directory, error)
        raise
    virtio_card = drm['virtio_card']
    virtio_render = drm['virtio_render']
    display_held = held_drm_paths(owner['pid'])
    if virtio_card['dev_path'] in display_held or virtio_render['dev_path'] in display_held:
        raise RuntimeError('display compositor already holds virtio GPU node')
    display_cards = [card for card in drm['cards']
                     if card['dev_path'] in display_held and card['driver'] != 'virtio_gpu']
    if len(display_cards) != 1:
        raise RuntimeError('display compositor must hold exactly one non-virtio display card')
    display_card = display_cards[0]
    display_runtime = Path('/run/user', str(owner['uid']))
    display_sockets = listening_wayland_sockets(owner['pid'], display_runtime)
    if len(display_sockets) != 1:
        raise RuntimeError('one actual display compositor Wayland socket required')
    display_instance = {
        'compositor': owner,
        'backend': 'drm',
        'gpu': {
            'card': display_card['dev_path'],
            'driver': display_card['driver'],
            'boot_vga': display_card['boot_vga'],
            'held_drm_fds': display_held,
        },
        'kms_state': display_card['connectors'],
        'socket': {
            'path': str(display_sockets[0]),
            'inode': display_sockets[0].stat().st_ino,
            'uid': owner['uid'],
        },
        'client': {
            'role': 'display-session',
            'session_uid': owner['uid'],
        },
    }

    if SEATD_SOCK.exists():
        raise RuntimeError('seatd socket already exists before launching proof seatd')
    account = pwd.getpwuid(owner['uid'])
    group_name = grp.getgrgid(account.pw_gid).gr_name
    proof_root = directory / PROOF_RUNTIME.parent
    proof_root.mkdir(mode=0o711)
    proof_root.chmod(0o711)
    proof_dirs = {}
    for sub in ('runtime', 'home', 'config', 'cache', 'data', 'state'):
        subpath = directory / PROOF_RUNTIME if sub == 'runtime' else proof_root / sub
        subpath.mkdir(mode=0o700)
        os.chown(subpath, owner['uid'], account.pw_gid)
        proof_dirs[sub] = subpath

    seatd_proc = None
    proof_comp = None
    try:
        with open(directory / 'seatd.log', 'wb') as slog:
            seatd_proc = subprocess.Popen(
                [str(SEATD), '-l', 'error', '-u', account.pw_name, '-g', group_name],
                stdin=subprocess.DEVNULL, stdout=slog, stderr=subprocess.STDOUT,
                start_new_session=True, close_fds=True)
        seatd_deadline = time.monotonic() + 5
        while not SEATD_SOCK.is_socket():
            if seatd_proc.poll() is not None:
                raise RuntimeError('proof seatd exited before creating socket')
            if time.monotonic() >= seatd_deadline:
                raise TimeoutError('proof seatd socket deadline')
            time.sleep(0.02)
        seatd_info = process(seatd_proc.pid)

        def principal():
            os.initgroups(account.pw_name, account.pw_gid)
            os.setgid(account.pw_gid)
            os.setuid(owner['uid'])

        comp_env = {
            'PATH': '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin',
            'USER': account.pw_name,
            'LOGNAME': account.pw_name,
            'HOME': str(proof_dirs['home']),
            'XDG_RUNTIME_DIR': str(proof_dirs['runtime']),
            'XDG_CONFIG_HOME': str(proof_dirs['config']),
            'XDG_CACHE_HOME': str(proof_dirs['cache']),
            'XDG_DATA_HOME': str(proof_dirs['data']),
            'XDG_STATE_HOME': str(proof_dirs['state']),
            'LIBSEAT_BACKEND': 'seatd',
            'TUNA_DRM_DEVICE': virtio_card['dev_path'],
            'TUNA_XWAYLAND': '0',
            'GSETTINGS_BACKEND': 'keyfile',
            'TUNA_INTROSPECT_FILE': str(proof_dirs['runtime'] / 'introspect.json'),
            'TUNA_COMPOSITOR_STATE': str(proof_dirs['runtime'] / 'compositor-state.json'),
        }
        if hw_cursor_flag(owner['pid']) == '1':
            comp_env['TUNA_HW_CURSOR'] = '1'
        with open(directory / 'proof-compositor.log', 'wb') as plog:
            proof_comp = subprocess.Popen(
                ['/usr/bin/tuna-compositor', '--backend', 'drm',
                 '--socket', PROOF_SOCKET_NAME, '--shell-bin', str(SHELL_BIN)],
                stdin=subprocess.DEVNULL, stdout=plog, stderr=subprocess.STDOUT,
                env=comp_env, preexec_fn=principal, start_new_session=True, close_fds=True)
        proof_info = process(proof_comp.pid)
        if proof_info['pid'] == owner['pid'] or proof_info['sha256'] != owner['sha256'] or proof_info['uid'] != owner['uid']:
            raise RuntimeError('proof compositor process identity mismatch')
    except BaseException:
        if proof_comp is not None and proof_comp.poll() is None:
            proof_comp.terminate()
            try:
                proof_comp.wait(timeout=2)
            except subprocess.TimeoutExpired:
                proof_comp.kill()
                proof_comp.wait(timeout=2)
        if seatd_proc is not None and seatd_proc.poll() is None:
            seatd_proc.terminate()
            try:
                seatd_proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                seatd_proc.kill()
                seatd_proc.wait(timeout=2)
        if SEATD_SOCK.exists():
            try:
                SEATD_SOCK.unlink()
            except FileNotFoundError:
                pass
        raise

    protocol_source = Path('/usr/share/tuna-explicit-sync/protocol-source.json').read_bytes()
    state = {
        'schema': 1,
        'nonce': value['nonce'],
        'compositor': owner,
        'backend': 'drm',
        'client_sha256': digest(CLIENT),
        'shell_sha256': digest(SHELL_BIN),
        'guest_helper_sha256': digest(__file__),
        'protocol_source': json.loads(protocol_source),
        'protocol_source_sha256': hashlib.sha256(protocol_source).hexdigest(),
        'protocol_xml_hash_list_sha256': digest('/usr/share/tuna-explicit-sync/protocol-xml.sha256'),
        'system': {'kernel_release': os.uname().release, 'machine': os.uname().machine,
                   'packages': packages},
        'display_instance': display_instance,
        'proof_instance': {
            'compositor': proof_info,
            'seatd': seatd_info,
            'backend': 'drm',
            'drm_device_env': virtio_card['dev_path'],
            'socket_name': PROOF_SOCKET_NAME,
            'runtime_dir': str(proof_dirs['runtime']),
            'shell_bin': str(SHELL_BIN),
            'gpu': {
                'card': virtio_card['dev_path'],
                'driver': virtio_card['driver'],
                'render_node': virtio_render['dev_path'],
                'render_driver': virtio_render['driver'],
            },
            'kms_state_before': virtio_card['connectors'],
            'ready': False,
        },
        'deadline': time.monotonic() + 240,
        'cases': {},
        'active': None,
        'complete': False,
    }
    check_owner(state)
    check_proof_alive(state)
    save(directory / 'state.json', state)
    try:
        return probe_proof_ready(directory, state)
    except BaseException:
        cleanup_proof_processes(state)
        raise


def update(directory, **changes):
    with locked(directory):
        state = load(directory)
        state.update(changes)
        save(directory / 'state.json', state)
        return state


def worker(directory, case, attempt, gate, ready):
    child = None
    child_fd = None
    owner_fd = None
    proof_fd = None
    result = {'attempt': attempt, 'finished': False, 'client_reaped': False}

    def interrupted(signum, frame):
        raise InterruptedError('owned native worker interrupted')

    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGINT, interrupted)
    try:
        os.write(ready, b'R')
        os.close(ready)
        if os.read(gate, 1) != b'1':
            raise RuntimeError('native worker ownership handshake failed')
        os.close(gate)
        state = load(directory)
        active = state['active']
        if active['attempt'] != attempt or active['case'] != case or not same_process(active['worker']):
            raise RuntimeError('native worker reservation changed')
        owner = state['compositor']
        proof = state['proof_instance']
        owner_fd = os.pidfd_open(owner['pid'])
        proof_fd = os.pidfd_open(proof['compositor']['pid'])
        deadline = min(state['deadline'], active['deadline'])

        def alive():
            original_alive(state, owner_fd)
            if select.select([proof_fd], [], [], 0)[0] or not same_process(proof['compositor']):
                raise RuntimeError('proof compositor exited/changed')
            if child_fd is not None and 'client' in result:
                try:
                    changed = not same_process(result['client'])
                    settle = 0
                except OSError:
                    changed = True
                    settle = 2
                if changed and not select.select([child_fd], [], [], settle)[0]:
                    raise RuntimeError('owned native client identity changed')
            if time.monotonic() >= deadline:
                raise TimeoutError('native ioctl case/aggregate deadline: ' + case)

        alive()
        uid = owner['uid']
        account = pwd.getpwuid(uid)
        proof_runtime = Path(proof['runtime_dir'])
        render_node = Path(proof['gpu']['render_node'])
        if not render_node.is_char_device():
            raise RuntimeError('virtio render node unavailable')
        client_hash = state['client_sha256']
        if digest(CLIENT) != client_hash or digest(__file__) != state['guest_helper_sha256']:
            raise RuntimeError('native helper/client bytes changed')
        env = {name: value for name, value in os.environ.items()
               if name not in {'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'WAYLAND_DEBUG', 'DISPLAY',
                               'LIBGL_ALWAYS_SOFTWARE', 'GALLIUM_DRIVER', 'LD_PRELOAD', 'LD_LIBRARY_PATH'}}
        env.update(XDG_RUNTIME_DIR=str(proof_runtime), WAYLAND_DISPLAY=proof['socket_name'],
                   HOME=account.pw_dir, USER=account.pw_name, LOGNAME=account.pw_name)

        def principal():
            os.initgroups(account.pw_name, account.pw_gid)
            os.setgid(account.pw_gid)
            os.setuid(uid)

        target = directory / case
        target.mkdir(mode=0o700)
        os.chown(target, uid, account.pw_gid)
        argv = [str(CLIENT), '--device', str(render_node), '--artifacts', str(target), '--case', case]
        rows = []
        seen_checkpoints = []
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
        with os.fdopen(os.open(target / 'stderr.log', flags, 0o600), 'wb') as error, \
                os.fdopen(os.open(target / 'events.jsonl', flags, 0o600), 'wb') as log:
            child = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=error,
                                     env=env, preexec_fn=principal, start_new_session=True, bufsize=0)
            child_fd = os.pidfd_open(child.pid)
            result['client'] = process(child.pid)
            if (result['client']['uid'] != uid or result['client']['executable'] != str(CLIENT)
                    or result['client']['sha256'] != client_hash):
                raise RuntimeError('spawned native client does not match exact installed fixture')
            update(directory, active_client=result['client'], device=str(render_node))
            remaining = b''
            while True:
                alive()
                if not select.select([child.stdout], [], [], min(0.05, deadline - time.monotonic()))[0]:
                    continue
                chunk = os.read(child.stdout.fileno(), 65536)
                if not chunk:
                    break
                log.write(chunk)
                remaining += chunk
                if len(remaining) > 1048576:
                    raise RuntimeError('oversized native client event')
                while b'\n' in remaining:
                    line, remaining = remaining.split(b'\n', 1)
                    row = json.loads(line)
                    if row.get('event') == 'wayland-peer':
                        if row.get('pid') == owner['pid']:
                            raise RuntimeError('syncobj client connected to display compositor instead of proof compositor')
                        if row.get('pid') != proof['compositor']['pid'] or row.get('uid') != uid:
                            raise RuntimeError('native consumer connected to unexpected compositor principal')
                        result['wayland_peer'] = row
                    if row.get('event') == 'device':
                        if (row.get('path') != str(render_node) or row.get('driver') != 'virtio_gpu'
                                or row.get('timeline') is not True or row.get('eventfd') is not True):
                            raise RuntimeError('actual native device differs from the named virtio profile')
                        result['device'] = row
                    if row.get('event') == 'graphics':
                        if (any(type(row.get(key)) is not str or not row[key] for key in
                                ('egl_vendor', 'egl_version', 'gl_vendor', 'gl_renderer',
                                 'gl_version', 'client_compiler'))
                                or 'virgl' not in row['gl_renderer'].lower()):
                            raise RuntimeError('named native virgl profile requires actual virgl rendering')
                        result['graphics'] = row
                    if row.get('event') == 'checkpoint':
                        seen_checkpoints.append(row.get('name'))
                    rows.append(row)
            if remaining:
                raise RuntimeError('truncated actual native client event')
            alive()
            code = child.wait(timeout=min(5, max(0, deadline - time.monotonic())))
            result.update(exit_code=code, event_count=len(rows))
            if not select.select([child_fd], [], [], 0)[0]:
                raise RuntimeError('exact native client departure unobserved')
            result['client_reaped'] = True
            alive()
            ordering_ok = True
            if case == 'ordering':
                presented = [row for row in rows if row.get('event') == 'presented']
                releases = [row for row in rows if row.get('event') == 'release']
                ordering_ok = (tuple(seen_checkpoints) == CHECKPOINTS
                               and len(presented) == 3 and len(releases) == 3)
            sync_pass = (any(row == {'event': 'case-pass', 'case': case} for row in rows)
                         and 'device' in result and 'graphics' in result
                         and 'wayland_peer' in result and ordering_ok)
            if code != 0 or not sync_pass:
                raise RuntimeError('actual native timeline/dmabuf case failed: ' + case)
    except BaseException as error:
        result['failure'] = type(error).__name__ + ': ' + str(error)
    finally:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        try:
            if child is not None:
                if child.poll() is None:
                    if child_fd is None:
                        child_fd = os.pidfd_open(child.pid)
                    signal.pidfd_send_signal(child_fd, signal.SIGTERM)
                    try:
                        child.wait(timeout=2)
                    except subprocess.TimeoutExpired:
                        signal.pidfd_send_signal(child_fd, signal.SIGKILL)
                        child.wait(timeout=2)
                result['client_reaped'] = True
                result['exit_code'] = child.returncode
                if child_fd is not None and not select.select([child_fd], [], [], 0)[0]:
                    raise RuntimeError('owned client departure not proved')
            else:
                result['client_reaped'] = True
        except BaseException as error:
            result['cleanup_failure'] = type(error).__name__ + ': ' + str(error)
        finally:
            if child_fd is not None:
                os.close(child_fd)
            if owner_fd is not None:
                os.close(owner_fd)
            if proof_fd is not None:
                os.close(proof_fd)
        result['finished'] = True
        with locked(directory):
            state = load(directory)
            state['cases'][case] = result
            state['active_client'] = None
            save(directory / 'state.json', state)


def start(directory, state, case):
    if not state['proof_instance'].get('ready'):
        raise RuntimeError('proof compositor is not ready')
    if (state['active'] is not None or state.get('failure') or case in state['cases']
            or len(state['cases']) >= len(CASES) or case != CASES[len(state['cases'])]
            or time.monotonic() >= state['deadline']):
        raise RuntimeError('native cases must start once, serially, within aggregate deadline')
    attempt = os.urandom(16).hex()
    state['cases'][case] = {'attempt': attempt, 'finished': False, 'client_reaped': False}
    state['active'] = {'case': case, 'attempt': attempt, 'deadline': min(state['deadline'], time.monotonic() + 45)}
    save(directory / 'state.json', state)
    descriptors = []
    try:
        read_fd, write_fd = os.pipe()
        descriptors.extend((read_fd, write_fd))
        ready_read, ready_write = os.pipe()
        descriptors.extend((ready_read, ready_write))
        pid = os.fork()
    except BaseException as error:
        for fd in descriptors:
            os.close(fd)
        state['cases'][case].update(finished=True, client_reaped=True, worker_departed=True,
                                    failure=type(error).__name__ + ': ' + str(error))
        state['active'] = None
        state['failure'] = 'native worker could not be started'
        save(directory / 'state.json', state)
        raise
    if pid == 0:
        os.close(write_fd)
        os.close(ready_read)
        os.setsid()
        null = os.open('/dev/null', os.O_RDWR)
        for fd in (0, 1, 2):
            os.dup2(null, fd)
        os.close(null)
        for name in os.listdir('/proc/self/fd'):
            fd = int(name)
            if fd > 2 and fd not in (read_fd, ready_write):
                try:
                    os.close(fd)
                except OSError:
                    pass
        try:
            worker(directory, case, attempt, read_fd, ready_write)
        finally:
            os._exit(0)
    os.close(read_fd)
    os.close(ready_write)
    try:
        state['active']['worker'] = process(pid)
        save(directory / 'state.json', state)
        if not select.select([ready_read], [], [], 1)[0] or os.read(ready_read, 1) != b'R':
            raise RuntimeError('native worker readiness not observed')
        os.write(write_fd, b'1')
    except BaseException as error:
        fd = os.pidfd_open(pid)
        try:
            signal.pidfd_send_signal(fd, signal.SIGKILL)
            os.waitpid(pid, 0)
        finally:
            os.close(fd)
        state['cases'][case].update(finished=True, client_reaped=True, worker_departed=True,
                                    failure=type(error).__name__ + ': ' + str(error))
        state['active'] = None
        state['failure'] = 'native worker ownership handshake failed'
        save(directory / 'state.json', state)
        raise
    finally:
        os.close(write_fd)
        os.close(ready_read)
    return state


def retire(directory, state, cancel):
    active = state['active']
    active_error = None
    if active is not None:
        owner = active['worker']
        fd = None
        try:
            try:
                fd = os.pidfd_open(owner['pid'])
            except ProcessLookupError:
                pass
            if fd is not None and not select.select([fd], [], [], 0)[0]:
                if not same_process(owner):
                    raise RuntimeError('owned native worker identity changed')
                if cancel:
                    signal.pidfd_send_signal(fd, signal.SIGTERM)
                elif not state['cases'][active['case']].get('finished'):
                    raise RuntimeError('native worker has not finished')
                if not select.select([fd], [], [], 5)[0]:
                    raise RuntimeError('owned native worker departure unconfirmed')
        except BaseException as error:
            if not cancel:
                raise
            active_error = error
        finally:
            if fd is not None:
                os.close(fd)
        if active_error is None:
            with locked(directory):
                state = load(directory)
                row = state['cases'][active['case']]
                if not row.get('finished') or not row.get('client_reaped') or row.get('cleanup_failure'):
                    if cancel:
                        active_error = RuntimeError('owned native client reap proof absent')
                    else:
                        raise RuntimeError('owned native client reap proof absent')
                else:
                    row['worker_departed'] = True
                    state['active'] = None
                    if cancel or row.get('failure') or row.get('exit_code') != 0:
                        state['failure'] = row.get('failure', 'native case cancelled or failed')
                    save(directory / 'state.json', state)
    if cancel:
        proof_cleanup = cleanup_proof_processes(state)
        with locked(directory):
            state = load(directory)
            state['proof_instance_cleanup'] = proof_cleanup
            if active_error is not None and not state.get('failure'):
                state['failure'] = type(active_error).__name__ + ': ' + str(active_error)
            save(directory / 'state.json', state)
        if active_error is not None:
            raise active_error
        return state
    with locked(directory):
        state = load(directory)
        if len(state['cases']) == len(CASES) and not state.get('failure'):
            check_owner(state)
            check_proof_alive(state)
            if process(state['compositor']['pid']) != state['compositor']:
                raise RuntimeError('original installed compositor bytes changed')
            state['complete'] = True
        save(directory / 'state.json', state)
        return state


def artifact(directory, value):
    # The client owns its artifact directory. Neither it nor a symlink may turn
    # this root read into an arbitrary path/file read.
    if value['case'] == '_proof':
        fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    else:
        try:
            fd = os.open(directory / value['case'], os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        except FileNotFoundError:
            return {'missing': True}
    try:
        try:
            file_fd = os.open(value['name'], os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fd)
        except FileNotFoundError:
            return {'missing': True}
        with os.fdopen(file_fd, 'rb') as stream:
            info = os.fstat(stream.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_size > 1048576 or info.st_nlink != 1:
                raise RuntimeError('owned native artifact exceeds bound or is not a single regular file')
            stream.seek(value['offset'])
            return {'data': base64.b64encode(stream.read(32768)).decode(), 'size': info.st_size}
    finally:
        os.close(fd)


def dispatch(action, value):
    if action == 'init':
        return initialize(value)
    directory = require_nonce(value['nonce'])
    with locked(directory):
        if not (directory / 'state.json').exists():
            if action == 'file' and value['case'] == '_proof' and value['name'] == INVENTORY_FILE:
                return artifact(directory, value)
            raise RuntimeError('initialize did not complete')
        state = load(directory)
        if action not in {'cleanup', 'file'}:
            check_owner(state)
        if action == 'state':
            if not state['proof_instance'].get('ready'):
                return probe_proof_ready(directory, state)
            check_proof_alive(state)
            return state
        if action == 'hw-cursor':
            check_proof_alive(state)
            return hw_cursor(directory, state)
        if action == 'start':
            check_proof_alive(state)
            return start(directory, state, value['case'])
        if action == 'file':
            if state['active'] is not None:
                raise RuntimeError('native artifacts require worker retirement')
            return artifact(directory, value)
    return retire(directory, state, action == 'cleanup')


def hw_cursor_flag(pid):
    environment = dict(part.split(b'=', 1) for part in Path('/proc', str(pid), 'environ').read_bytes().split(b'\0') if b'=' in part)
    return environment.get(b'TUNA_HW_CURSOR', b'').decode(errors='replace') or None


def hw_cursor_threads(pid):
    threads = set()
    for comm in Path('/proc', str(pid), 'task').glob('*/comm'):
        try:
            threads.add(comm.read_text().strip())
        except OSError:
            pass  # The thread ended while being read.
    return sorted(threads)


def hw_cursor_lines(text):
    return '\n'.join([line[:400] for line in text.splitlines() if ': cursor plane ' in line][-50:])


def hw_cursor(directory, state):
    """TUNA_HW_CURSOR=1 (#1931, ADR 0015): for each compositor, the flag as it
    holds it and, only then, its thread names and its lines about the cursor
    plane, for scripts/lib/drm_hw_cursor.py to judge. The display compositor's
    lines come from the boot journal, the proof compositor's from its log."""
    result = {}
    for role, pid in (('display', state['compositor']['pid']), ('proof', state['proof_instance']['compositor']['pid'])):
        flag = hw_cursor_flag(pid)
        if flag != '1':
            result[role] = {'flag': flag}
            continue
        if role == 'display':
            journal = subprocess.run(['journalctl', '--boot', '--no-pager', '--output=cat', '--grep', 'cursor plane '],
                                     capture_output=True, text=True, errors='replace', timeout=10)
            # --grep exits 1 when nothing matches: the healthy boot.
            if journal.returncode not in (0, 1):
                raise RuntimeError('journalctl failed: ' + journal.stderr[-200:])
            text = journal.stdout
        else:
            text = (directory / 'proof-compositor.log').read_text(errors='replace')
        result[role] = {'flag': flag, 'pid': pid, 'threads': hw_cursor_threads(pid), 'log': hw_cursor_lines(text)}
    return result


def failure_record(error):
    """Fixed type, this helper's own (function, line) frames and a bounded
    printable-ASCII message (at most 200 characters, anything else '?'); never
    argv, subprocess output or locals."""
    oserrors = {'OSError', 'FileNotFoundError', 'PermissionError', 'ProcessLookupError'}
    types = oserrors | {'RuntimeError', 'ValueError', 'TypeError', 'KeyError', 'IndexError',
                        'AttributeError', 'StopIteration', 'JSONDecodeError', 'UnicodeDecodeError',
                        'CalledProcessError', 'TimeoutExpired'}
    kind = type(error).__name__
    result = {'stage': 'unstaged', 'exception_type': kind if kind in types else 'OtherError',
              'code': 'observation-exception'}
    result['message'] = ''.join(c if ' ' <= c <= '~' else '?' for c in str(error))[:200]
    number = getattr(error, 'errno', None)
    if kind in oserrors and type(number) is int and 0 <= number <= 4095:
        result['errno'] = number
    returncode = getattr(error, 'returncode', None)
    if kind == 'CalledProcessError' and type(returncode) is int and -255 <= returncode <= 255:
        result['returncode'] = returncode
    source = failure_record.__code__.co_filename
    result['frames'] = [[frame.name, frame.lineno]
                        for frame in traceback.extract_tb(error.__traceback__)
                        if frame.filename == source and type(frame.lineno) is int
                        and 0 < frame.lineno <= 1000000 and len(frame.name) <= 64
                        and frame.name.isascii() and frame.name.isidentifier()][-16:]
    return result


def main():
    try:
        if os.geteuid() != 0:
            raise RuntimeError('CI guest-agent root principal required')
        if len(sys.argv) != 3:
            raise ValueError('one fixed operation and one bounded JSON argument required')
        action, raw = sys.argv[1:]
        print(json.dumps(dispatch(action, request(action, raw))))
    except Exception as error:
        # One bounded record on stdout for the host's failure diagnostics.
        print(json.dumps({'explicit_sync_error': failure_record(error)}))
        raise SystemExit(1) from None


if __name__ == '__main__':
    main()
