"""Native P-SY-09 on the dual-GPU admitted VM, using finite root actions.

Std VGA carries the display compositor and lane QMP surface; virtio-gpu-gl-pci
is a render-only second GPU. After lifecycle admission of the display instance,
the guest helper launches a second shipped tuna-compositor bound to the virtio
node via TUNA_DRM_DEVICE and a private seatd, lets it modeset unwatched, and
runs every explicit-sync/dmabuf consumer case against its Wayland socket.
Source/socket checks do not qualify physical hardware or a signed release.
"""
import base64
import hashlib
import json
from pathlib import Path
import re
import secrets
import time
import tomllib

import drm_hw_cursor  # scripts/lib, on the router's sys.path

GPU_PROFILE = 'std-vga-plus-virtio-gl-render-v4'
CASES = ('ordering', 'destroy', 'unmap', 'disconnect', 'surface-exists', 'invalid-timeline',
         'no-surface', 'unsupported-buffer', 'no-buffer', 'no-acquire', 'no-release', 'conflicting-points',
         'failed-dmabuf', 'invalid-dmabuf', 'invalid-dmabuf-destroy-params', 'destroy-sync-shm',
         'legacy-v3', 'mixed-modifiers-v3', 'mixed-modifiers-v5')
# The guest's journal read (timeout in tuna-explicit-sync-guest) plus the
# agent's retirement grace has to fit, or a slow journal poisons the transport.
HW_CURSOR_BUDGET = 30
CHECKPOINTS = ('red-presented', 'green-blocked', 'green-presented', 'blue-presented')
ARTIFACTS = ('events.jsonl', 'stderr.log', 'default-format-table.bin', 'surface-format-table.bin',
             'producer-red.ppm', 'producer-green.ppm', 'producer-blue.ppm', 'producer-legacy-v3-red.ppm')
PRODUCER_PPMS = {
    ('ordering', 'producer-red.ppm'): (240, 16, 16),
    ('ordering', 'producer-green.ppm'): (16, 240, 16),
    ('ordering', 'producer-blue.ppm'): (16, 16, 240),
    ('legacy-v3', 'producer-legacy-v3-red.ppm'): (240, 16, 16),
}
NATIVE_MEMBERS = {
    'client_sha256': '/usr/libexec/tuna-explicit-sync-client',
    'protocol_xml_hash_list_sha256': '/usr/share/tuna-explicit-sync/protocol-xml.sha256',
    'protocol_source_sha256': '/usr/share/tuna-explicit-sync/protocol-source.json',
}


def verify_native_payload(image, state=None):
    """Bind guest facts to fixed outputs independently admitted from the build."""
    members = image.get('member_sha256')
    if type(members) is not dict:
        raise RuntimeError('native admission lacks original build member hashes')
    for key, path in NATIVE_MEMBERS.items():
        expected = members.get(path)
        if type(expected) is not str or re.fullmatch('[0-9a-f]{64}', expected) is None:
            raise RuntimeError('native admission lacks original build hash: ' + path)
        if state is not None and state.get(key) != expected:
            raise RuntimeError('native guest artifact differs from admitted original build: ' + path)


def verify_producer_ppm(path, expected_rgb):
    raw = path.read_bytes()
    header = b'P6\n64 64\n255\n'
    if not raw.startswith(header) or len(raw) != len(header) + 64 * 64 * 3:
        raise RuntimeError('unexpected native producer PPM format: ' + path.name)
    pixels = memoryview(raw)[len(header):]
    for offset in range(0, len(pixels), 3):
        if any(abs(pixels[offset + channel] - expected_rgb[channel]) > 4 for channel in range(3)):
            raise RuntimeError('native producer PPM pixel mismatch: ' + path.name)


def gpu_devices(width, height):
    # Must match the lane's explicit-sync boot devices exactly; the receipt
    # profile names this configuration.
    return ['-device', 'pcie-root-port,id=tuna-gpu-port,chassis=1,slot=1',
            '-device', 'virtio-gpu-gl-pci,bus=tuna-gpu-port,'
                       f'xres={width},yres={height}']


