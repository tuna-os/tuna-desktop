"""Corral's QEMU backend for the installed session-restore journey (#1632).

`QemuVM` is one VM this run builds, boots, drives and deletes on the local
host. It has its own identity: the VM directory's inode, the process the
kernel names behind the VM's private QMP socket, and the name QMP reports. It
holds no Kubernetes identity; `corral_identity.Identity` stays KubeVirt's.

Checked against the pinned Corral source: `create`, `start`, `wait`, `info`,
`qmp`, `screenshot`, `console` and `delete` work on this backend. `corral ssh`
refuses a VM without a Tailscale address, so guest commands use plain ssh to
the loopback port Corral forwards. Corral gives an amd64 VM no absolute
pointer, so one is added to the launch command it recorded.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time
from urllib.parse import urlsplit

import vm_firstboot_diagnosis as firstboot
from vm_release import need

# The signed release, not the rolling `binaries` build the diagnosis pins:
# that asset is replaced on every Corral push, so its pin stops resolving.
CORRAL_TAG = 'v0.9.0'
CORRAL_SOURCE = '488f2b6b255a8c86a093353db817396944788462'
CORRAL_SHA256 = '41914f412f026488ca008d4cc04bf9500e3e858933ddd771bb63d5fa5d02bde4'
CORRAL_IDENTITY = f'https://github.com/tuna-os/corral/.github/workflows/release.yml@refs/tags/{CORRAL_TAG}'
CORRAL_URL = f'https://github.com/tuna-os/corral/releases/download/{CORRAL_TAG}/corral-linux-amd64'
DISK_HELPER = Path(__file__).with_name('corral_qemu_disk.go')
POINTER = ['-device', 'qemu-xhci', '-device', 'usb-tablet']
LOGS = ('serial.log', 'qemu.log', 'command.json')


def validate_args(args):
    """Return an error string if the command line does not fit its `--backend`."""
    if args.backend == 'kubevirt':
        if not args.node:
            return '--backend kubevirt requires --node'
        if args.corral_source:
            return '--corral-source is for --backend qemu only'
        return None
    if args.node:
        return '--node names a KubeVirt node; --backend qemu runs on this host'
    if not args.session_restore:
        return '--backend qemu supports only the --session-restore journey'
    if args.keep:
        return '--backend qemu always deletes its VM: the SSH key that reaches it is thrown away'
    if not args.corral_source:
        return '--backend qemu requires --corral-source, a checkout of the pinned Corral release'
    if not re.fullmatch(r'ghcr\.io/tuna-os/marlin@sha256:[0-9a-f]{64}', args.image):
        return '--backend qemu installs ghcr.io/tuna-os/marlin@sha256:... only'
    if not re.fullmatch(r'[1-9]\d*Gi?', args.disk) or not re.fullmatch(r'[1-9]\d*G', args.mem):
        return '--backend qemu takes --disk like 40Gi and --mem like 6G'
    return None


class QemuVM:
    def __init__(self, command, name, image, out, corral_source, persist=lambda state: None):
        self.command, self.persist = command, persist
        self.name, self.image, self.out = name, image, Path(out)
        self.corral_source = Path(corral_source).resolve()
        self.ref = 'qemu//local/' + name
        # Outside the evidence directory: the private key lives here.
        self.work = Path(tempfile.mkdtemp(prefix='tuna-sr-qemu-', dir='/tmp'))
        self.corral, self.key = self.work / 'corral-linux-amd64', self.work / 'id_ed25519'
        self.raw = self.work / 'marlin.raw'
        self.directory = Path.home() / '.local/share/corral/vms' / name
        self.unit = Path.home() / '.config/systemd/user' / f'corral-{name}.service'
        self.state = {'schema': 1, 'backend': 'qemu', 'ref': self.ref, 'commands': [], 'boundaries': []}
        self.owned = self.process = self.endpoint = self.ssh_port = None
        self.building = self.started = self.validated = False

    def save(self):
        self.persist(self.state)

    # Commands -----------------------------------------------------------

    def argv(self, *values):
        return [str(self.corral), '--backend', 'qemu', *map(str, values)]

    def invoke(self, argv, timeout=120):
        try:
            result = self.command(argv, timeout=timeout)
        except subprocess.TimeoutExpired as error:
            result = {'argv': argv, 'exit': None, 'timeout': timeout, 'stdout': str(error.stdout or ''),
                      'stderr': str(error.stderr or '')}
        self.state['commands'].append(result)
        self.save()
        if result['exit'] != 0:
            raise RuntimeError('QEMU backend command failed: ' + json.dumps(result))
        return result['stdout']

    def cli(self, *values, timeout=120):
        return self.invoke(self.argv(*values), timeout)

    def qmp(self, query):
        return json.loads(self.cli('qmp', self.ref, query))

    @property
    def target(self):
        need(self.validated, 'no validated QEMU VM identity')
        return self.ref

    def ssh_argv(self, script):
        need(self.validated, 'no validated QEMU VM identity')
        # The first connection records the installed system's host key; every
        # later one, also after the reboot, must present the same key.
        return ['ssh', '-F', 'none', '-i', str(self.key), '-p', str(self.ssh_port),
                '-o', 'BatchMode=yes', '-o', 'IdentitiesOnly=yes', '-o', 'LogLevel=ERROR',
                '-o', 'StrictHostKeyChecking=accept-new', '-o', f'UserKnownHostsFile={self.work / "known_hosts"}',
                '-o', 'ConnectTimeout=10', '-o', 'ServerAliveInterval=10', '-o', 'ServerAliveCountMax=3',
                'root@127.0.0.1', script]

    def wait_argv(self, *conditions):
        return self.argv('--json', 'wait', self.target, *conditions, '--ssh-identity', self.key)

    # Lifecycle ----------------------------------------------------------

    def prepare(self):
        """Admit this host and the pinned Corral, and reserve the VM's name."""
        need(os.access('/dev/kvm', os.R_OK | os.W_OK), 'KVM is required: /dev/kvm is not readable and writable')
        head = self.invoke(['git', '-C', str(self.corral_source), 'rev-parse', 'HEAD']).strip()
        need(head == CORRAL_SOURCE, 'the Corral checkout is not the pinned release source')
        need(not self.unit.exists(), 'the VM unit name is already in use')
        firstboot.fetch_corral(CORRAL_URL, self.corral, CORRAL_SHA256, CORRAL_IDENTITY, CORRAL_SOURCE)
        self.directory.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.directory.mkdir(mode=0o700)  # refuses a VM this run did not make
        self.owned = firstboot.directory_identity(self.directory)
        self.state['directory_identity'] = self.owned
        self.save()
        return {'version': CORRAL_TAG, 'source': CORRAL_SOURCE, 'sha256': CORRAL_SHA256, 'identity': CORRAL_IDENTITY}

    def install(self, user, password, size, receipt):
        """Install the image to a disk with a throwaway root key and the fixture account."""
        self.invoke(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', 'tuna-session-restore-journey',
                     '-f', str(self.key)])
        public = Path(f'{self.key}.pub')
        receipt.update({
            'image_changed': False, 'builder': 'corral pkg/bootc LocalBuilder (bootc install to-disk)',
            'helper': f'scripts/lib/{DISK_HELPER.name}', 'log': 'disk-build.log',
            'helper_sha256': hashlib.sha256(DISK_HELPER.read_bytes()).hexdigest(),
            'kernel_arguments': ['console=tty0', 'console=ttyS0,115200n8', 'systemd.wants=sshd.service'],
            'root_ssh_key': {'public_key': public.read_text().strip(), 'private_key_recorded': False,
                             'lifetime': 'generated for this run and deleted with it'},
            'account': {'user': user, 'created': 'in the installed system, before the first boot'}})
        self.building = True
        firstboot.run_builder(['go', 'run', str(DISK_HELPER), self.image, str(self.raw), size.removesuffix('i'),
                               str(public), user], self.corral_source, self.out / 'disk-build.log',
                              stdin=(password + '\n').encode())

    def create(self, cpu, mem, size):
        self.cli('create', self.name, '--force', '--loopback', '--qcow', self.raw, '--firmware', 'uefi',
                 '--disk', size.removesuffix('i'), '--mem', mem, '--cpu', cpu, timeout=900)
        self.raw.unlink()
        # Corral starts the VM from its unit, or from command.json where there
        # is no systemd user session: add the pointer to both records.
        record = self.directory / 'command.json'
        launch = json.loads(record.read_text())
        need('usb-tablet' not in launch['args'], 'Corral already adds a tablet: drop POINTER')
        launch['args'] += POINTER
        record.write_text(json.dumps(launch, indent=2) + '\n')
        unit, count = re.subn(r'(?m)^(ExecStart=.*)$', lambda m: ' '.join([m[1], *POINTER]), self.unit.read_text())
        need(count == 1, 'unexpected Corral unit file')
        self.unit.write_text(unit)
        if shutil.which('systemctl'):
            # Fails without a user session, where the unit is not used.
            self.command(['systemctl', '--user', 'daemon-reload'], timeout=60)
        self.started = True
        self.cli('start', self.ref)
        info = self.acquire('after-start')
        need((info.get('cpu'), info.get('memory'), info.get('firmware')) == (cpu, mem, 'uefi'),
             'the VM profile differs from the request')
        kvm = self.qmp('query-kvm')
        need(kvm.get('enabled') is True, 'the VM runs without KVM')
        version = self.qmp('query-version')['qemu']
        return {**{key: info.get(key) for key in ('cpu', 'memory', 'firmware')}, 'ref': self.ref, 'kvm': True,
                'qemu': '{major}.{minor}.{micro}'.format(**version)}

    def acquire(self, boundary):
        """Prove the VM is still the one this run started."""
        self.validated = False
        need(self.started, 'the VM was never started')
        need(firstboot.directory_identity(self.directory) == self.owned, 'the VM directory changed')
        process = firstboot.qmp_process_identity(self.directory)
        if self.process is None:
            self.process = self.state['process'] = process
        need((process['pid'], process['startTicks']) == (self.process['pid'], self.process['startTicks']),
             'the QEMU process changed')
        need(self.qmp('query-name').get('name') == self.name, 'QMP identifies a different VM')
        info = json.loads(self.cli('info', self.ref))
        port = info.get('ssh_port')
        need(info.get('name') == self.name and info.get('tailscale_ip') == '127.0.0.1' and type(port) is int
             and self.ssh_port in (None, port), 'the VM metadata identifies a different VM')
        self.ssh_port = port
        self.state['boundaries'].append(boundary)
        self.validated = True
        self.save()
        return info

    def pointer(self, timeout=30):
        """The absolute pointer the guest uses now, as QEMU reports it."""
        deadline = time.monotonic() + timeout
        while True:
            mice = self.qmp('query-mice')
            used = next((m for m in mice if m.get('current') and m.get('absolute')), None)
            if used:
                return used
            need(time.monotonic() < deadline, f'no absolute pointer in use on the VM: {mice}')
            time.sleep(2)

    def start_console(self):
        with (self.out / 'console.log').open('wb') as log:
            process = subprocess.Popen(self.argv('--json', 'console', self.target, '--addr', '127.0.0.1:0'),
                                       stdout=subprocess.PIPE, stderr=log, start_new_session=True)
        try:
            endpoint = firstboot.event(process)
            need(endpoint.get('vm') == self.name and endpoint.get('namespace') == 'local'
                 and urlsplit(endpoint.get('url', '')).hostname == '127.0.0.1',
                 'console endpoint identity mismatch: ' + json.dumps(endpoint))
        except BaseException:
            firstboot.stop_console(process)
            raise
        self.endpoint = endpoint
        return process, endpoint

    def cleanup(self):
        """Keep the logs, then retire everything this run made. Never raises."""
        report = {'deleted': False, 'result': {}, 'failures': []}
        self.state['cleanup'] = report

        def attempt(what, action):
            try:
                action()
            except Exception as error:
                report['failures'].append(f'{what}: {type(error).__name__}: {error}')

        def logs():
            need(firstboot.directory_identity(self.directory) == self.owned, 'the VM directory changed')
            for name in LOGS:
                if (self.directory / name).is_file():
                    shutil.copyfile(self.directory / name, self.out / name)

        def vm():
            if self.started:
                firstboot.retire_vm(self.cli, self.name, self.directory, self.owned, self.process, self.endpoint,
                                    report['result'])
                return
            # Never started: only this run's reserved directory and unit exist.
            need(firstboot.directory_identity(self.directory) == self.owned, 'the VM directory changed')
            self.unit.unlink(missing_ok=True)
            shutil.rmtree(self.directory)

        # The key goes first, whatever the rest of the cleanup leaves behind.
        attempt('private key', lambda: self.key.unlink(missing_ok=True))
        if self.building:
            attempt('disk builder', lambda: firstboot.retire_builder(self.raw))
        if self.owned:
            attempt('logs', logs)
            attempt('VM', vm)
        if not report['failures']:
            attempt('work directory', lambda: shutil.rmtree(self.work))
        report['deleted'] = not report['failures']
        attempt('identity receipt', self.save)
        return report