def run(qmp, agent_factory, out, image, inventory, vm):
    del qmp  # Dual topology: QMP reads std VGA for lifecycle gates; virtio scanouts flow unwatched.
    if (not isinstance(image, dict) or image.get('schema') != 1
            or re.fullmatch('[0-9a-f]{40}', image.get('commit', '')) is None
            or re.fullmatch('sha256:[0-9a-f]{64}', image.get('image_id', '')) is None
            or re.fullmatch('[0-9a-f]{64}', image.get('package_sha256', '')) is None):
        raise RuntimeError('explicit sync requires original same-run installed image/package admission')
    expected = image.get('member_sha256', {}).get('/usr/bin/tuna-compositor', '')
    expected_shell = image.get('member_sha256', {}).get('/usr/bin/tuna-shell-gtk', '')
    if re.fullmatch('[0-9a-f]{64}', expected) is None or re.fullmatch('[0-9a-f]{64}', expected_shell) is None:
        raise RuntimeError('admission lacks installed compositor/shell hash')
    verify_native_payload(image)
    owners = [row for row in inventory['processes'] if row['executable'] == 'tuna-compositor'
              and row['uid'] == inventory['session_uid'] and row['uid'] != 0]
    if len(owners) != 1:
        raise RuntimeError('one admitted native session compositor required')
    owner = owners[0]
    root = Path(__file__).resolve().parents[2]
    lock_bytes = (root / 'Cargo.lock').read_bytes()
    locked = [row for row in tomllib.loads(lock_bytes.decode())['package'] if row['name'] == 'wayland-protocols']
    if len(locked) != 1:
        raise RuntimeError('one exact locked protocol source required')
    helper_hash = hashlib.sha256(Path(__file__).with_name('tuna-explicit-sync-guest.py').read_bytes()).hexdigest()
    destination = Path(out) / 'explicit-sync'
    destination.mkdir(mode=0o700, exist_ok=False)
    nonce = secrets.token_hex(16)
    receipt = {
        'schema': 1,
        'scope': 'native emulated virtio/virgl DRM ioctl timelines and dmabuf on a second compositor bound via TUNA_DRM_DEVICE; scanouts unwatched',
        'gpu_profile': GPU_PROFILE,
        'nonce': nonce,
        'image_admission': image,
        'session_owner': owner,
        'display_instance': None,
        'proof_instance': None,
        'cases': {},
        'complete': False,
        'physical_gpu_qualified': False,
        'installed_signed_release_qualified': False,
    }
    latest = {}
    attempted = False
    transport_safe = True
    deadline = time.monotonic() + 240

    def alive():
        if vm.poll() is not None:
            raise RuntimeError('original owned native VM exited')

    def invoke(operation, *, bounded=True, timeout=7, **arguments):
        nonlocal transport_safe
        alive()
        end = time.monotonic() + timeout
        if bounded:
            end = min(end, deadline)
        if end <= time.monotonic():
            raise TimeoutError('native explicit-sync VM stage deadline')
        agent = agent_factory(deadline=end)
        try:
            remaining = end - time.monotonic()
            if remaining <= 0:
                raise TimeoutError('finite native action acquisition deadline')
            value = agent.run('explicit-sync', operation, json.dumps(dict(nonce=nonce, **arguments)),
                              timeout=remaining)
            alive()
            if time.monotonic() > end or type(value) is not dict:
                raise RuntimeError('invalid or late finite native action response')
            return value
        except BaseException:
            if agent.guest_exec_state != 'none':
                transport_safe = False
            raise
        finally:
            agent.close()

    def verify_instances(state):
        display = state.get('display_instance')
        proof = state.get('proof_instance')
        if type(display) is not dict or type(proof) is not dict:
            raise RuntimeError('receipt lacks disambiguated display and proof compositor instances')
        d_comp = display.get('compositor', {})
        p_comp = proof.get('compositor', {})
        if (d_comp.get('pid') != owner['pid'] or d_comp.get('start_ticks') != owner['start_ticks']
                or d_comp.get('uid') != owner['uid'] or d_comp.get('sha256') != expected
                or d_comp.get('executable') != '/usr/bin/tuna-compositor' or display.get('backend') != 'drm'):
            raise RuntimeError('display compositor differs from admitted session owner')
        if (p_comp.get('uid') != owner['uid'] or p_comp.get('sha256') != expected
                or p_comp.get('executable') != '/usr/bin/tuna-compositor' or proof.get('backend') != 'drm'
                or type(p_comp.get('pid')) is not int or p_comp['pid'] == d_comp['pid']):
            raise RuntimeError('proof compositor must be a distinct shipped DRM instance')
        d_gpu = display.get('gpu', {})
        p_gpu = proof.get('gpu', {})
        if (not d_gpu.get('card') or not p_gpu.get('card') or d_gpu['card'] == p_gpu['card']
                or d_gpu.get('driver') == 'virtio_gpu' or p_gpu.get('driver') != 'virtio_gpu'
                or p_gpu.get('render_driver') != 'virtio_gpu'
                or not str(p_gpu.get('render_node', '')).startswith('/dev/dri/renderD')):
            raise RuntimeError('display and proof compositors did not bind distinct bochs/virtio GPUs')
        d_held = set(d_gpu.get('held_drm_fds', ()))
        if p_gpu['card'] in d_held or p_gpu['render_node'] in d_held:
            raise RuntimeError('display compositor unexpectedly holds virtio GPU node')
        if proof.get('ready'):
            p_held = set(p_gpu.get('held_drm_fds', ()))
            if p_gpu['card'] not in p_held or d_gpu['card'] in p_held:
                raise RuntimeError('proof compositor DRM descriptors do not match virtio-only binding')
            if not any(conn.get('status') == 'connected' and conn.get('enabled') == 'enabled'
                       for conn in proof.get('kms_state', ())):
                raise RuntimeError('proof compositor has no enabled connected virtio KMS output')
            d_sock = display.get('socket', {}).get('path', '')
            p_sock = proof.get('socket', {}).get('path', '')
            if not d_sock or not p_sock or d_sock == p_sock:
                raise RuntimeError('display and proof compositors must listen on distinct Wayland sockets')
            if 'tuna-compositor: explicit sync (linux-drm-syncobj v1) on ' not in proof.get('explicit_sync_log', ''):
                raise RuntimeError('proof compositor did not advertise explicit sync')
            if 'tuna-compositor: drm: output ' not in proof.get('drm_output_log', ''):
                raise RuntimeError('proof compositor did not log lit DRM output')
        receipt['display_instance'] = display
        receipt['proof_instance'] = proof

    def facts(state):
        current = state['compositor']
        if (current['pid'] != owner['pid'] or current['start_ticks'] != owner['start_ticks']
                or current['uid'] != owner['uid'] or current['sha256'] != expected
                or current['executable'] != '/usr/bin/tuna-compositor' or state['backend'] != 'drm'):
            raise RuntimeError('running native compositor differs from admitted original owner')
        verify_instances(state)
        source = state['protocol_source']
        package = locked[0]
        if (source['cargo_lock_sha256'] != hashlib.sha256(lock_bytes).hexdigest()
                or source['package'] != package['name'] or source['version'] != package['version']
                or source['registry_package_sha256'] != package['checksum']
                or source['verified_registry_archive_sha256'] != package['checksum']):
            raise RuntimeError('native helper XML differs from exact archive-verified locked dependency')
        if state['guest_helper_sha256'] != helper_hash:
            raise RuntimeError('installed proof helper differs from exact source')
        if state.get('shell_sha256') != expected_shell:
            raise RuntimeError('installed tuna-shell-gtk differs from admitted image')
        verify_native_payload(image, state)
        system = state['system']
        if (not system['kernel_release'] or not system['machine']
                or set(system['packages']) != {'mesa', 'libdrm', 'wayland', 'tuna-desktop', 'seatd'}
                or any(type(value) is not str or not value for value in system['packages'].values())):
            raise RuntimeError('actual guest kernel/Mesa/native package identities missing')
        proof_pid = state['proof_instance']['compositor']['pid']
        for case, row in state['cases'].items():
            if case in CASES and row.get('finished') and not row.get('failure'):
                if (row.get('device', {}).get('driver') != 'virtio_gpu'
                        or 'virgl' not in row.get('graphics', {}).get('gl_renderer', '').lower()):
                    raise RuntimeError('native case did not use the actual named virtio/virgl device')
                if row.get('wayland_peer', {}).get('pid') != proof_pid:
                    raise RuntimeError('native case Wayland peer was not the proof compositor')

    def fetch_file(case, name, dest_path):
        offset = 0
        size = None
        with dest_path.open('wb') as stream:
            while True:
                part = invoke('file', bounded=False, case=case, name=name, offset=offset)
                if part.get('missing'):
                    if offset:
                        raise RuntimeError('owned native artifact disappeared')
                    return False
                data = base64.b64decode(part['data'], validate=True)
                if (type(part['size']) is not int or not 0 <= part['size'] <= 1048576
                        or len(data) > 32768 or offset + len(data) > part['size']
                        or (size is not None and size != part['size'])):
                    raise RuntimeError('owned native artifact changed or exceeds bound')
                size = part['size']
                stream.write(data)
                offset += len(data)
                if offset == size:
                    break
                if not data:
                    raise RuntimeError('truncated real native artifact')
        return True

    def fetch_artifacts():
        if latest.get('proof_instance'):
            for name in ('proof-compositor.log', 'seatd.log'):
                path = destination / name
                if not fetch_file('_proof', name, path):
                    path.unlink(missing_ok=True)
        proof_pid = receipt['proof_instance']['compositor']['pid'] if receipt.get('proof_instance') else None
        for case in CASES:
            if case not in latest.get('cases', {}):
                continue
            target = destination / case
            target.mkdir(mode=0o700)
            for name in ARTIFACTS:
                file_path = target / name
                found = fetch_file(case, name, file_path)
                if not found:
                    file_path.unlink(missing_ok=True)
                    required = (name in {'events.jsonl', 'stderr.log'}
                                or (case == 'ordering' and name in
                                    {'producer-red.ppm', 'producer-green.ppm', 'producer-blue.ppm'})
                                or (case == 'legacy-v3' and name == 'producer-legacy-v3-red.ppm'))
                    if receipt.get('behavior_complete') and required:
                        raise RuntimeError('completed native case lacks artifact: ' + case + '/' + name)
                    continue
                if receipt.get('behavior_complete') and (case, name) in PRODUCER_PPMS:
                    verify_producer_ppm(file_path, PRODUCER_PPMS[(case, name)])
            if receipt.get('behavior_complete'):
                rows = [json.loads(line) for line in (target / 'events.jsonl').read_text().splitlines() if line]
                peers = [row for row in rows if row.get('event') == 'wayland-peer']
                if len(peers) != 1 or peers[0].get('pid') != proof_pid:
                    raise RuntimeError('fetched events.jsonl lacks proof compositor peer: ' + case)
                if case == 'ordering':
                    checkpoints = tuple(row.get('name') for row in rows if row.get('event') == 'checkpoint')
                    presented = [row for row in rows if row.get('event') == 'presented']
                    releases = [row for row in rows if row.get('event') == 'release']
                    if checkpoints != CHECKPOINTS or len(presented) != 3 or len(releases) != 3:
                        raise RuntimeError('fetched ordering events incomplete')
                receipt['cases'][case] = {
                    'client': latest['cases'][case].get('client'),
                    'wayland_peer': peers[0],
                    'device': latest['cases'][case].get('device'),
                    'graphics': latest['cases'][case].get('graphics'),
                }

    initialized = False
    try:
        attempted = True
        latest = invoke('init', pid=owner['pid'], start_ticks=owner['start_ticks'], uid=owner['uid'], sha256=expected)
        initialized = True
        facts(latest)
        ready_deadline = min(deadline, time.monotonic() + 30)
        while not latest['proof_instance'].get('ready'):
            if time.monotonic() >= ready_deadline:
                raise TimeoutError('proof compositor modeset/syncobj readiness deadline')
            time.sleep(0.05)
            latest = invoke('state')
            facts(latest)
        for case in CASES:
            latest = invoke('start', case=case)
            facts(latest)
            active = latest['active']
            if active['case'] != case or re.fullmatch('[0-9a-f]{32}', active['attempt']) is None:
                raise RuntimeError('native case start lacks exact owned attempt')
            case_deadline = min(deadline, time.monotonic() + 45)
            while time.monotonic() < case_deadline:
                latest = invoke('state')
                facts(latest)
                if latest['active'] != active:
                    raise RuntimeError('native case worker ownership changed')
                if latest['cases'][case].get('finished'):
                    latest = invoke('finish')
                    facts(latest)
                    row = latest['cases'][case]
                    if (latest.get('failure') or row.get('failure') or row.get('cleanup_failure')
                            or row.get('exit_code') != 0 or not row.get('worker_departed')
                            or not row.get('client_reaped')):
                        raise RuntimeError('actual native case failed: ' + str(row))
                    break
                time.sleep(0.01)
            else:
                raise TimeoutError('native explicit-sync case deadline: ' + case)
        if not latest.get('complete') or set(latest['cases']) != set(CASES):
            raise RuntimeError('actual native timeline/dmabuf acceptance incomplete')
        # Without the flag the guest answers with it alone and nothing is checked.
        # The display compositor runs on std VGA (bochs-drm), which has no
        # cursor plane: its refused plane call is the fallback working, so only
        # the virtio-gpu proof compositor must log none.
        sample = invoke('hw-cursor', bounded=False, timeout=HW_CURSOR_BUDGET)
        display = drm_hw_cursor.guest_receipt(sample['display'], 'native-explicit-sync-display', refusals_expected=True)
        proof = drm_hw_cursor.guest_receipt(sample['proof'], 'native-explicit-sync-proof')
        if display is not None or proof is not None:
            found = [] if display is None else list(display['problems'])
            found += [] if proof is None else ['proof compositor: ' + problem for problem in proof['problems']]
            if display is not None and proof is None:
                found.append('proof compositor did not inherit the flag')
            (destination / 'hw-cursor.json').write_text(json.dumps({'display': display, 'proof': proof}, indent=2) + '\n')
            if found:
                raise RuntimeError('TUNA_HW_CURSOR=1 did not reach the compositor: ' + '; '.join(found))
        receipt['behavior_complete'] = True
    except BaseException as error:
        receipt['failure'] = type(error).__name__ + ': ' + str(error)
        raise
    finally:
        try:
            if attempted:
                receipt['guest'] = latest
                if not transport_safe:
                    raise RuntimeError('finite root action departure unconfirmed; VM must retire without new QGA stream')
                if not initialized:
                    # Init failed: keep the DRM evidence the helper left behind
                    # so the failure names its counts and virgl state.
                    inventory_path = destination / 'explicit-sync-drm-inventory.json'
                    try:
                        fetch_file('_proof', 'explicit-sync-drm-inventory.json', inventory_path)
                    except (OSError, RuntimeError, ValueError, TimeoutError, KeyError, TypeError):
                        inventory_path.unlink(missing_ok=True)
                cleanup_deadline = time.monotonic() + 25
                while True:
                    try:
                        latest = invoke('cleanup', bounded=False)
                    except RuntimeError as cleanup_error:
                        if not initialized and 'initialize did not complete' in str(cleanup_error):
                            latest = None  # nothing was created; the init failure stands
                            break
                        raise
                    if latest['active'] is None:
                        break
                    if time.monotonic() >= cleanup_deadline:
                        raise RuntimeError('native worker retirement unconfirmed; VM must retire')
                    time.sleep(0.02)
            if attempted and latest is not None:
                receipt['guest'] = latest
                proof_cleanup = latest.get('proof_instance_cleanup', {})
                receipt['proof_instance_cleanup'] = proof_cleanup
                fetch_artifacts()
                if any(not row.get('worker_departed') or not row.get('client_reaped') or row.get('cleanup_failure')
                       for row in latest.get('cases', {}).values()):
                    raise RuntimeError('native worker/client cleanup incomplete')
                if not proof_cleanup.get('compositor_reaped') or not proof_cleanup.get('seatd_reaped'):
                    raise RuntimeError('proof compositor/seatd cleanup incomplete')
            receipt['complete'] = bool(receipt.get('behavior_complete')) and 'failure' not in receipt
        except BaseException as error:
            receipt['complete'] = False
            receipt['cleanup_failure'] = type(error).__name__ + ': ' + str(error)
            raise
        finally:
            (destination / 'receipt.json').write_text(json.dumps(receipt, indent=2) + '\n')
